use std::{
    io,
    time::{SystemTime, UNIX_EPOCH},
};

use aes::{
    Aes128,
    cipher::{Array, BlockCipherEncrypt, KeyInit},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, Mac};
use md5::{Digest, Md5};
use rand::RngCore;
use rc4::{Rc4, StreamCipher};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use super::ConnectionId;

const FRAME_OVERHEAD: usize = 4;
const MAX_BODY: usize = 4095;

pub(super) struct Chain {
    header: Option<[u8; 36]>,
    tx: Direction,
    rx: Direction,
    mac_key: Zeroizing<Vec<u8>>,
    padding: Padding,
    overhead: usize,
    pending: Vec<u8>,
}

struct Direction {
    stream: Rc4,
    previous: [u8; 16],
    sequence: u32,
}

struct Handshake {
    id: ConnectionId,
    time: u32,
    nonce: [u8; 4],
}

struct Parameters<'a> {
    user: Option<(u32, &'a [u8])>,
    interval: u64,
}

pub(super) fn validate(protocol: &str, param: &str) -> io::Result<()> {
    parameters(protocol, param).map(|_| ())
}

fn parameters<'a>(protocol: &str, mut param: &'a str) -> io::Result<Parameters<'a>> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid SSR chain parameters");
    if !matches!(
        protocol.as_bytes(),
        b"auth_chain_a"
            | b"auth_chain_b"
            | b"auth_chain_c"
            | b"auth_chain_d"
            | b"auth_chain_e"
            | b"auth_chain_f"
    ) {
        return Err(invalid());
    }
    let mut interval = 86400;
    if protocol == "auth_chain_f"
        && let Some((prefix, suffix)) = param.rsplit_once('#')
        && (!prefix.contains(':') || suffix.bytes().all(|b| b.is_ascii_digit()))
    {
        interval = suffix
            .parse()
            .ok()
            .filter(|v| *v != 0)
            .ok_or_else(invalid)?;
        param = prefix;
    }
    let user = match param.split_once(':') {
        Some((uid, secret)) if !secret.is_empty() => {
            Some((uid.parse().map_err(|_| invalid())?, secret.as_bytes()))
        }
        None if param.is_empty() || param.parse::<u32>().is_ok() => None,
        _ => return Err(invalid()),
    };
    Ok(Parameters { user, interval })
}

fn tag(key: &[u8], bytes: &[u8]) -> [u8; 16] {
    let mut mac = Hmac::<Md5>::new_from_slice(key).expect("HMAC supports any key length");
    mac.update(bytes);
    mac.finalize().into_bytes().into()
}

impl Direction {
    fn new(previous: [u8; 16], key: &[u8; 16]) -> io::Result<Self> {
        let stream = Rc4::new_from_slice(key)
            .map_err(|_| io::Error::other("invalid SSR chain stream key length"))?;
        Ok(Self {
            stream,
            previous,
            sequence: 1,
        })
    }

    fn mask(&self, length: u16) -> u16 {
        length ^ u16::from_le_bytes([self.previous[14], self.previous[15]])
    }

    fn authenticate(&self, key: &mut [u8], frame: &[u8]) -> [u8; 16] {
        let suffix = key.len() - 4;
        key[suffix..].copy_from_slice(&self.sequence.to_le_bytes());
        tag(key, frame)
    }

    fn advance(&mut self, digest: [u8; 16]) -> io::Result<()> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| io::Error::other("SSR chain frame limit reached"))?;
        self.previous = digest;
        Ok(())
    }
}

impl Chain {
    pub(super) fn new(
        protocol: &str,
        key: &[u8],
        iv: &[u8],
        param: &str,
        overhead: usize,
        id: ConnectionId,
    ) -> io::Result<Self> {
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_secs() as u32;
        Self::start(
            protocol,
            key,
            iv,
            param,
            overhead,
            Handshake {
                id,
                time,
                nonce: rand::random(),
            },
        )
    }

    fn start(
        protocol: &str,
        key: &[u8],
        iv: &[u8],
        param: &str,
        overhead: usize,
        hello: Handshake,
    ) -> io::Result<Self> {
        let Parameters { user, interval } = parameters(protocol, param)?;
        let (uid, secret) = user.unwrap_or_else(|| (rand::random(), key));
        let overhead = u16::try_from(overhead)
            .ok()
            .and_then(|v| v.checked_add(FRAME_OVERHEAD as u16))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid SSR overhead"))?;
        let mut header = [0; 36];
        let client = tag(&Zeroizing::new([iv, key].concat()), &hello.nonce);
        header[..4].copy_from_slice(&hello.nonce);
        header[4..12].copy_from_slice(&client[..8]);
        for ((dst, id), mask) in header[12..16]
            .iter_mut()
            .zip(uid.to_le_bytes())
            .zip(&client[8..12])
        {
            *dst = id ^ mask;
        }

        let mut block = Array::from([0; 16]);
        block[..4].copy_from_slice(&hello.time.to_le_bytes());
        block[4..8].copy_from_slice(&hello.id.client[..4]);
        block[8..12].copy_from_slice(&hello.id.counter.to_le_bytes());
        block[12..14].copy_from_slice(&overhead.to_le_bytes());

        // One AES-CBC block with a zero IV. Both SSR passwords use the first EVP_BytesToKey block.
        let password = Zeroizing::new(STANDARD.encode(secret));
        let auth_key: [u8; 16] = Md5::new()
            .chain_update(password.as_bytes())
            .chain_update(protocol)
            .finalize()
            .into();
        Aes128::new(&auth_key.into()).encrypt_block(&mut block);
        header[16..32].copy_from_slice(&block);
        let server = tag(secret, &header[12..32]);
        header[32..].copy_from_slice(&server[..4]);
        let stream_key = Zeroizing::new(<[u8; 16]>::from(
            Md5::new()
                .chain_update(password.as_bytes())
                .chain_update(STANDARD.encode(client))
                .finalize(),
        ));
        let mac_key = Zeroizing::new([secret, &[0; 4]].concat());

        Ok(Self {
            header: Some(header),
            tx: Direction::new(client, &stream_key)?,
            rx: Direction::new(server, &stream_key)?,
            mac_key,
            padding: Padding::new(protocol, key, u64::from(hello.time) / interval),
            overhead: usize::from(overhead),
            pending: Vec::new(),
        })
    }

    pub(super) fn encode(&mut self, input: &[u8]) -> io::Result<Vec<u8>> {
        let mut out = Vec::with_capacity(input.len());
        if input.is_empty() {
            return Ok(out);
        }
        if let Some(header) = self.header.take() {
            out.extend_from_slice(&header);
        }
        let mut rng = rand::rng();
        for chunk in input.chunks(2800) {
            let start = out.len();
            let (before, after) = self
                .padding
                .layout(chunk.len(), self.overhead, self.tx.previous);
            out.extend_from_slice(&self.tx.mask(chunk.len() as u16).to_le_bytes());
            let data = out.len() + before;
            out.resize(data, 0);
            rng.fill_bytes(&mut out[start + 2..]);
            out.extend_from_slice(chunk);
            self.tx.stream.apply_keystream(&mut out[data..]);
            let end = out.len();
            out.resize(end + after, 0);
            rng.fill_bytes(&mut out[end..]);
            let digest = self.tx.authenticate(&mut self.mac_key, &out[start..]);
            self.tx.advance(digest)?;
            out.extend_from_slice(&digest[..2]);
        }
        Ok(out)
    }

    pub(super) fn decode(&mut self, mut input: &[u8]) -> io::Result<Vec<u8>> {
        let mut out = Vec::with_capacity(input.len());
        while !input.is_empty() {
            if self.pending.len() < 2 {
                let n = (2 - self.pending.len()).min(input.len());
                self.pending.extend_from_slice(&input[..n]);
                input = &input[n..];
                if self.pending.len() < 2 {
                    break;
                }
            }
            let length = usize::from(
                self.rx
                    .mask(u16::from_le_bytes([self.pending[0], self.pending[1]])),
            );
            let (before, after) = self.padding.layout(length, self.overhead, self.rx.previous);
            let body_len = before + length + after;
            if body_len > MAX_BODY {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "oversized SSR chain frame",
                ));
            }
            let total = body_len + FRAME_OVERHEAD;
            let n = (total - self.pending.len()).min(input.len());
            self.pending.extend_from_slice(&input[..n]);
            input = &input[n..];
            if self.pending.len() < total {
                break;
            }
            let (frame, received) = self.pending.split_at(total - 2);
            let digest = self.rx.authenticate(&mut self.mac_key, frame);
            if !bool::from(digest[..2].ct_eq(received)) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid SSR chain authentication",
                ));
            }
            let skip = if self.rx.sequence == 1 { 2 } else { 0 };
            if length < skip {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "missing SSR chain MSS",
                ));
            }
            self.rx.advance(digest)?;
            let data = &mut self.pending[2 + before..][..length];
            self.rx.stream.apply_keystream(data);
            out.extend_from_slice(&data[skip..]);
            self.pending.clear();
        }
        Ok(out)
    }

    pub(super) fn is_pending(&self) -> bool {
        !self.pending.is_empty()
    }
}

// SSR's packet layout uses XorShift128+ as a deterministic index generator.
struct LayoutRng(u64, u64);

impl LayoutRng {
    fn new(seed: [u8; 16]) -> Self {
        let word = u128::from_le_bytes(seed);
        Self(word as u64, (word >> 64) as u64)
    }

    fn next(&mut self) -> u64 {
        let x = self.0 ^ (self.0 << 23);
        let y = self.1;
        *self = Self(y, x ^ (x >> 17) ^ y ^ (y >> 26));
        self.1.wrapping_add(y)
    }

    fn index(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }

    fn sizes(&mut self, minimum: usize, extend: bool) -> Vec<usize> {
        let count = minimum + self.index(2 * minimum);
        let mut sizes = Vec::with_capacity(count);
        let mut largest = 0;
        while sizes.len() < count || (extend && largest < 1300 && sizes.len() < 64) {
            let size = self.index(2340) % 2040 % 1440;
            largest = largest.max(size);
            sizes.push(size);
        }
        sizes.sort_unstable();
        sizes
    }

    fn variable(&mut self, size: usize) -> usize {
        self.index(match size {
            0..=400 => 1021,
            401..=900 => 521,
            901..=1300 => 127,
            _ => 31,
        })
    }
}

enum Padding {
    Variable,
    TwoLists(Vec<usize>, Vec<usize>),
    RandomSize(Vec<usize>),
    Extended(Vec<usize>),
    Nearest(Vec<usize>),
}

impl Padding {
    fn new(protocol: &str, key: &[u8], epoch: u64) -> Self {
        let mut seed = [0; 16];
        let n = seed.len().min(key.len());
        seed[..n].copy_from_slice(&key[..n]);
        if protocol == "auth_chain_f" {
            for (v, mask) in seed.iter_mut().zip(epoch.to_be_bytes()) {
                *v ^= mask;
            }
        }
        let mut rng = LayoutRng::new(seed);
        match protocol {
            "auth_chain_a" => Self::Variable,
            "auth_chain_b" => Self::TwoLists(rng.sizes(4, false), rng.sizes(8, false)),
            "auth_chain_c" => Self::RandomSize(rng.sizes(12, false)),
            "auth_chain_d" => Self::Extended(rng.sizes(12, true)),
            "auth_chain_e" | "auth_chain_f" => Self::Nearest(rng.sizes(12, true)),
            _ => unreachable!("protocol already validated"),
        }
    }

    fn layout(&self, len: usize, overhead: usize, mut seed: [u8; 16]) -> (usize, usize) {
        if len > 1440 {
            return (0, 0);
        }
        seed[..2].copy_from_slice(&(len as u16).to_le_bytes());
        let mut rng = LayoutRng::new(seed);
        for _ in 0..4 {
            rng.next();
        }
        let size = len + overhead;
        let padding = match self {
            Self::Variable => rng.variable(len),
            Self::TwoLists(first, second) => {
                if len == 1440 {
                    return (0, 0);
                }
                let at = first.partition_point(|&target| target < size) + rng.index(first.len());
                if let Some(&target) = first.get(at) {
                    target - size
                } else {
                    let offset = rng.index(second.len());
                    let at = second.partition_point(|&target| target < size) + offset;
                    match second.get(at) {
                        Some(&target) => target - size,
                        None if offset + 1 == second.len() => rng.variable(len),
                        None => 0,
                    }
                }
            }
            Self::RandomSize(sizes) | Self::Extended(sizes) | Self::Nearest(sizes) => {
                if size >= sizes[sizes.len() - 1] {
                    if matches!(self, Self::RandomSize(_)) && size < 1440 {
                        rng.variable(size)
                    } else {
                        0
                    }
                } else {
                    let pos = sizes.partition_point(|&target| target < size);
                    let offset = if matches!(self, Self::Nearest(_)) {
                        0
                    } else {
                        rng.index(sizes.len() - pos)
                    };
                    sizes[pos + offset] - size
                }
            }
        };
        let prefix = if padding == 0 || len == 0 {
            0
        } else {
            (rng.next() % 8_589_934_609 % padding as u64) as usize
        };
        (prefix, padding - prefix)
    }
}

#[cfg(test)]
mod tests;
