use std::io::{self, ErrorKind};

use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::{Bytes, BytesMut};
use ssr_client_rs::{
    crypto::{
        CipherType,
        cipher_env::{CipherEnv, DecryptContext, EncryptContext},
    },
    protocol::{Protocol, verify_simple::VerifySimple},
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_util::{
    codec::{Decoder, Encoder, Framed},
    io::{SinkWriter, StreamReader},
};

pub(super) fn password(key: &[u8; 32]) -> String {
    STANDARD.encode(key)
}

pub(super) fn stream<S: AsyncRead + AsyncWrite + Unpin>(
    socket: S,
    key: &[u8; 32],
    ssr: bool,
) -> anyhow::Result<impl AsyncRead + AsyncWrite + Unpin + use<S>> {
    // Stock SSR uses origin/plain with AEAD. verify_simple is a stream
    // protocol, so its authentication and integrity come from the outer TLS.
    let method = if ssr {
        CipherType::AES256CTR
    } else {
        CipherType::AES256GCM
    };
    let env = CipherEnv::with_method(&password(key), method)?;
    let (send, iv) = env.create_encrypt_ctx()?;
    let records = Records {
        env,
        send: Box::new(send),
        recv: None,
        verify: ssr.then(Frames::default),
    };
    let mut wire = Framed::new(socket, records);
    wire.write_buffer_mut().extend_from_slice(&iv);
    Ok(SinkWriter::new(StreamReader::new(wire)))
}

struct Records {
    env: CipherEnv,
    send: Box<EncryptContext>,
    recv: Option<Box<DecryptContext>>,
    verify: Option<Frames>,
}

impl Encoder<&[u8]> for Records {
    type Error = io::Error;

    fn encode(&mut self, src: &[u8], dst: &mut BytesMut) -> io::Result<()> {
        let encoded;
        let plain = if let Some(ssr) = &mut self.verify {
            encoded = ssr
                .protocol
                .client_pre_encrypt(src)
                .map_err(io::Error::other)?;
            &encoded
        } else {
            src
        };
        dst.extend_from_slice(
            &self
                .env
                .encrypt_ctx(&mut self.send, plain, false)
                .map_err(io::Error::other)?,
        );
        Ok(())
    }
}

impl Decoder for Records {
    type Item = Bytes;
    type Error = io::Error;

    fn decode(&mut self, src: &mut BytesMut) -> io::Result<Option<Bytes>> {
        if src.is_empty() {
            return Ok(None);
        }
        let recv = if let Some(recv) = &mut self.recv {
            recv
        } else {
            let len = self.env.iv_len();
            if src.len() < len {
                return Ok(None);
            }
            let (recv, _) = self
                .env
                .create_decrypt_ctx_from_ciphertext(&src.split_to(len))
                .map_err(io::Error::other)?;
            self.recv.insert(Box::new(recv))
        };
        let mut data = self.env.decrypt_ctx(recv, src).map_err(io::Error::other)?;
        src.clear();
        if let Some(frames) = &mut self.verify {
            data = frames.unpack(&data)?;
        }
        Ok((!data.is_empty()).then(|| Bytes::from(data)))
    }

    fn decode_eof(&mut self, src: &mut BytesMut) -> io::Result<Option<Bytes>> {
        let decoded = self.decode(src)?;
        if decoded.is_none()
            && (!src.is_empty() || self.verify.as_ref().is_some_and(|f| !f.pending.is_empty()))
        {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        Ok(decoded)
    }
}

#[derive(Default)]
struct Frames {
    protocol: VerifySimple,
    pending: BytesMut,
}

impl Frames {
    fn unpack(&mut self, bytes: &[u8]) -> io::Result<Vec<u8>> {
        self.pending.extend_from_slice(bytes);
        // A TLS read may end in the middle of a verify_simple
        // frame. Check the lengths before passing whole frames to the plugin.
        let mut end = 0;
        while let [hi, lo, pad, ..] = &self.pending[end..] {
            let length = usize::from(u16::from_be_bytes([*hi, *lo]));
            if !(1..=16).contains(pad)
                || !(7..=2006).contains(&length.saturating_sub(usize::from(*pad)))
            {
                return Err(ErrorKind::InvalidData.into());
            }
            if end + length > self.pending.len() {
                break;
            }
            end += length;
        }
        self.protocol
            .client_post_decrypt(&self.pending.split_to(end))
            .map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_simple_respects_fragmentation_and_frame_bounds() {
        let mut frames = Frames::default();
        let frame = frames.protocol.client_pre_encrypt(b"sample").unwrap();
        let mut decoded = Vec::new();
        for byte in frame {
            decoded.extend(frames.unpack(&[byte]).unwrap());
        }
        assert_eq!(decoded, b"sample");
        for invalid in [[0, 8, 17], [0, 12, 12], [0, 12, 0], [8, 0, 1]] {
            assert!(Frames::default().unpack(&invalid).is_err());
        }
    }
}
