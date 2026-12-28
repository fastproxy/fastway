use super::*;
use std::time::Duration;
use tokio::{io::duplex, time::timeout};

const VARIANTS: [Transport; 3] = [Transport::Shadowsocks, Transport::Ssr, Transport::VMess];

#[tokio::test]
async fn private_peers_preserve_destination_bytes_and_half_close() -> Result<()> {
    for kind in VARIANTS {
        for host in ["example.test", "192.0.2.3"] {
            let target = Destination::new(host, 443)?;
            let (client, gateway) = duplex(509);
            let request: Vec<_> = (0..71_177).map(|n| (n % 251) as u8).collect();
            let reply: Vec<_> = (0..125_397).map(|n| (n % 83) as u8).collect();
            let user = async {
                let mut stream = open(kind, client, [7; 32], &target).await?;
                stream.write_all(&request).await?;
                stream.shutdown().await?;
                let mut received = Vec::new();
                stream.read_to_end(&mut received).await?;
                ensure!(received == reply, "wrong response for {}", kind.id());
                Ok::<_, anyhow::Error>(())
            };
            let server = async {
                let (address, mut stream) = peer::accept(kind, gateway, [7; 32]).await?;
                assert_eq!(address, format!("{host}:443"));
                stream.write_u8(0).await?;
                stream.flush().await?;
                let mut received = Vec::new();
                stream.read_to_end(&mut received).await?;
                ensure!(received == request, "wrong request for {}", kind.id());
                stream.write_all(&reply).await?;
                stream.shutdown().await?;
                Ok::<_, anyhow::Error>(())
            };
            timeout(Duration::from_secs(5), async {
                tokio::try_join!(user, server)
            })
            .await??;
        }
    }
    Ok(())
}

#[tokio::test]
async fn no_open_before_success_or_after_denial() -> Result<()> {
    for kind in VARIANTS {
        let target = Destination::new("example.test", 443)?;
        let (client, gateway) = duplex(2048);
        let pending = open(kind, client, [11; 32], &target);
        tokio::pin!(pending);
        let (_, mut stream) = tokio::select! {
            _ = &mut pending => anyhow::bail!("opened without response"),
            result = peer::accept(kind, gateway, [11; 32]) => result?,
        };
        assert!(
            timeout(Duration::from_millis(15), &mut pending)
                .await
                .is_err()
        );
        stream.write_u8(1).await?;
        stream.flush().await?;
        assert!(timeout(Duration::from_secs(1), pending).await?.is_err());
    }
    Ok(())
}

#[tokio::test]
async fn unauthenticated_aead_headers_never_produce_a_target() -> Result<()> {
    for kind in [Transport::Shadowsocks, Transport::VMess] {
        let target = Destination::new("example.test", 80)?;
        let (client, gateway) = duplex(2048);
        let pair = async {
            tokio::join!(
                open(kind, client, [1; 32], &target),
                peer::accept(kind, gateway, [2; 32])
            )
        };
        let (user, server) = timeout(Duration::from_secs(1), pair).await?;
        assert!(server.is_err() && user.is_err());
    }
    Ok(())
}

#[tokio::test]
async fn ssr_frames_interoperate_with_the_stock_ssr_client() -> Result<()> {
    use ssr_client_rs::{
        CipherType, ObfsType, ProtocolType, SsrClient, SsrClientConfig, TargetAddr,
    };
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let client = SsrClient::new(SsrClientConfig {
        server: address.ip().to_string(),
        server_port: address.port(),
        password: private_ss::password(&[31; 32]),
        method: CipherType::AES256CTR,
        protocol: ProtocolType::VerifySimple,
        obfs: ObfsType::Plain,
        ..Default::default()
    });
    let user = async {
        let socket = TcpStream::connect(address).await?;
        let dst = TargetAddr::Domain("example.test".into(), 443);
        let mut stream = client.open_session_over(socket, dst).await?;
        stream.write_all(b"request").await?;
        stream.flush().await?;
        let mut reply = [0; 5];
        stream.read_exact(&mut reply).await?;
        assert_eq!(&reply, b"hello");
        Ok::<_, anyhow::Error>(())
    };
    let gateway = async {
        let (socket, _) = listener.accept().await?;
        let (endpoint, mut stream) = peer::accept(Transport::Ssr, socket, [31; 32]).await?;
        assert_eq!(endpoint, "example.test:443");
        let mut bytes = [0; 7];
        stream.read_exact(&mut bytes).await?;
        assert_eq!(&bytes, b"request");
        stream.write_all(b"hello").await?;
        stream.shutdown().await?;
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(3), async {
        tokio::try_join!(gateway, user)
    })
    .await??;
    Ok(())
}
