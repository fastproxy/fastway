//! https://github.com/klzgrad/naiveproxy/blob/master/src/net/tools/naive/naive_padding_socket.cc
use std::io;

use bytes::{Buf, BufMut, Bytes, BytesMut};
use tokio_util::codec::{Decoder, Encoder};

const PADDED_FRAMES: usize = 8;

pub(crate) fn header() -> String {
    let mut value: String = (0..16)
        .map(|_| b"!#$()+<>?@[]^`{}"[rand::random_range(0..16)] as char)
        .collect();
    value.extend(std::iter::repeat_n('~', rand::random_range(14..46)));
    value
}

pub(super) struct Padding(usize);

impl Default for Padding {
    fn default() -> Self {
        Self(PADDED_FRAMES)
    }
}

impl Padding {
    pub(super) fn active(&self) -> bool {
        self.0 != 0
    }
}

impl Encoder<&[u8]> for Padding {
    type Error = io::Error;

    fn encode(&mut self, data: &[u8], dst: &mut BytesMut) -> io::Result<()> {
        for chunk in data.chunks(u16::MAX as usize) {
            if !self.active() {
                dst.extend_from_slice(chunk);
                continue;
            }
            let padding = rand::random::<u8>();
            dst.put_u16(chunk.len() as u16);
            dst.put_u8(padding);
            dst.extend_from_slice(chunk);
            dst.put_bytes(0, padding as usize);
            self.0 -= 1;
        }
        Ok(())
    }
}

impl Decoder for Padding {
    type Item = Bytes;
    type Error = io::Error;

    fn decode(&mut self, src: &mut BytesMut) -> io::Result<Option<Bytes>> {
        while self.active() {
            let [hi, lo, padding, ..] = src[..] else {
                return Ok(None);
            };
            let len = usize::from(u16::from_be_bytes([hi, lo]));
            if src.len() < 3 + len + usize::from(padding) {
                return Ok(None);
            }
            src.advance(3);
            let bytes = src.split_to(len).freeze();
            src.advance(usize::from(padding));
            self.0 -= 1;
            if !bytes.is_empty() {
                return Ok(Some(bytes));
            }
        }
        Ok((!src.is_empty()).then(|| src.split().freeze()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_fragmentation_large_writes_and_switch_to_plain_data() -> io::Result<()> {
        let mut encoder = Padding(PADDED_FRAMES);
        let mut decoder = Padding(PADDED_FRAMES);
        let mut wire = BytesMut::new();
        let data = vec![42; 65536];
        for _ in 0..5 {
            encoder.encode(&data, &mut wire)?;
        }
        let mut buf = BytesMut::new();
        let mut result = Vec::new();
        for chunk in wire.chunks(117) {
            buf.extend_from_slice(chunk);
            while let Some(frame) = decoder.decode(&mut buf)? {
                result.extend_from_slice(&frame);
            }
        }
        assert!(buf.is_empty());
        assert_eq!(result, data.repeat(5));
        assert_eq!(decoder.0, 0);
        Ok(())
    }

    #[test]
    fn never_releases_truncated_frames() {
        let mut decoder = Padding(PADDED_FRAMES);
        let mut buf = BytesMut::from(&b"\0\x01\x02X0"[..]);
        assert!(decoder.decode_eof(&mut buf).is_err());
    }
}
