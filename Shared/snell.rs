use std::io;

use argon2::{Algorithm, Argon2, Params, Version};
use bytes::{Bytes, BytesMut};
use ring::{
    aead::{AES_128_GCM, Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey},
    rand::{SecureRandom, SystemRandom},
};
use tokio_util::codec::{Decoder, Encoder};

// https://opensnell.com/docs/protocol
// https://docs.rs/meowz-proxy/latest/meowz_proxy/snell/v3/
const MAX_DATA: usize = 0x3fff;
const TAG: usize = 16;

#[derive(Clone, Copy)]
pub(super) enum Format {
    V1,
    V2And3,
    V4And5,
}

impl Format {
    pub(super) const PAIRED: Self = Self::from_version(4).unwrap();

    pub(super) const fn from_version(version: u8) -> Option<Self> {
        match version {
            1 => Some(Self::V1),
            2 | 3 => Some(Self::V2And3),
            4 | 5 => Some(Self::V4And5),
            _ => None,
        }
    }
}

pub(super) fn random(bytes: &mut [u8]) -> io::Result<()> {
    SystemRandom::new()
        .fill(bytes)
        .map_err(|_| io::Error::other("Snell RNG failure"))
}

pub(super) fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Snell record")
}

pub(super) struct Direction {
    format: Format,
    key: LessSafeKey,
    counter: u64,
}

impl Direction {
    pub(super) fn new(format: Format, psk: &str, salt: &[u8; 16]) -> io::Result<Self> {
        let params = Params::new(8, 3, 1, Some(32)).map_err(|_| invalid())?;
        let mut secret = [0; 32];
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(psk.as_bytes(), salt, &mut secret)
            .map_err(|_| invalid())?;
        let algorithm = match format {
            Format::V1 => &CHACHA20_POLY1305,
            _ => &AES_128_GCM,
        };
        let key =
            UnboundKey::new(algorithm, &secret[..algorithm.key_len()]).map_err(|_| invalid())?;
        Ok(Self {
            format,
            key: LessSafeKey::new(key),
            counter: 0,
        })
    }

    fn nonce(&mut self) -> io::Result<Nonce> {
        let mut bytes = [0; 12];
        bytes[..8].copy_from_slice(&self.counter.to_le_bytes());
        self.counter = self.counter.checked_add(1).ok_or_else(invalid)?;
        Ok(Nonce::assume_unique_for_key(bytes))
    }

    fn open(&mut self, bytes: &mut [u8]) -> io::Result<()> {
        let nonce = self.nonce()?;
        self.key
            .open_in_place(nonce, Aad::empty(), bytes)
            .map_err(|_| invalid())?;
        Ok(())
    }

    pub(super) fn seal(&mut self, data: &[u8], dst: &mut BytesMut) -> io::Result<()> {
        let start = dst.len();
        dst.extend_from_slice(data);
        let nonce = self.nonce()?;
        let tag = self
            .key
            .seal_in_place_separate_tag(nonce, Aad::empty(), &mut dst[start..])
            .map_err(|_| invalid())?;
        dst.extend_from_slice(tag.as_ref());
        Ok(())
    }

    pub(super) fn frame(&mut self, data: &[u8], dst: &mut BytesMut) -> io::Result<()> {
        let [hi, lo] = (data.len() as u16).to_be_bytes();
        let mut padding = 0;
        match self.format {
            Format::V1 | Format::V2And3 => self.seal(&[hi, lo], dst)?,
            Format::V4And5 => {
                if self.counter == 0 {
                    let mut extra = [0];
                    random(&mut extra)?;
                    padding = 256 + usize::from(extra[0]);
                }
                let [a, b] = (padding as u16).to_be_bytes();
                self.seal(&[4, 0, 0, a, b, hi, lo], dst)?;
            }
        }
        let start = dst.len();
        dst.resize(start + padding, 0);
        if padding != 0 {
            random(&mut dst[start..])?;
        }
        self.seal(data, dst)?;
        interleave(&mut dst[start..], padding);
        Ok(())
    }
}

fn interleave(buf: &mut [u8], padding: usize) {
    let (pad, payload) = buf.split_at_mut(padding);
    for (a, b) in pad.iter_mut().step_by(2).zip(payload.iter_mut().step_by(2)) {
        std::mem::swap(a, b);
    }
}

pub(super) struct Records {
    pub(super) rx: Direction,
    pub(super) body: Option<(usize, usize)>,
}

impl Encoder<&[u8]> for Direction {
    type Error = io::Error;
    fn encode(&mut self, data: &[u8], dst: &mut BytesMut) -> io::Result<()> {
        for chunk in data.chunks(MAX_DATA) {
            self.frame(chunk, dst)?;
        }
        Ok(())
    }
}

impl Decoder for Records {
    type Item = Bytes;
    type Error = io::Error;

    fn decode(&mut self, src: &mut BytesMut) -> io::Result<Option<Bytes>> {
        if self.body.is_none() {
            let header = match self.rx.format {
                Format::V1 | Format::V2And3 => 2,
                Format::V4And5 => 7,
            };
            if src.len() < header + TAG {
                return Ok(None);
            }
            let mut raw = src.split_to(header + TAG);
            self.rx.open(&mut raw)?;
            let (padding, size) = match raw[..header] {
                [a, b] => (0, u16::from_be_bytes([a, b])),
                [4, 0, 0, a, b, c, d] => (u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d])),
                _ => return Err(invalid()),
            };
            if size == 0 && padding == 0 {
                return Ok(Some(Bytes::new()));
            }
            if size == 0 || usize::from(size) > MAX_DATA || usize::from(padding) > MAX_DATA {
                return Err(invalid());
            }
            self.body = Some((usize::from(padding), usize::from(size)));
        }
        let (padding, size) = self.body.unwrap();
        let needed = padding + size + TAG;
        if src.len() < needed {
            src.reserve(needed - src.len());
            return Ok(None);
        }
        self.body = None;
        let mut raw = src.split_to(needed);
        interleave(&mut raw, padding);
        let mut data = raw.split_off(padding);
        self.rx.open(&mut data)?;
        data.truncate(size);
        Ok(Some(data.freeze()))
    }

    fn decode_eof(&mut self, src: &mut BytesMut) -> io::Result<Option<Bytes>> {
        match self.decode(src)? {
            None if !src.is_empty() || self.body.is_some() => Err(invalid()),
            result => Ok(result),
        }
    }
}
