use super::*;
use std::time::Duration;
use tokio::{io::duplex, time::timeout};

const VARIANTS: [Transport; 3] = [Transport::Shadowsocks, Transport::Ssr, Transport::VMess];

#[tokio::test]
async fn private_peers_preserve_destination_bytes_and_half_close() -> Result<()> {
    for kind in VARIANTS {
        for host in ["example.test", "192.0.2.3", "2001:db8::1"] {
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
                assert_eq!(address, super::super::authority(&target));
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
