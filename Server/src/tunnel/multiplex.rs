use std::{
    future::poll_fn,
    io::{self, ErrorKind},
    sync::Arc,
};

use bytes::Bytes;
use h2::{
    RecvStream, SendStream,
    server::{self, SendResponse},
};
use http::{Method, Request, Response, StatusCode, Version, header};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, split},
    sync::{Notify, Semaphore},
    task::JoinSet,
    time::timeout,
};

use super::{DIAL, HEADER, MAX_HEADER, Target, with_idle};

const STREAMS: usize = 96;
const PARENT_IDLE: std::time::Duration = std::time::Duration::from_secs(90);

pub async fn serve(
    client: impl AsyncRead + AsyncWrite + Unpin,
    sessions: Arc<Semaphore>,
) -> anyhow::Result<()> {
    let handshake = server::Builder::new()
        .max_concurrent_streams(STREAMS as u32)
        .max_header_list_size(MAX_HEADER as u32)
        .initial_window_size(1024 * 1024)
        .initial_connection_window_size(4 * 1024 * 1024)
        .max_send_buffer_size(64 * 1024)
        .handshake(client);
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
                    let _ = connect(request, reply).await;
                });
            }
        }
    }
}

fn target<T>(request: &Request<T>) -> Option<Target<'_>> {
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

fn reject(reply: &mut SendResponse<Bytes>, status: StatusCode) -> io::Result<()> {
    reply
        .send_response(response(status), true)
        .map_err(io::Error::other)?;
    Ok(())
}

async fn connect(request: Request<RecvStream>, mut reply: SendResponse<Bytes>) -> io::Result<()> {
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
    upstream.set_nodelay(true)?;
    let send = reply
        .send_response(response(StatusCode::OK), false)
        .map_err(io::Error::other)?;
    relay(request.into_body(), send, upstream).await
}

async fn relay(
    mut recv: RecvStream,
    mut send: SendStream<Bytes>,
    upstream: impl AsyncRead + AsyncWrite + Unpin,
) -> io::Result<()> {
    let (mut reader, mut writer) = split(upstream);
    let progress = Notify::new();
    let upload = async {
        while let Some(frame) = recv.data().await {
            let frame = frame.map_err(io::Error::other)?;
            if !frame.is_empty() {
                writer.write_all(&frame).await?;
                recv.flow_control()
                    .release_capacity(frame.len())
                    .map_err(io::Error::other)?;
                progress.notify_one();
            }
        }
        writer.shutdown().await
    };
    let download = async {
        let mut buffer = [0; 16 * 1024];
        loop {
            let count = tokio::select! {
                result = reader.read(&mut buffer) => result?,
                _ = poll_fn(|cx| send.poll_reset(cx)) => return Err(ErrorKind::BrokenPipe.into()),
            };
            if count == 0 {
                return send.send_data(Bytes::new(), true).map_err(io::Error::other);
            }
            let mut bytes = Bytes::copy_from_slice(&buffer[..count]);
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
    use tokio::io::duplex;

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
        let relay = tokio::spawn(relay(req.into_body(), out, upstream));
        let mut recv = response.await?.into_body();
        send.send_data(Bytes::from_static(b"request"), true)?;
        let mut request = Vec::new();
        peer.read_to_end(&mut request).await?;
        assert_eq!(request, b"request");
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
        assert_eq!(bytes?, payload);
        relay.await??;
        driver.abort();
        server.abort();
        Ok(())
    }
}
