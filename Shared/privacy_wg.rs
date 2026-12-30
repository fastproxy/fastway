use rustls::ConnectionCommon;
use zeroize::Zeroizing;

// Both greetings are application data on a dedicated, mutually authenticated
// TLS connection. A private protocol name in ClientHello would be public.
pub const OPEN: &[u8] = b"fastway-wg/1";
pub const READY: &[u8] = b"ready-wg/1";
pub const ACCEPTED: u8 = 2;
pub const TOKEN_LEN: usize = 24;
pub const MAX_PACKET: usize = 1536;

pub struct Keys {
    pub registration: [u8; TOKEN_LEN],
    pub upload: Header,
    pub download: Header,
}

impl Keys {
    pub fn derive<T>(tls: &ConnectionCommon<T>) -> Result<Self, rustls::Error> {
        const LABEL: &[u8] = b"EXPORTER-Fastway privacy-wg v1";
        let header = |context: &[u8]| {
            let mut key = Zeroizing::new([0; 32]);
            tls.export_keying_material(&mut key[..], LABEL, Some(context))?;
            Ok::<_, rustls::Error>(Header(key))
        };
        Ok(Self {
            registration: tls.export_keying_material([0; TOKEN_LEN], LABEL, Some(b"bind"))?,
            upload: header(b"upload")?,
            download: header(b"download")?,
        })
    }
}

pub struct Header(Zeroizing<[u8; 32]>);

impl Header {
    fn frame(packet: &[u8]) -> bool {
        matches!(
            (packet.get(..4), packet.len()),
            (Some([1, 0, 0, 0]), 148)
                | (Some([2, 0, 0, 0]), 92)
                | (Some([3, 0, 0, 0]), 64)
                | (Some([4, 0, 0, 0]), 32..=MAX_PACKET)
        )
    }

    // Only the header changes. WireGuard still handles authentication and replay.
    fn apply(&self, packet: &mut [u8]) {
        let (header, body) = packet.split_at_mut(16);
        let mask = blake3::keyed_hash(&self.0, &body[..16]);
        for (byte, mask) in header.iter_mut().zip(mask.as_bytes()) {
            *byte ^= mask;
        }
        if mask.as_bytes()[1..4] == [0; 3] {
            header[1] ^= 1;
        }
    }

    pub fn protect(&self, packet: &mut [u8]) -> bool {
        if !Self::frame(packet) {
            return false;
        }
        self.apply(packet);
        true
    }

    pub fn restore(&self, packet: &mut [u8]) -> bool {
        if !(32..=MAX_PACKET).contains(&packet.len()) || packet[1..4] == [0; 3] {
            return false;
        }
        self.apply(packet);
        Self::frame(packet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_only_protected_frames_in_the_original_direction_and_session() {
        let tx = Header(Zeroizing::new([1; 32]));
        let other = Header(Zeroizing::new([2; 32]));
        for (kind, size) in [(1, 148), (2, 92), (3, 64), (4, 32), (4, 1392)] {
            let mut packet = vec![0x55; size];
            packet[..4].copy_from_slice(&[kind, 0, 0, 0]);
            let original = packet.clone();
            assert!(!tx.restore(&mut packet));
            assert!(tx.protect(&mut packet));
            assert_ne!(&packet[..16], &original[..16]);
            assert_eq!(&packet[16..], &original[16..]);
            assert!(!other.restore(&mut packet.clone()));
            assert!(tx.restore(&mut packet));
            assert_eq!(packet, original);
        }
    }

    #[test]
    fn rejects_malformed_or_truncated_input() {
        let header = Header(Zeroizing::new([1; 32]));
        for (kind, size) in [
            (0, 0),
            (1, 147),
            (2, 148),
            (3, 32),
            (4, 31),
            (4, MAX_PACKET + 1),
            (5, 64),
        ] {
            let mut packet = vec![0; size];
            if size != 0 {
                packet[0] = kind;
            }
            assert!(!header.protect(&mut packet));
            assert!(!header.restore(&mut packet));
        }
    }
}
