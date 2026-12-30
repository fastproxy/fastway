use std::io::{self, ErrorKind};

use aes_gcm::{
    AeadInOut, AesGcm, KeyInit,
    aead::{
        Nonce, Tag,
        consts::{U12, U16},
    },
};
use cfb_mode::{
    BufDecryptor, BufEncryptor,
    cipher::{BlockCipher, BlockEncrypt, KeyInit as BlockKeyInit, KeyIvInit},
};
use chacha20poly1305_ssr::XChaCha20Poly1305;
use hkdf::Hkdf;
use md5::{Digest, Md5};
use sha1_ssr::Sha1;
use shadowsocks_crypto::{
    CipherKind,
    utils::random_iv_or_salt,
    v1::{Cipher as StreamCipher, openssl_bytes_to_key},
};
use zeroize::Zeroizing;

use crate::outbound::{
    BoxStream,
    private_ss::{Suite, record_stream},
};

type Transform = Box<dyn FnMut(&mut [u8]) -> io::Result<()> + Send>;
type Start = fn(&[u8], &[u8], bool) -> io::Result<Transform>;

#[derive(Clone, Copy)]
enum Method {
    None,
    Shared(Suite),
    Stream(Start),
    Aead(Start),
}

#[derive(Clone)]
pub(super) struct Cipher {
    method: Method,
    key: Zeroizing<Vec<u8>>,
    iv_len: usize,
}

impl Cipher {
    pub(super) fn new(
        name: &str,
        password: &str,
        protocol: &str,
        ticket_records: bool,
    ) -> io::Result<Self> {
        let (method, key_len, iv_len) = match name {
            "none" => (Method::None, 16, 0),
            // Ticket records frequently split AES blocks. Buffer those
            // partial blocks and keep the established path for raw streams.
            "aes-128-cfb" if ticket_records => (Method::Stream(aes_cfb::<aes::Aes128>), 16, 16),
            "aes-192-cfb" if ticket_records => (Method::Stream(aes_cfb::<aes::Aes192>), 24, 16),
            "aes-256-cfb" if ticket_records => (Method::Stream(aes_cfb::<aes::Aes256>), 32, 16),
            "rc4-md5-6" => (Method::Stream(rc4_md5_6), 16, 6),
            "bf-cfb" => (Method::Stream(cfb::<blowfish::Blowfish>), 16, 8),
            "cast5-cfb" => (Method::Stream(cfb::<cast5::Cast5>), 16, 8),
            "des-cfb" => (Method::Stream(cfb::<des::Des>), 8, 8),
            "idea-cfb" => (Method::Stream(cfb::<idea::Idea>), 16, 8),
            "rc2-cfb" => (Method::Stream(cfb::<rc2::Rc2>), 16, 8),
            "seed-cfb" => (Method::Stream(cfb::<kisaseed::SEED>), 16, 16),
            "aes-192-gcm" => (Method::Aead(aead::<AesGcm<aes::Aes192, U12>>), 24, 24),
            "xchacha20-ietf-poly1305" => (Method::Aead(aead::<XChaCha20Poly1305>), 32, 32),
            _ => {
                let suite = Suite::new(name, "origin").map_err(|_| {
                    io::Error::new(ErrorKind::InvalidInput, "unsupported SSR cipher")
                })?;
                (Method::Shared(suite), suite.key_len(), suite.iv_len())
            }
        };
        // The original four protocols predate the 16-byte key convention
        // for table and none. Select the wire format before any bytes are sent.
        let key = if matches!(name, "none" | "table")
            && matches!(
                protocol,
                "verify_simple" | "auth_simple" | "auth_sha1" | "auth_sha1_v2"
            ) {
            Zeroizing::new(password.as_bytes().to_vec())
        } else {
            let mut key = Zeroizing::new(vec![0; key_len]);
            openssl_bytes_to_key(password.as_bytes(), &mut key);
            key
        };
        Ok(Self {
            method,
            key,
            iv_len,
        })
    }

    pub(super) fn key(&self) -> &[u8] {
        &self.key
    }

    pub(super) fn is_plain(&self) -> bool {
        matches!(self.method, Method::None)
    }

    pub(super) fn iv(&self) -> Vec<u8> {
        let mut iv = vec![0; self.iv_len];
        random_iv_or_salt(&mut iv);
        iv
    }

    pub(super) fn open(&self, socket: BoxStream, iv: &[u8]) -> io::Result<BoxStream> {
        if iv.len() != self.iv_len {
            return Err(ErrorKind::InvalidInput.into());
        }
        let (start, tag_len) = match self.method {
            Method::None => return Ok(socket),
            Method::Shared(suite) => {
                let wire = suite
                    .open_with_key(socket, self.key.clone(), iv)
                    .map_err(io::Error::other)?;
                return Ok(Box::new(wire));
            }
            Method::Stream(start) => (start, 0),
            Method::Aead(start) => (start, 16),
        };
        let key = self.key.clone();
        let send = start(&key, iv, true)?;
        Ok(Box::new(record_stream(
            socket,
            iv,
            tag_len,
            false,
            send,
            move |iv| start(&key, iv, false),
        )))
    }
}

fn rc4_md5_6(key: &[u8], iv: &[u8], _: bool) -> io::Result<Transform> {
    let stream_key = Md5::new().chain_update(key).chain_update(iv).finalize();
    let mut cipher = StreamCipher::new(CipherKind::RC4, &stream_key, &[]);
    Ok(Box::new(move |data| {
        cipher.encrypt_packet(data);
        Ok(())
    }))
}

fn transform(mut update: impl FnMut(&mut [u8]) + Send + 'static) -> Transform {
    Box::new(move |data| {
        update(data);
        Ok(())
    })
}

fn aes_cfb<C>(key: &[u8], iv: &[u8], encrypt: bool) -> io::Result<Transform>
where
    C: cfb_mode_aes::cipher::BlockCipherEncrypt + KeyInit + Send + 'static,
{
    use cfb_mode_aes::cipher::KeyIvInit as _;
    if encrypt {
        let mut cipher = cfb_mode_aes::BufEncryptor::<C>::new_from_slices(key, iv)
            .map_err(|_| ErrorKind::InvalidInput)?;
        Ok(transform(move |data| cipher.encrypt(data)))
    } else {
        let mut cipher = cfb_mode_aes::BufDecryptor::<C>::new_from_slices(key, iv)
            .map_err(|_| ErrorKind::InvalidInput)?;
        Ok(transform(move |data| cipher.decrypt(data)))
    }
}

fn cfb<C>(key: &[u8], iv: &[u8], encrypt: bool) -> io::Result<Transform>
where
    C: BlockCipher + BlockEncrypt + BlockKeyInit + Send + 'static,
{
    if encrypt {
        let mut cipher =
            BufEncryptor::<C>::new_from_slices(key, iv).map_err(|_| ErrorKind::InvalidInput)?;
        Ok(transform(move |data| cipher.encrypt(data)))
    } else {
        let mut cipher =
            BufDecryptor::<C>::new_from_slices(key, iv).map_err(|_| ErrorKind::InvalidInput)?;
        Ok(transform(move |data| cipher.decrypt(data)))
    }
}

fn aead<C>(key: &[u8], salt: &[u8], encrypt: bool) -> io::Result<Transform>
where
    C: AeadInOut<TagSize = U16> + KeyInit + Send + 'static,
{
    let mut subkey = Zeroizing::new(vec![0; key.len()]);
    Hkdf::<Sha1>::new(Some(salt), key)
        .expand(b"ss-subkey", &mut subkey)
        .map_err(|_| ErrorKind::InvalidInput)?;
    let cipher = C::new_from_slice(&subkey).map_err(|_| ErrorKind::InvalidInput)?;
    let mut nonce = Nonce::<C>::default();
    Ok(Box::new(move |packet| {
        let len = packet.len().checked_sub(16).ok_or(ErrorKind::InvalidData)?;
        let (data, tag) = packet.split_at_mut(len);
        if encrypt {
            let mac = cipher
                .encrypt_inout_detached(&nonce, &[], data.into())
                .map_err(|_| ErrorKind::InvalidData)?;
            tag.copy_from_slice(&mac);
        } else {
            let mac = Tag::<C>::try_from(&*tag).map_err(|_| ErrorKind::InvalidData)?;
            cipher
                .decrypt_inout_detached(&nonce, &[], data.into(), &mac)
                .map_err(|_| ErrorKind::InvalidData)?;
        }
        for byte in &mut nonce {
            *byte = byte.wrapping_add(1);
            if *byte != 0 {
                return Ok(());
            }
        }
        Err(ErrorKind::InvalidData.into())
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

    #[tokio::test]
    async fn matches_independent_ciphertexts_in_both_directions() -> anyhow::Result<()> {
        let request = b"\x03\x0cexample.test\x01\xbbrequest";
        for (name, iv_len, sample) in [
            ("none", 0, "AwxleGFtcGxlLnRlc3QBu3JlcXVlc3Q="),
            ("table", 0, "clWOMUrlMrqON4yOj4zJsvaOChWOj4w="),
            ("rc4", 0, "Vl1/3ktDpz0GiSgeup0yjE/pluKiMBI="),
            ("rc4-md5", 16, "tpVDAYVRZWJFU3RySlA5TC5MoU1blqs="),
            ("rc4-md5-6", 6, "1WzYOIC6Ik+76HArCAZXreivy1V/GRk="),
            ("aes-128-cfb", 16, "+4YKpqmrr2hInUfQDN13XLGd7+UtAQg="),
            ("aes-192-cfb", 16, "1ZCylzkrD/l1rp5uweHhCoCrmm5Z3iU="),
            ("aes-256-cfb", 16, "h8at1sYsM92rh66rI604v0FyPrjAzWs="),
            ("aes-128-ctr", 16, "+4YKpqmrr2hInUfQDN13XJRvaLeLMtc="),
            ("aes-192-ctr", 16, "1ZCylzkrD/l1rp5uweHhCvtB5rv4lIk="),
            ("aes-256-ctr", 16, "h8at1sYsM92rh66rI604v/BsfUxgXbs="),
            ("camellia-128-cfb", 16, "3TweEnTriWBaxS2875CWAt12Tt3nfLA="),
            ("camellia-192-cfb", 16, "5pRoak+9QD72/Jn6llBn8VFlIq3PI18="),
            ("camellia-256-cfb", 16, "GaS0bg91TkSrFivvapCDGFiWejcwGUo="),
            ("bf-cfb", 8, "toYVoDt6jSuvq6yFJPakm/P6dpRwhv0="),
            ("cast5-cfb", 8, "l7JwmvipzB1YZmarvvKTGGwb8Jnvemw="),
            ("des-cfb", 8, "a9FZNWa9ev9gK8zC98Rz8u9cB30RtmQ="),
            ("idea-cfb", 8, "ucHMc9VrU9CYuH5a33r1bx7Yri/J2sU="),
            ("rc2-cfb", 8, "yMgWRTs3qKTOxA2ZuE3fiGbUjQlCY68="),
            ("seed-cfb", 16, "LzZJ7lNZjrPn2iShRvfmo65Acyod3+E="),
            ("salsa20", 8, "CYCCrYxI07oSfWBHIpl2xC5yxNUYvrk="),
            ("chacha20", 8, "YhU5mey9Dsmpy6mA9Flx+kP3qdZeVsg="),
            ("chacha20-ietf", 12, "SqBqirjwdTWR6gqkh82UF8xg0kZ7Xrk="),
            (
                "aes-128-gcm",
                16,
                "1kNF4EMwYyW8DXHRA8FO9BBgKbF/t9Eak9+yVmse2hzLetscmcuPPNeeSXpHp/W3o2UAOUGEh0Or",
            ),
            (
                "aes-192-gcm",
                24,
                "yI+wFWB/1YnnVgxqR3WhXewakcUSS7kUq6SDA3KYhPieNdxMWJsh2NGbTTTsLPkeOz6MzKCB0aQ3",
            ),
            (
                "aes-256-gcm",
                32,
                "yMMsXxQUjdKaMMwk9vsICHfttJ1yfCcp5vshHJ2Bo+tNllglzryqloG+wQ0FqWE8zHPynohRq5Jt",
            ),
            (
                "chacha20-ietf-poly1305",
                32,
                "rVjElh5yYE/BdzVxetR2kQnPacHmoEX55O0b1ENDT1y8i67YlcqG/SGzMxNyXYg3uA/U4VjcfeeI",
            ),
            (
                "xchacha20-ietf-poly1305",
                32,
                "mTZaGNxgCRXPMWU7+q4uUs10DigyTCy5zN8d7YdO+AZtHmszPnvU2BnTIi9dbKWpm+wG6hdUfGYF",
            ),
        ] {
            for ticket in [false, true] {
                let cipher = Cipher::new(name, "fixture", "origin", ticket)?;
                let iv = (0..iv_len).collect::<Vec<u8>>();
                assert_eq!(cipher.iv().len(), iv.len(), "{name}");
                let mut expected = iv.clone();
                let body = STANDARD.decode(sample)?;
                expected.extend_from_slice(&body);

                let (client, mut peer) = duplex(3);
                let mut stream = cipher.open(Box::new(client), &iv)?;
                let (sent, received) = tokio::try_join!(
                    async {
                        let mut sent = Vec::new();
                        peer.read_to_end(&mut sent).await?;
                        peer.write_all(&expected).await?;
                        peer.shutdown().await?;
                        io::Result::Ok(sent)
                    },
                    async {
                        if body.len() == request.len() {
                            for chunk in request.chunks(5) {
                                stream.write_all(chunk).await?;
                            }
                        } else {
                            stream.write_all(request).await?;
                        }
                        stream.shutdown().await?;
                        let mut received = Vec::new();
                        stream.read_to_end(&mut received).await?;
                        io::Result::Ok(received)
                    }
                )?;
                assert_eq!(sent, expected, "{name}");
                assert_eq!(received, request, "{name}");
            }
        }
        Ok(())
    }

    #[test]
    fn legacy_keys_for_ciphers_without_a_fixed_key_size() -> io::Result<()> {
        for name in ["none", "table"] {
            for protocol in ["verify_simple", "auth_simple", "auth_sha1", "auth_sha1_v2"] {
                let cipher = Cipher::new(name, "synthetic", protocol, false)?;
                assert_eq!(cipher.key(), b"synthetic");
            }
            assert_eq!(
                Cipher::new(name, "synthetic", "auth_chain_a", false)?
                    .key()
                    .len(),
                16
            );
        }
        Ok(())
    }

    #[test]
    fn authentication_key_without_iv() -> io::Result<()> {
        for name in ["none", "table", "rc4"] {
            let cipher = Cipher::new(name, "fixture", "origin", false)?;
            assert_eq!(cipher.key(), &Md5::digest(b"fixture")[..]);
        }
        assert!(Cipher::new("unknown", "fixture", "origin", false).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn extra_aead_methods_reject_corrupt_and_truncated_records() -> io::Result<()> {
        for name in ["aes-192-gcm", "xchacha20-ietf-poly1305"] {
            let cipher = Cipher::new(name, "fixture", "origin", false)?;
            let (client, mut peer) = duplex(256);
            let mut stream = cipher.open(Box::new(client), &cipher.iv())?;
            stream.write_all(b"data").await?;
            stream.shutdown().await?;
            let mut wire = Vec::new();
            peer.read_to_end(&mut wire).await?;
            *wire.last_mut().unwrap() ^= 1;
            for (end, kind) in [
                (wire.len(), ErrorKind::InvalidData),
                (wire.len() - 1, ErrorKind::UnexpectedEof),
            ] {
                let (client, mut peer) = duplex(256);
                let mut stream = cipher.open(Box::new(client), &cipher.iv())?;
                peer.write_all(&wire[..end]).await?;
                peer.shutdown().await?;
                let mut data = Vec::new();
                assert_eq!(
                    stream.read_to_end(&mut data).await.unwrap_err().kind(),
                    kind,
                    "{name}"
                );
                assert!(data.is_empty());
            }
        }
        Ok(())
    }
}
