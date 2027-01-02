use std::{
    future::poll_fn,
    io::{self, ErrorKind},
    sync::Arc,
};

use bytes::{Bytes, BytesMut};
use h2::{
    RecvStream, SendStream,
    server::{self, SendResponse},
};
use http::{Method, Request, Response, StatusCode, Version, header};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, split},
    sync::{Notify, Semaphore},
    task::JoinSet,
    time::timeout,
};
use tokio_util::codec::{Decoder, Encoder};

use super::{DIAL, HEADER, MAX_HEADER, PARENT_IDLE, Target, Upstream, with_idle};
use crate::private_transport::{H2_CONNECTION_WINDOW, H2_STREAM_WINDOW};

#[path = "../../../Shared/naive.rs"]
mod naive;

const STREAMS: usize = 96;

pub(super) fn builder(streams: u32, stream_window: u32) -> server::Builder {
    let mut builder = server::Builder::new();
    builder
        .max_concurrent_streams(streams)
        .max_header_list_size(MAX_HEADER as u32)
        .initial_window_size(stream_window)
        .initial_connection_window_size(H2_CONNECTION_WINDOW)
        .max_send_buffer_size(64 * 1024);
    builder
}

pub async fn serve(
    client: impl AsyncRead + AsyncWrite + Unpin,
    sessions: Arc<Semaphore>,
) -> anyhow::Result<()> {
    let handshake = builder(STREAMS as u32, H2_STREAM_WINDOW).handshake(client);
    let mut connection = timeout(HEADER, handshake).await??;
    let mut children = JoinSet::new();
    let mut idle = HEADER;
    loop {
        tokio::select! {
            biased;
            _ = children.join_next(), if !children.is_empty() => continue,
            _ = tokio::time::sleep(idle), if children.is_empty() => return Ok(()),
            incoming = connection.accept() => {
                let Some((request, mut reply)) = incoming.transpose()? else {
                    return Ok(());
                };
                idle = PARENT_IDLE;
                // A cancelled stream can disappear from the protocol's count
                // before its relay exits. Bound the actual tasks as well.
                let Ok(permit) = sessions.clone().try_acquire_owned() else {
                    let _ = reject(&mut reply, StatusCode::SERVICE_UNAVAILABLE);
                    continue;
                };
                if children.len() >= STREAMS {
                    let _ = reject(&mut reply, StatusCode::SERVICE_UNAVAILABLE);
                    continue;
                }
                children.spawn(async move {
                    let _permit = permit;
                    let _ = connect::<false>(request, reply).await;
                });
            }
        }
    }
}

pub(super) fn target<T>(request: &Request<T>) -> Option<Target<'_>> {
    let uri = request.uri();
    let authority = uri.authority()?.as_str();
    let headers = request.headers();
    let mut hosts = headers.get_all(header::HOST).iter();
    if request.method() != Method::CONNECT
        || uri.scheme().is_some()
        || uri.path_and_query().is_some()
        || headers.len() > 32
        || hosts
            .next()
            .is_some_and(|host| !host.as_bytes().eq_ignore_ascii_case(authority.as_bytes()))
        || hosts.next().is_some()
        || headers.contains_key(header::CONTENT_LENGTH)
        || headers.contains_key(header::TRANSFER_ENCODING)
    {
        return None;
    }
    Target::parse(authority)
}

fn response(status: StatusCode) -> Response<()> {
    let mut response = Response::new(());
    *response.status_mut() = status;
    *response.version_mut() = Version::HTTP_2;
    response
}

pub(super) fn reject(reply: &mut SendResponse<Bytes>, status: StatusCode) -> io::Result<()> {
    reply
        .send_response(response(status), true)
        .map_err(io::Error::other)?;
    Ok(())
}

pub(super) async fn connect<const PADDED: bool>(
    request: Request<RecvStream>,
    mut reply: SendResponse<Bytes>,
) -> io::Result<()> {
    let Some(destination) = target(&request) else {
        return reject(&mut reply, StatusCode::BAD_REQUEST);
    };
    let dial = tokio::select! {
        biased;
        _ = poll_fn(|cx| reply.poll_reset(cx)) => return Ok(()),
        result = timeout(DIAL, destination.connect()) => result,
    };
    let upstream = match dial {
        Ok(Ok(stream)) => stream,
        Ok(Err(error)) if error.kind() == ErrorKind::PermissionDenied => {
            return reject(&mut reply, StatusCode::FORBIDDEN);
        }
        _ => return reject(&mut reply, StatusCode::BAD_GATEWAY),
    };
    let mut accepted = response(StatusCode::OK);
    if PADDED {
        accepted.headers_mut().insert(
            "padding",
            naive::header().parse().map_err(io::Error::other)?,
        );
    }
    let send = reply
        .send_response(accepted, false)
        .map_err(io::Error::other)?;
    let recv = request.into_body();
    match upstream {
        Upstream::Tcp(socket) => relay::<PADDED>(recv, send, socket).await,
        Upstream::Udp(flow) => {
            flow.serve_framed_stream(async |socket| relay::<PADDED>(recv, send, socket).await)
                .await
        }
    }
}

async fn relay<const PADDED: bool>(
    mut recv: RecvStream,
    mut send: SendStream<Bytes>,
    upstream: impl AsyncRead + AsyncWrite + Unpin,
) -> io::Result<()> {
    let (mut reader, mut writer) = split(upstream);
    let progress = Notify::new();
    let upload = async {
        let mut decoder = naive::Padding::default();
        let mut pending = BytesMut::new();
        while let Some(frame) = recv.data().await {
            let frame = frame.map_err(io::Error::other)?;
            if !frame.is_empty() {
                if PADDED && decoder.active() {
                    pending.extend_from_slice(&frame);
                    while let Some(data) = decoder.decode(&mut pending)? {
                        writer.write_all(&data).await?;
                    }
                } else {
                    writer.write_all(&frame).await?;
                }
                recv.flow_control()
                    .release_capacity(frame.len())
                    .map_err(io::Error::other)?;
                progress.notify_one();
            }
        }
        if PADDED && !pending.is_empty() {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        writer.shutdown().await
    };
    let download = async {
        let mut encoder = naive::Padding::default();
        let mut buffer = super::RelayBuffer::default();
        loop {
            let chunk = tokio::select! {
                result = buffer.read(&mut reader) => result?,
                _ = poll_fn(|cx| send.poll_reset(cx)) => return Err(ErrorKind::BrokenPipe.into()),
            };
            if chunk.is_empty() {
                return send.send_data(Bytes::new(), true).map_err(io::Error::other);
            }
            let mut bytes = if PADDED && encoder.active() {
                let mut frame = BytesMut::with_capacity(chunk.len() + 258);
                encoder.encode(chunk, &mut frame)?;
                frame.freeze()
            } else {
                Bytes::copy_from_slice(chunk)
            };
            while !bytes.is_empty() {
                send.reserve_capacity(bytes.len());
                while send.capacity() == 0 {
                    poll_fn(|cx| send.poll_capacity(cx))
                        .await
                        .ok_or(ErrorKind::BrokenPipe)?
                        .map_err(io::Error::other)?;
                }
                let n = bytes.len().min(send.capacity());
                send.send_data(bytes.split_to(n), false)
                    .map_err(io::Error::other)?;
                progress.notify_one();
            }
        }
    };
    let copy = async {
        tokio::try_join!(upload, download)?;
        Ok(())
    };
    with_idle(copy, &progress).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use h2::client;
    use tokio::io::{AsyncReadExt, duplex};

    #[tokio::test]
    async fn denial_and_resource_limits_are_per_stream() -> anyhow::Result<()> {
        let (client, socket) = duplex(8192);
        let sessions = Arc::new(Semaphore::new(1));
        let mut held = Some(sessions.clone().try_acquire_owned()?);
        let server = tokio::spawn(serve(socket, sessions));
        let (sender, driver) = client::handshake(client).await?;
        let driver = tokio::spawn(driver);
        for (request, status) in [
            (
                Request::connect("127.0.0.1:443"),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (Request::connect("127.0.0.1:22"), StatusCode::BAD_REQUEST),
            (
                Request::connect("127.0.0.1:443").header("host", "another.example:443"),
                StatusCode::BAD_REQUEST,
            ),
            (Request::connect("127.0.0.1:443"), StatusCode::FORBIDDEN),
            (Request::connect("[::1]:443"), StatusCode::FORBIDDEN),
        ] {
            let mut sender = sender.clone().ready().await?;
            let request = request.version(Version::HTTP_2).body(())?;
            let (reply, _body) = sender.send_request(request, false)?;
            assert_eq!(reply.await?.status(), status);
            if status == StatusCode::SERVICE_UNAVAILABLE {
                drop(held.take());
            }
        }
        drop(sender);
        driver.await??;
        server.await??;
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_preface_and_idle_connection_terminate() -> anyhow::Result<()> {
        let sessions = Arc::new(Semaphore::new(1));
        let (_client, socket) = duplex(128);
        assert!(serve(socket, sessions.clone()).await.is_err());
        let (client, socket) = duplex(8192);
        let server = tokio::spawn(serve(socket, sessions));
        let (_sender, driver) = client::handshake(client).await?;
        let driver = tokio::spawn(driver);
        server.await??;
        let _ = driver.await?;
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn relay_preserves_half_close_and_flow_control() -> anyhow::Result<()> {
        exercise_relay::<false>().await
    }

    #[tokio::test(start_paused = true)]
    async fn naive_padding_crosses_data_frames_and_stops_after_eight_records() -> anyhow::Result<()>
    {
        exercise_relay::<true>().await
    }

    async fn exercise_relay<const PADDED: bool>() -> anyhow::Result<()> {
        let (client, socket) = duplex(8192);
        let (upstream, mut peer) = duplex(128);
        let (sender, driver) = client::Builder::new()
            .initial_window_size(1024)
            .handshake::<_, Bytes>(client)
            .await?;
        let driver = tokio::spawn(driver);
        let mut connection = server::handshake(socket).await?;
        let mut sender = sender.ready().await?;
        let request = Request::connect("www.example.com:443")
            .version(Version::HTTP_2)
            .body(())?;
        let (response, mut send) = sender.send_request(request, false)?;
        let (req, mut reply) = connection.accept().await.unwrap()?;
        let server = tokio::spawn(async move { connection.accept().await });
        let out = reply.send_response(Response::new(()), false)?;
        let relay = tokio::spawn(relay::<PADDED>(req.into_body(), out, upstream));
        let mut recv = response.await?.into_body();
        if PADDED {
            for byte in b"abcdefgh" {
                send.send_data(Bytes::from_static(&[0]), false)?;
                send.send_data(Bytes::copy_from_slice(&[1, 2, *byte, 0, 0]), false)?;
            }
        }
        send.send_data(Bytes::from_static(b"request"), true)?;
        let mut request = Vec::new();
        peer.read_to_end(&mut request).await?;
        let expected = if PADDED {
            &b"abcdefghrequest"[..]
        } else {
            b"request"
        };
        assert_eq!(request, expected);
        let reader = async {
            let mut data = Vec::new();
            while let Some(frame) = recv.data().await {
                let frame = frame?;
                data.extend_from_slice(&frame);
                recv.flow_control().release_capacity(frame.len())?;
            }
            Ok::<_, anyhow::Error>(data)
        };
        let payload = vec![9; 512 * 1024];
        let writer = async {
            peer.write_all(&payload).await?;
            peer.shutdown().await
        };
        let (bytes, sent) = tokio::join!(reader, writer);
        sent?;
        let bytes = bytes?;
        if PADDED {
            let mut wire = bytes.as_slice();
            let mut data = Vec::new();
            for _ in 0..8 {
                let count = usize::from(u16::from_be_bytes([wire[0], wire[1]]));
                let padding = usize::from(wire[2]);
                assert!(count > 0);
                data.extend_from_slice(&wire[3..3 + count]);
                wire = &wire[3 + count + padding..];
            }
            assert!(!wire.is_empty());
            data.extend_from_slice(wire);
            assert_eq!(data, payload);
        } else {
            assert_eq!(bytes, payload);
        }
        relay.await??;
        driver.abort();
        server.abort();
        Ok(())
    }
}
