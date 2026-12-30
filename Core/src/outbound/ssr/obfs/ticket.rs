use std::{
    io,
    time::{SystemTime, UNIX_EPOCH},
};

use bytes::BufMut;
use hmac::{Hmac, Mac};
use rand::Rng;
use sha1::Sha1;
use zeroize::Zeroizing;

use super::{RECORD, invalid};

const CHANGE_CIPHER_SPEC: &[u8] = &[20, 3, 3, 0, 1, 1];
const TAG: usize = 10;

pub(super) struct Auth(Box<Hmac<Sha1>>);

impl Auth {
    fn mac(&self, data: &[u8]) -> Hmac<Sha1> {
        let mut mac = (*self.0).clone();
        mac.update(data);
        mac
    }

    fn tag(&self, data: &[u8]) -> [u8; TAG] {
        let mut tag = [0; TAG];
        tag.copy_from_slice(&self.mac(data).finalize().into_bytes()[..TAG]);
        tag
    }

    fn check(&self, data: &[u8]) -> io::Result<()> {
        let (msg, tag) = data.split_last_chunk::<TAG>().ok_or_else(invalid)?;
        self.mac(msg)
            .verify_truncated_left(tag)
            .map_err(|_| invalid())
    }

    // The two tags cover the server random and the complete handshake, respectively.
    pub(super) fn verify(&self, src: &[u8]) -> io::Result<Option<usize>> {
        let Some(mut pos) = record_len(src, 22)? else {
            return Ok(None);
        };
        if pos < 76
            || src[5..7] != [2, 0]
            || usize::from(u16::from_be_bytes([src[7], src[8]])) != pos - 9
            || src[9..11] != [3, 3]
            || src[43] != 32
        {
            return Err(invalid());
        }
        self.check(&src[11..43])?;
        if src.get(pos) == Some(&22) {
            let Some(n) = record_len(&src[pos..], 22)? else {
                return Ok(None);
            };
            if n < 9 || src[pos + 5] != 4 {
                return Err(invalid());
            }
            pos += n;
        }
        let Some(change) = src.get(pos..pos + CHANGE_CIPHER_SPEC.len()) else {
            return Ok(None);
        };
        if change != CHANGE_CIPHER_SPEC {
            return Err(invalid());
        }
        pos += change.len();
        let Some(n) = record_len(&src[pos..], 22)? else {
            return Ok(None);
        };
        if n < 5 + TAG {
            return Err(invalid());
        }
        self.check(&src[..pos + n])?;
        Ok(Some(pos + n))
    }
}

pub(super) fn record_len(src: &[u8], kind: u8) -> io::Result<Option<usize>> {
    if src.len() < 5 {
        return Ok(None);
    }
    let n = usize::from(u16::from_be_bytes([src[3], src[4]]));
    if src[..3] != [kind, 3, 3] || !(1..=RECORD).contains(&n) {
        return Err(invalid());
    }
    Ok((src.len() >= 5 + n).then_some(5 + n))
}

pub(super) fn handshake(key: &[u8], host: &str) -> io::Result<(Auth, Vec<u8>, Vec<u8>)> {
    let mut rng = rand::rng();
    let session = rng.random::<[u8; 32]>();
    let mut secret = Zeroizing::new(key.to_vec());
    secret.extend_from_slice(&session);
    let auth = Auth(Box::new(
        Hmac::new_from_slice(&secret).map_err(|_| invalid())?,
    ));

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    let mut hello = vec![22, 3, 1, 0, 0, 1, 0, 0, 0, 3, 3];
    hello.put_u32(now.as_secs() as u32);
    hello.extend_from_slice(&rng.random::<[u8; 18]>());
    hello.extend_from_slice(&auth.tag(&hello[11..]));
    hello.push(32);
    hello.extend_from_slice(&session);
    hello.extend_from_slice(&[0, 4, 0xc0, 0x2f, 0xc0, 0x30, 1, 0]);
    let extensions = hello.len();
    hello.put_u16(0);
    if !host.is_empty() {
        let len = host.len() as u16;
        hello.put_u16(0);
        hello.put_u16(len + 5);
        hello.put_u16(len + 3);
        hello.push(0);
        hello.put_u16(len);
        hello.extend_from_slice(host.as_bytes());
    }
    hello.put_u16(35);
    hello.put_u16(192);
    let mut ticket = [0u8; 192];
    rng.fill(&mut ticket[..]);
    hello.extend_from_slice(&ticket);
    for offset in [3, 7, extensions] {
        let len = (hello.len() - offset - 2) as u16;
        hello[offset..offset + 2].copy_from_slice(&len.to_be_bytes());
    }

    let mut finished = CHANGE_CIPHER_SPEC.to_vec();
    finished.extend_from_slice(&[22, 3, 3, 0, 32]);
    finished.extend_from_slice(&rng.random::<[u8; 22]>());
    finished.extend_from_slice(&auth.tag(&finished));
    Ok((auth, hello, finished))
}
