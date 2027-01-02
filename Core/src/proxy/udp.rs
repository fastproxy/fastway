use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Result, ensure};
use bytes::Bytes;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpStream, UdpSocket},
    sync::mpsc,
    task::JoinSet,
    time::{Instant, sleep_until},
};
use tokio_util::sync::CancellationToken;

use super::SocksHost;
use crate::{
    outbound::{
        Destination,
        datagram::{DatagramTooLarge, receive_packet},
    },
    process::Source,
    state::State,
};

const FLOW_LIMIT: usize = 32;
const QUEUE_DEPTH: usize = 8;
const IDLE: Duration = Duration::from_secs(60);
const MAX_DATAGRAM: usize = 65507;

struct Queue {
    packets: mpsc::Sender<Bytes>,
    policy: Arc<OnceLock<CancellationToken>>,
}

impl Queue {
    fn new() -> (Self, Input) {
        let (packets, receiver) = mpsc::channel(QUEUE_DEPTH);
        let policy = Arc::new(OnceLock::new());
        let input = Input::Socks(receiver, policy.clone());
        (Self { packets, policy }, input)
    }

    fn enqueue(&self, data: &[u8]) -> Result<(), mpsc::error::TrySendError<()>> {
        // A revoked worker may still own its receiver until the next poll.
        // Retire it before claiming the new packet, even if its queue is full.
        if self
            .policy
            .get()
            .is_some_and(CancellationToken::is_cancelled)
        {
            return Err(mpsc::error::TrySendError::Closed(()));
        }
        self.packets
            .try_reserve()?
            .send(Bytes::copy_from_slice(data));
        Ok(())
    }
}

fn decode(packet: &[u8]) -> Option<(Destination, &[u8])> {
    let [0, 0, 0, kind, rest @ ..] = packet else {
        return None;
    };
    let (host, rest) = match kind {
        1 => {
            let (bytes, rest) = rest.split_first_chunk::<4>()?;
            (SocksHost::Ip((*bytes).into()), rest)
        }
        4 => {
            let (bytes, rest) = rest.split_first_chunk::<16>()?;
            (SocksHost::Ip((*bytes).into()), rest)
        }
        3 => {
            let (&len, rest) = rest.split_first()?;
            let (name, rest) = rest.split_at_checked(usize::from(len))?;
            (SocksHost::Domain(std::str::from_utf8(name).ok()?), rest)
        }
        _ => return None,
    };
    let (port, data) = rest.split_first_chunk::<2>()?;
    Some((host.destination(u16::from_be_bytes(*port)).ok()?, data))
}

pub(super) async fn associate(
    mut control: TcpStream,
    state: Arc<State>,
    peer: IpAddr,
    client: SocketAddr,
) -> Result<()> {
    let declared = client.ip().to_canonical();
    if !peer.is_loopback() || (!declared.is_unspecified() && declared != peer) {
        control.write_all(&[5, 2, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        return Ok(());
    }
    let Ok(_slot) = state.udp_associations.try_acquire() else {
        control.write_all(&[5, 1, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        return Ok(());
    };
    let socket = Arc::new(UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?);
    #[cfg(target_os = "macos")]
    socket2::SockRef::from(socket.as_ref()).set_send_buffer_size(65535)?;
    let local = socket.local_addr()?;
    let [hi, lo] = local.port().to_be_bytes();
    control
        .write_all(&[5, 0, 0, 1, 127, 0, 0, 1, hi, lo])
        .await?;
    let mut port = client.port();
    let mut table = HashMap::<Destination, Queue>::new();
    let mut tasks = JoinSet::<Destination>::new();
    let mut byte = [0];
    let mut expires = Instant::now() + IDLE * 2;
    loop {
        let (packet, from) = tokio::select! {
            biased;
            _ = control.read(&mut byte) => break,
            result = tasks.join_next(), if !tasks.is_empty() => {
                let finished = result.unwrap()?;
                if table.get(&finished).is_some_and(|queue| queue.packets.is_closed()) {
                    table.remove(&finished);
                }
                if tasks.is_empty() { expires = Instant::now() + IDLE * 2; }
                continue;
            }
            _ = sleep_until(expires), if tasks.is_empty() => break,
            packet = receive_packet(&socket, MAX_DATAGRAM + 1) => packet?,
        };
        if from.ip() != peer
            || from.port() == 0
            || (port != 0 && port != from.port())
            || packet.len() > MAX_DATAGRAM
        {
            continue;
        }
        let Some((destination, data)) = decode(&packet) else {
            continue;
        };
        port = from.port();
        if let Some(queue) = table.get(&destination) {
            match queue.enqueue(data) {
                Ok(()) | Err(mpsc::error::TrySendError::Full(())) => continue,
                Err(mpsc::error::TrySendError::Closed(())) => {}
            }
        }
        if tasks.len() >= FLOW_LIMIT {
            continue;
        }
        let Ok(permit) = state.udp_slots.clone().try_acquire_owned() else {
            continue;
        };
        let (queue, input) = Queue::new();
        queue.enqueue(data)?;
        table.insert(destination.clone(), queue);
        let (socket, state) = (socket.clone(), state.clone());
        tasks.spawn(async move {
            let _permit = permit;
            let source = Source {
                local: from,
                remote: local,
            };
            let mut reply = vec![0, 0, 0];
            destination.append_socks_address(&mut reply);
            let output = Output::Socks {
                socket,
                from,
                reply,
            };
            let _ = run(&state, source, destination.clone(), input, output).await;
            destination
        });
    }
    tasks.shutdown().await;
    Ok(())
}

#[cfg(any(target_os = "macos", feature = "mobile"))]
pub(crate) async fn tunnel(
    stream: tokio::net::UnixStream,
    state: &State,
    source: Source,
    destination: Destination,
) -> Result<()> {
    let _permit = state.udp_slots.try_acquire()?;
    let (reader, writer) = stream.into_split();
    run(
        state,
        source,
        destination,
        Input::Tun(reader),
        Output::Tun(writer),
    )
    .await
}

enum Input {
    Socks(mpsc::Receiver<Bytes>, Arc<OnceLock<CancellationToken>>),
    #[cfg(any(target_os = "macos", feature = "mobile"))]
    Tun(tokio::net::unix::OwnedReadHalf),
}

enum Output {
    Socks {
        socket: Arc<UdpSocket>,
        from: SocketAddr,
        reply: Vec<u8>,
    },
    #[cfg(any(target_os = "macos", feature = "mobile"))]
    Tun(tokio::net::unix::OwnedWriteHalf),
}

impl Input {
    fn bind_policy(&self, token: &CancellationToken) {
        match self {
            Self::Socks(_, policy) => {
                policy.get_or_init(|| token.clone());
            }
            #[cfg(any(target_os = "macos", feature = "mobile"))]
            Self::Tun(_) => {}
        }
    }

    async fn receive(&mut self) -> Result<Option<Bytes>> {
        match self {
            Self::Socks(queue, _) => Ok(queue.recv().await),
            #[cfg(any(target_os = "macos", feature = "mobile"))]
            Self::Tun(stream) => {
                let size = usize::from(stream.read_u16().await?);
                ensure!(size <= MAX_DATAGRAM, "overlong UDP packet");
                let mut data = vec![0; size];
                stream.read_exact(&mut data).await?;
                Ok(Some(data.into()))
            }
        }
    }
}

impl Output {
    async fn send(&mut self, data: &[u8]) -> Result<bool> {
        match self {
            Self::Socks {
                socket,
                from,
                reply,
            } => {
                let header_len = reply.len();
                if data.len() + header_len > MAX_DATAGRAM {
                    return Ok(false);
                }
                reply.extend_from_slice(data);
                ensure!(
                    socket.send_to(reply, *from).await? == reply.len(),
                    "incomplete UDP reply"
                );
                reply.truncate(header_len);
            }
            #[cfg(any(target_os = "macos", feature = "mobile"))]
            Self::Tun(stream) => {
                if data.len() > MAX_DATAGRAM {
                    return Ok(false);
                }
                stream.write_u16(data.len() as u16).await?;
                stream.write_all(data).await?;
            }
        }
        Ok(true)
    }
}

async fn run(
    state: &State,
    source: Source,
    destination: Destination,
    mut input: Input,
    mut output: Output,
) -> Result<()> {
    let flow = state
        .open_datagram(destination, source, |policy| input.bind_policy(policy))
        .await?;
    let start = Instant::now();
    let last = AtomicU64::new(0);
    let touch = || last.store(start.elapsed().as_millis() as u64, Ordering::Relaxed);
    let idle = async {
        loop {
            let stamp = last.load(Ordering::Relaxed);
            sleep_until(start + Duration::from_millis(stamp) + IDLE).await;
            if last.load(Ordering::Relaxed) == stamp {
                break;
            }
        }
    };
    // A stream carrier may have read half a frame when an upload arrives.
    // Keep both decoding futures alive until the entire flow is closed.
    let upload = async {
        while let Some(payload) = input.receive().await? {
            ensure!(!flow.policy.is_cancelled(), "route changed");
            match flow.relay.send(&payload).await {
                Ok(()) => {}
                Err(error) if error.is::<DatagramTooLarge>() => continue,
                Err(error) => return Err(error),
            }
            flow.stats.upload(payload.len());
            touch();
        }
        Ok(())
    };
    let download = async {
        loop {
            let data = flow.relay.recv().await?;
            ensure!(!flow.policy.is_cancelled(), "route changed");
            if output.send(&data).await? {
                flow.stats.download(data.len());
                touch();
            }
        }
    };
    tokio::select! {
        biased;
        _ = flow.policy.cancelled() => Ok(()),
        _ = super::cancelled(flow.stats.canceller()) => Ok(()),
        _ = idle => Ok(()),
        result = upload => result,
        result = download => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mpsc::error::TrySendError;

    #[test]
    fn binary_addresses_match_text_and_keep_packet_boundaries() {
        for name in [
            "127.0.0.1",
            "2001:db8::1",
            "::ffff:127.0.0.1",
            "MiXeD.test.",
        ] {
            let expected = Destination::new(name, 5353).unwrap();
            let mut frame = vec![0, 0, 0];
            expected.append_socks_address(&mut frame);
            for end in 0..frame.len() {
                assert!(decode(&frame[..end]).is_none());
            }
            let (target, data) = decode(&frame).unwrap();
            assert!(target == expected);
            assert!(data.is_empty());
            let port = frame.len() - 2;
            frame.extend_from_slice(b"payload");
            assert_eq!(decode(&frame).unwrap().1, b"payload");
            frame[port..port + 2].fill(0);
            assert!(decode(&frame).is_none());
        }
        assert!(decode(&[0, 0, 0, 3, 1, 0xff, 0, 53]).is_none());
        assert!(decode(&[0, 0, 0, 3, 0, 0, 53]).is_none());
    }

    #[tokio::test]
    async fn revoked_queue_refuses_new_packets_before_worker_wakes() {
        let routes = CancellationToken::new();
        let transport = routes.child_token();
        let (old, mut pending) = Queue::new();
        let (direct, mut unaffected) = Queue::new();
        old.enqueue(b"already queued").unwrap();
        pending.bind_policy(&transport);
        unaffected.bind_policy(&routes);
        transport.cancel();
        assert!(!old.packets.is_closed());
        assert_eq!(old.enqueue(b"after"), Err(TrySendError::Closed(())));
        direct.enqueue(b"still open").unwrap();
        assert_eq!(
            unaffected.receive().await.unwrap().unwrap(),
            b"still open"[..]
        );
        let (new, mut replacement) = Queue::new();
        new.enqueue(b"after").unwrap();
        replacement.bind_policy(&routes.child_token());
        drop(old);
        assert_eq!(
            pending.receive().await.unwrap().unwrap(),
            b"already queued"[..]
        );
        assert!(pending.receive().await.unwrap().is_none());
        assert_eq!(replacement.receive().await.unwrap().unwrap(), b"after"[..]);
        routes.cancel();
        assert_eq!(direct.enqueue(b"closed"), Err(TrySendError::Closed(())));
        assert_eq!(new.enqueue(b"closed"), Err(TrySendError::Closed(())));
    }

    #[test]
    fn a_full_queue_does_not_request_another_dial() {
        let (queue, input) = Queue::new();
        for _ in 0..QUEUE_DEPTH {
            queue.enqueue(b"waiting").unwrap();
        }
        assert_eq!(queue.enqueue(b"overflow"), Err(TrySendError::Full(())));
        let policy = CancellationToken::new();
        input.bind_policy(&policy);
        policy.cancel();
        assert_eq!(queue.enqueue(b"new policy"), Err(TrySendError::Closed(())));
        drop(input);
        assert_eq!(queue.enqueue(b"closed"), Err(TrySendError::Closed(())));
    }
}
