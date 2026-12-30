use super::append_random;
use aes::Aes128;
use aes::cipher::{Array, BlockCipherEncrypt, KeyInit};
use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, Mac};
use md5::{Digest, Md5};
use sha1::Sha1;
use std::io;
use zeroize::Zeroizing;

#[derive(Clone, Copy)]
pub(super) enum Hash {
    Md5,
    Sha1,
}

impl Hash {
    pub(super) fn tag<const N: usize>(self, key: &[u8], data: &[u8]) -> [u8; N] {
        let mut tag = [0; N];
        match self {
            Self::Md5 => {
                let mut mac =
                    Hmac::<Md5>::new_from_slice(key).expect("HMAC accepts all key lengths");
                mac.update(data);
                tag.copy_from_slice(&mac.finalize().into_bytes()[..N]);
            }
            Self::Sha1 => {
                use hmac_ssr::{Hmac, KeyInit, Mac};
                let mut mac = Hmac::<sha1_ssr::Sha1>::new_from_slice(key)
                    .expect("HMAC accepts all key lengths");
                mac.update(data);
                tag.copy_from_slice(&mac.finalize().into_bytes()[..N]);
            }
        }
        tag
    }

    fn salt(self) -> &'static [u8] {
        match self {
            Self::Md5 => b"auth_aes128_md5",
            Self::Sha1 => b"auth_aes128_sha1",
        }
    }
}

pub(super) struct AesAuth {
    hash: Hash,
    uid: Option<u32>,
    key: Zeroizing<Vec<u8>>,
    send: u32,
    recv: u32,
    overhead: usize,
}

impl AesAuth {
    pub(super) fn new(
        hash: Hash,
        flow_key: &[u8],
        param: &str,
        overhead: usize,
    ) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid SSR auth parameter");
        let (uid, key) = if let Some((id, password)) = param.split_once(':') {
            if password.is_empty() {
                return Err(invalid());
            }
            let id = id.parse::<u32>().map_err(|_| invalid())?;
            let key = match hash {
                Hash::Md5 => Md5::digest(password).to_vec(),
                Hash::Sha1 => Sha1::digest(password).to_vec(),
            };
            (Some(id), key)
        } else if param.is_empty() || param.parse::<u32>().is_ok() {
            (None, flow_key.to_vec())
        } else {
            return Err(invalid());
        };
        Ok(Self {
            hash,
            uid,
            key: Zeroizing::new(key),
            send: 1,
            recv: 1,
            overhead,
        })
    }

    pub(super) fn write_hello(&self, iv_key: &[u8], id: [u8; 12], input: &[u8], out: &mut Vec<u8>) {
        let pad = rand::random_range(0..if input.len() > 400 { 512 } else { 1024 });
        let size = 35 + pad + input.len();
        let mut block = Array::from([0; 16]);
        block[..12].copy_from_slice(&id);
        block[12..14].copy_from_slice(&(size as u16).to_le_bytes());
        block[14..].copy_from_slice(&(pad as u16).to_le_bytes());

        // One AES-CBC block with an all-zero IV. The 16-byte key is the first EVP_BytesToKey digest.
        let encoded = Zeroizing::new(STANDARD.encode(&*self.key));
        let key: [u8; 16] = Md5::new()
            .chain_update(encoded.as_bytes())
            .chain_update(self.hash.salt())
            .finalize()
            .into();
        Aes128::new(&key.into()).encrypt_block(&mut block);

        out.push(rand::random());
        out.extend_from_slice(&self.hash.tag::<6>(iv_key, out));
        out.extend_from_slice(&self.uid.unwrap_or_else(rand::random).to_le_bytes());
        out.extend_from_slice(&block);
        out.extend_from_slice(&self.hash.tag::<4>(iv_key, &out[7..]));
        append_random(out, pad);
        out.extend_from_slice(input);
        out.extend_from_slice(&self.hash.tag::<4>(&self.key, out));
    }

    pub(super) fn max_padding(&self, payload: usize) -> usize {
        1460usize
            .saturating_sub(self.overhead)
            .saturating_sub(8 + payload)
            .max(1)
    }

    fn frame_tag<const N: usize>(&self, sequence: u32, data: &[u8]) -> [u8; N] {
        let key = Zeroizing::new([&self.key[..], &sequence.to_le_bytes()].concat());
        self.hash.tag(&key, data)
    }

    pub(super) fn send_tag<const N: usize>(&self, data: &[u8]) -> [u8; N] {
        self.frame_tag(self.send, data)
    }

    pub(super) fn recv_tag<const N: usize>(&self, data: &[u8]) -> [u8; N] {
        self.frame_tag(self.recv, data)
    }

    pub(super) fn sent(&mut self) {
        self.send = self.send.wrapping_add(1);
    }

    pub(super) fn received(&mut self) {
        self.recv = self.recv.wrapping_add(1);
    }
}
