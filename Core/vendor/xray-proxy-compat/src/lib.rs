pub use upstream::*;

pub mod mux {
    use std::io;

    pub use upstream::mux::*;

    // Some VMess servers send 16 KiB TCP payloads. Only the fixed eight-byte
    // header below qualifies. Keep MAX_PAYLOAD and the encoder at 8 KiB.
    const MAX_DOWNLINK: usize = 16 * 1024;
    pub const MAX_FRAME: usize = 8 + MAX_DOWNLINK;

    pub fn decode(input: &[u8]) -> io::Result<Option<(Frame<'_>, usize)>> {
        if let [0, 4, a, b, 2, 1, hi, lo, body @ ..] = input {
            let len = usize::from(u16::from_be_bytes([*hi, *lo]));
            if MAX_PAYLOAD < len && len <= MAX_DOWNLINK {
                let Some(payload) = body.get(..len) else {
                    return Ok(None);
                };
                let frame = Frame {
                    session_id: u16::from_be_bytes([*a, *b]),
                    status: Status::Keep,
                    error: false,
                    target: None,
                    global_id: None,
                    payload: Some(payload),
                };
                return Ok(Some((frame, 8 + len)));
            }
        }
        upstream::mux::decode(input)
    }
}
