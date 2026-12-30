use super::ConnectionId;
use adler2::adler32_slice;
use rand::Rng;
use std::{
    io,
    time::{SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

mod aes128;
use aes128::{AesAuth, Hash};

#[cfg(test)]
mod tests;

pub(super) struct Auth {
    frames: Frames,
    hello: Option<Hello>,
    pending: Vec<u8>,
    verified_size: Option<usize>,
}

struct Hello {
    id: ConnectionId,
    iv_key: Zeroizing<Vec<u8>>,
    iv_len: usize,
}

// The old Fastway peers use the non-complemented CRC and smaller frames.
// Select the layout before dialing. Never retry a different layout on failure.
const LEGACY_CHUNK: usize = 2_000;
enum Frames {
    Simple,
    LegacySimple { expect_intro: bool },
    Sha1,
    Sha1V2,
    Sha1V4,
    Aes(AesAuth),
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid SSR auth frame")
}

pub(super) fn validate(protocol: &str, param: &str) -> io::Result<()> {
    Frames::new(protocol, &[], param, 0).map(drop)
}

impl Auth {
    pub(super) fn new(
        protocol: &str,
        key: &[u8],
        iv: &[u8],
        param: &str,
        overhead: usize,
        id: ConnectionId,
    ) -> io::Result<Self> {
        Ok(Self {
            frames: Frames::new(protocol, key, param, overhead)?,
            // verify_simple uses the ordinary simple frames without a login frame.
            hello: (protocol != "verify_simple").then(|| Hello {
                id,
                iv_key: Zeroizing::new([iv, key].concat()),
                iv_len: iv.len(),
            }),
            pending: Vec::new(),
            verified_size: None,
        })
    }

    pub(super) fn encode(&mut self, mut input: &[u8]) -> io::Result<Vec<u8>> {
        let mut out = Vec::with_capacity(input.len());
        if input.is_empty() {
            return Ok(out);
        }
        if let Some(hello) = self.hello.take() {
            const MAX_HELLO_PAYLOAD: usize = 512;
            let (head, rest) = input.split_at(input.len().min(MAX_HELLO_PAYLOAD));
            self.frames.write_hello(hello, head, &mut out)?;
            input = rest;
        }
        let size = if matches!(self.frames, Frames::LegacySimple { .. }) {
            LEGACY_CHUNK
        } else {
            8_000
        };
        for chunk in input.chunks(size) {
            self.frames.write_data(chunk, &mut out);
        }
        Ok(out)
    }

    pub(super) fn decode(&mut self, mut input: &[u8]) -> io::Result<Vec<u8>> {
        let header = self.frames.header_len();
        if !self.pending.is_empty() {
            let size = if let Some(size) = self.verified_size {
                size
            } else {
                take(&mut self.pending, &mut input, header);
                if self.pending.len() < header {
                    return Ok(Vec::new());
                }
                let size = self.frames.read_header(&self.pending)?;
                self.verified_size = Some(size);
                size
            };
            take(&mut self.pending, &mut input, size);
            if self.pending.len() < size {
                return Ok(Vec::new());
            }
        }

        let mut out = Vec::with_capacity(self.pending.len() + input.len());
        if !self.pending.is_empty() {
            out.extend_from_slice(self.frames.read_data(&self.pending)?);
            self.pending.clear();
            self.verified_size = None;
        }
        while input.len() >= header {
            let size = self.frames.read_header(input)?;
            let Some((frame, rest)) = input.split_at_checked(size) else {
                self.verified_size = Some(size);
                break;
            };
            out.extend_from_slice(self.frames.read_data(frame)?);
            input = rest;
        }
        self.pending.extend_from_slice(input);
        Ok(out)
    }

    pub(super) fn is_pending(&self) -> bool {
        !self.pending.is_empty()
    }
}

fn take(out: &mut Vec<u8>, input: &mut &[u8], target: usize) {
    let n = (target - out.len()).min(input.len());
    out.extend_from_slice(&input[..n]);
    *input = &input[n..];
}

impl Frames {
    fn new(protocol: &str, key: &[u8], param: &str, overhead: usize) -> io::Result<Self> {
        match protocol {
            "auth_simple" | "verify_simple" if param == "fastway-legacy" => {
                Ok(Self::LegacySimple {
                    expect_intro: protocol == "auth_simple",
                })
            }
            "auth_simple" | "verify_simple" => Ok(Self::Simple),
            "auth_sha1" => Ok(Self::Sha1),
            "auth_sha1_v2" => Ok(Self::Sha1V2),
            "auth_sha1_v4" => Ok(Self::Sha1V4),
            "auth_aes128_md5" => Ok(Self::Aes(AesAuth::new(Hash::Md5, key, param, overhead)?)),
            "auth_aes128_sha1" => Ok(Self::Aes(AesAuth::new(Hash::Sha1, key, param, overhead)?)),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsupported SSR auth protocol",
            )),
        }
    }

    fn write_hello(&mut self, hello: Hello, input: &[u8], out: &mut Vec<u8>) -> io::Result<()> {
        let mut id = [0; 12];
        if matches!(self, Self::Sha1V2) {
            id[..8].copy_from_slice(&hello.id.client);
        } else {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(io::Error::other)?;
            id[..4].copy_from_slice(&(now.as_secs() as u32).to_le_bytes());
            id[4..8].copy_from_slice(&hello.id.client[..4]);
        }
        id[8..].copy_from_slice(&hello.id.counter.to_le_bytes());
        match self {
            Self::Simple | Self::LegacySimple { .. } => {
                self.write_data(&[&id[..], input].concat(), out)
            }
            Self::Aes(aes) => aes.write_hello(&hello.iv_key, id, input, out),
            _ => {
                let pad = self.padding(input.len(), true);
                let len = ((6 + pad + id.len() + input.len() + 10) as u16).to_be_bytes();
                let mut crc = crc32fast::Hasher::new();
                match self {
                    Self::Sha1V2 => crc.update(b"auth_sha1_v2"),
                    Self::Sha1V4 => {
                        crc.update(&len);
                        crc.update(b"auth_sha1_v4");
                        out.extend_from_slice(&len);
                    }
                    _ => {}
                }
                crc.update(&hello.iv_key[hello.iv_len..]);
                out.extend_from_slice(&crc.finalize().to_le_bytes());
                if !matches!(self, Self::Sha1V4) {
                    out.extend_from_slice(&len);
                }
                self.write_padding(pad, out);
                out.extend_from_slice(&id);
                out.extend_from_slice(input);
                out.extend_from_slice(&Hash::Sha1.tag::<10>(&hello.iv_key, out));
            }
        }
        Ok(())
    }

    fn header_len(&self) -> usize {
        match self {
            Self::Sha1V4 | Self::Aes(_) => 4,
            _ => 2,
        }
    }

    fn length_bytes(&self, length: u16) -> [u8; 2] {
        match self {
            Self::Aes(_) => length.to_le_bytes(),
            _ => length.to_be_bytes(),
        }
    }

    fn length(&self, bytes: &[u8]) -> usize {
        let pair = [bytes[0], bytes[1]];
        match self {
            Self::Aes(_) => u16::from_le_bytes(pair) as usize,
            _ => u16::from_be_bytes(pair) as usize,
        }
    }

    fn padding(&self, payload: usize, hello: bool) -> usize {
        let max = match self {
            Self::Simple | Self::LegacySimple { .. } => 16,
            Self::Sha1 if hello => 128,
            Self::Sha1 => 16,
            Self::Sha1V2 if payload <= 400 => 1026,
            Self::Sha1V2 if payload <= 1300 => 128,
            Self::Sha1V4 if payload <= 400 => 514,
            Self::Sha1V4 if payload <= 1200 => 258,
            Self::Aes(aes) => aes.max_padding(payload),
            _ => 1,
        };
        rand::random_range(1..=max)
    }

    fn write_padding(&self, size: usize, out: &mut Vec<u8>) {
        let start = out.len();
        if size <= 128 {
            out.push(size as u8);
        } else {
            out.push(255);
            out.extend_from_slice(&self.length_bytes(size as u16));
        }
        append_random(out, start + size - out.len());
    }

    fn write_data(&mut self, payload: &[u8], out: &mut Vec<u8>) {
        let start = out.len();
        let padding = self.padding(payload.len(), false);
        let size = self.header_len() + padding + payload.len() + 4;
        let len = self.length_bytes(size as u16);
        out.extend_from_slice(&len);
        match self {
            Self::Sha1V4 => out.extend_from_slice(&crc32fast::hash(&len).to_le_bytes()[..2]),
            Self::Aes(aes) => out.extend_from_slice(&aes.send_tag::<2>(&len)),
            _ => {}
        }
        self.write_padding(padding, out);
        out.extend_from_slice(payload);
        let body = &out[start..];
        let checksum = match self {
            Self::Simple => (!crc32fast::hash(body)).to_le_bytes(),
            Self::LegacySimple { .. } => crc32fast::hash(body).to_le_bytes(),
            Self::Aes(aes) => aes.send_tag::<4>(body),
            _ => adler32_slice(body).to_le_bytes(),
        };
        out.extend_from_slice(&checksum);
        if let Self::Aes(aes) = self {
            aes.sent();
        }
    }

    fn read_header(&self, frame: &[u8]) -> io::Result<usize> {
        let size = self.length(frame);
        if !(self.header_len() + 5..8192).contains(&size) {
            return Err(invalid());
        }
        let expected = match self {
            Self::LegacySimple { .. } if size > 2 + 16 + LEGACY_CHUNK + 4 => return Err(invalid()),
            Self::Sha1V4 => (crc32fast::hash(&frame[..2]) as u16).to_le_bytes(),
            Self::Aes(aes) => aes.recv_tag::<2>(&frame[..2]),
            _ => return Ok(size),
        };
        if !bool::from(expected.ct_eq(&frame[2..4])) {
            return Err(invalid());
        }
        Ok(size)
    }

    fn read_data<'a>(&mut self, frame: &'a [u8]) -> io::Result<&'a [u8]> {
        let (body, checksum) = frame.split_at(frame.len() - 4);
        let expected = match self {
            Self::Simple => (!crc32fast::hash(body)).to_le_bytes(),
            Self::LegacySimple { .. } => crc32fast::hash(body).to_le_bytes(),
            Self::Aes(aes) => aes.recv_tag::<4>(body),
            _ => adler32_slice(body).to_le_bytes(),
        };
        if !bool::from(expected.ct_eq(checksum)) {
            return Err(invalid());
        }
        let data = &body[self.header_len()..];
        let padding = match data[0] {
            0 => return Err(invalid()),
            17.. if matches!(self, Self::LegacySimple { .. }) => return Err(invalid()),
            255 if !matches!(self, Self::Simple | Self::Sha1) => {
                let size = self.length(data.get(1..3).ok_or_else(invalid)?);
                if size < 3 {
                    return Err(invalid());
                }
                size
            }
            size => size as usize,
        };
        let payload = data.get(padding..).ok_or_else(invalid)?;
        match self {
            Self::Aes(aes) => aes.received(),
            Self::LegacySimple { expect_intro } => {
                if payload.is_empty() || payload.len() > LEGACY_CHUNK {
                    return Err(invalid());
                }
                if *expect_intro {
                    let data = payload.get(12..).ok_or_else(invalid)?;
                    *expect_intro = false;
                    return Ok(data);
                }
            }
            _ => {}
        }
        Ok(payload)
    }
}

fn append_random(out: &mut Vec<u8>, count: usize) {
    let start = out.len();
    out.resize(start + count, 0);
    rand::rng().fill(&mut out[start..]);
}
