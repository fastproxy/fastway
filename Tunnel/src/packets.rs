use std::{
    collections::HashMap,
    io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex, OnceLock},
    task::{Context, Poll},
};

use etherparse::{NetHeaders, PacketBuilder, PacketHeaders, TransportHeader};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    sync::mpsc,
    task::JoinSet,
    time::timeout,
};

use super::{CancellationToken, Header, IO_TIMEOUT, MTU, UDP_IDLE, UdpRelay, dns::Dns};

const MAX_FLOWS: usize = 256;
const QUEUE_DEPTH: usize = 8;
const REPLIES: usize = 64;
const BURST: usize = 16;

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct Flow {
    local: SocketAddr,
    remote: SocketAddr,
}

impl Flow {
    fn respond(self, body: &[u8], output: &mpsc::Sender<Vec<u8>>) {
        let Ok(slot) = output.try_reserve() else {
            return;
        };
        let ip = match (self.remote.ip(), self.local.ip()) {
            (IpAddr::V4(src), IpAddr::V4(dst)) => {
                PacketBuilder::ipv4(src.octets(), dst.octets(), 64)
            }
            (IpAddr::V6(src), IpAddr::V6(dst)) => {
                PacketBuilder::ipv6(src.octets(), dst.octets(), 64)
            }
            _ => return,
        };
        let frame = ip.udp(self.remote.port(), self.local.port());
        let len = frame.size(body.len());
        if len <= MTU as usize {
            let mut bytes = Vec::with_capacity(len);
            if frame.write(&mut bytes, body).is_ok() {
                slot.send(bytes);
            }
        }
    }
}

pub struct UdpFlow {
    flow: Flow,
    requests: mpsc::Receiver<Vec<u8>>,
    output: mpsc::Sender<Vec<u8>>,
}

impl UdpFlow {
    /// Exchange u16-length-prefixed datagrams until either side closes or idles.
    pub async fn forward(mut self, mut stream: tokio::net::UnixStream) -> io::Result<()> {
        let mut packet = [0; MTU as usize];
        let mut length = [0; 2];
        loop {
            tokio::select! {
                request = self.requests.recv() => {
                    let Some(frame) = request else { return Ok(()) };
                    timeout(IO_TIMEOUT, stream.write_all(&frame)).await??;
                }
                // A competing upload can cancel read(), but never interrupt a
                // partially consumed length prefix or the rest of the frame.
                read = stream.read(&mut length) => {
                    let n = read?;
                    if n == 0 { return Ok(()) }
                    timeout(IO_TIMEOUT, async {
                        stream.read_exact(&mut length[n..]).await?;
                        let size = u16::from_be_bytes(length) as usize;
                        if size > packet.len() {
                            let skipped = tokio::io::copy(&mut (&mut stream).take(size as u64), &mut tokio::io::sink()).await?;
                            if skipped != size as u64 { return Err(io::ErrorKind::UnexpectedEof.into()) }
                        } else {
                            stream.read_exact(&mut packet[..size]).await?;
                            self.flow.respond(&packet[..size], &self.output);
                        }
                        Ok::<_,io::Error>(())
                    }).await??;
                }
                _ = tokio::time::sleep(UDP_IDLE) => return Ok(()),
            }
        }
    }
}

// Keep raw TCP on ipstack's device path. Intercept UDP before its unbounded
// per-stream queues so a blocked peer cannot retain a burst of datagrams.
pub(super) struct Device<D, R> {
    inner: D,
    udp: Option<R>,
    dns: Arc<Mutex<Dns>>,
    stop: CancellationToken,
    failure: Arc<OnceLock<io::ErrorKind>>,
    flows: HashMap<Flow, mpsc::Sender<Vec<u8>>>,
    tasks: JoinSet<Flow>,
    output: mpsc::Sender<Vec<u8>>,
    replies: mpsc::Receiver<Vec<u8>>,
    pending: Option<Vec<u8>>,
}

impl<D, R: UdpRelay> Device<D, R> {
    pub(super) fn new(
        inner: D,
        udp: Option<R>,
        dns: Arc<Mutex<Dns>>,
        stop: CancellationToken,
        failure: Arc<OnceLock<io::ErrorKind>>,
    ) -> Self {
        let (output, replies) = mpsc::channel(REPLIES);
        Self {
            inner,
            udp,
            dns,
            stop,
            failure,
            flows: HashMap::new(),
            tasks: JoinSet::new(),
            output,
            replies,
            pending: None,
        }
    }

    fn fail(&self, kind: io::ErrorKind) -> io::Error {
        // ipstack hides device read errors and can close accept on a failed write.
        let _ = self.failure.set(kind);
        self.stop.cancel();
        kind.into()
    }

    fn handle(&mut self, bytes: &[u8]) -> bool {
        match bytes.first().map(|v| v >> 4) {
            Some(4) if bytes.get(9) == Some(&6) => return true,
            Some(6) if bytes.get(6) == Some(&6) => return true,
            _ => {}
        }
        let Ok(packet) = PacketHeaders::from_ip_slice(bytes) else {
            return false;
        };
        let Some(TransportHeader::Udp(udp)) = packet.transport else {
            return matches!(packet.transport, Some(TransportHeader::Tcp(_)));
        };
        let payload = packet.payload.slice();
        if udp.source_port == 0
            || udp.destination_port == 0
            || usize::from(udp.length) != payload.len() + 8
        {
            return false;
        }
        let (local, remote) = match packet.net {
            Some(NetHeaders::Ipv4(ip, _)) => {
                (IpAddr::from(ip.source), IpAddr::from(ip.destination))
            }
            Some(NetHeaders::Ipv6(ip, _)) => {
                (IpAddr::from(ip.source), IpAddr::from(ip.destination))
            }
            _ => return false,
        };
        let flow = Flow {
            local: SocketAddr::new(local, udp.source_port),
            remote: SocketAddr::new(remote, udp.destination_port),
        };
        if udp.destination_port == 53 {
            if let Some(reply) = self.dns.lock().unwrap().answer(payload) {
                flow.respond(&reply, &self.output);
            }
        } else {
            self.dispatch(flow, payload);
        }
        false
    }

    fn dispatch(&mut self, flow: Flow, data: &[u8]) {
        let Some(relay) = &self.udp else { return };
        let queue = match self.flows.get(&flow) {
            Some(queue) if !queue.is_closed() => queue,
            _ => {
                while let Some(task) = self.tasks.try_join_next() {
                    if let Ok(done) = task
                        && self.flows.get(&done).is_some_and(mpsc::Sender::is_closed)
                    {
                        self.flows.remove(&done);
                    }
                }
                if self.tasks.len() >= MAX_FLOWS {
                    return;
                }
                let Ok(domain) = self.dns.lock().unwrap().lookup(flow.remote.ip()) else {
                    return;
                };
                let relay = relay.clone();
                let (tx, requests) = mpsc::channel(QUEUE_DEPTH);
                let datagrams = UdpFlow {
                    flow,
                    requests,
                    output: self.output.clone(),
                };
                let header = Header {
                    local: flow.local,
                    remote: flow.remote,
                    udp: true,
                    domain,
                };
                self.tasks.spawn(async move {
                    let _ = relay.relay_udp(header, datagrams).await;
                    flow
                });
                self.flows.entry(flow).insert_entry(tx).into_mut()
            }
        };
        if let Ok(slot) = queue.try_reserve() {
            let mut frame = Vec::with_capacity(data.len() + 2);
            frame.extend_from_slice(&(data.len() as u16).to_be_bytes());
            frame.extend_from_slice(data);
            slot.send(frame);
        }
    }
}

impl<D: AsyncRead + AsyncWrite + Unpin, R: UdpRelay> AsyncRead for Device<D, R> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        for i in 0..BURST {
            if this.pending.is_none() {
                let Poll::Ready(Some(reply)) = this.replies.poll_recv(cx) else {
                    break;
                };
                this.pending = Some(reply);
            }
            let bytes = this.pending.as_ref().unwrap();
            match Pin::new(&mut this.inner).poll_write(cx, bytes) {
                Poll::Ready(Ok(size)) if size == bytes.len() => this.pending = None,
                Poll::Pending => break,
                _ => return Poll::Ready(Err(this.fail(io::ErrorKind::WriteZero))),
            }
            if i + 1 == BURST {
                cx.waker().wake_by_ref();
            }
        }
        let offset = buf.filled().len();
        for _ in 0..BURST {
            match Pin::new(&mut this.inner).poll_read(cx, buf) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Ok(())) if buf.filled().len() > offset => {
                    if this.handle(&buf.filled()[offset..]) {
                        return Poll::Ready(Ok(()));
                    }
                    buf.set_filled(offset);
                }
                _ => return Poll::Ready(Err(this.fail(io::ErrorKind::UnexpectedEof))),
            }
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

impl<D: AsyncWrite + Unpin, R: UdpRelay> AsyncWrite for Device<D, R> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        match Pin::new(&mut self.inner).poll_write(cx, data) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(n)) if n == data.len() => Poll::Ready(Ok(n)),
            _ => Poll::Ready(Err(self.fail(io::ErrorKind::WriteZero))),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}
