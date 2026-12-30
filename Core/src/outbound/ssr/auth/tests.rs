use super::{Auth, ConnectionId, validate};
use aes::Aes128;
use aes::cipher::{Array, BlockCipherDecrypt, KeyInit};
use std::io;

const ADDRESS: &[u8] = &[1, 127, 0, 0, 1, 0, 80];

fn client(name: &str, param: &str) -> Auth {
    let id = ConnectionId {
        client: *b"abcdefgh",
        counter: 31,
    };
    Auth::new(name, b"synthetic key", b"synthetic iv", param, 5, id).unwrap()
}

const REPLIES: &[(&str, &[u8])] = &[
    ("auth_simple", b"\x00\x0b\x02Zabc\x34\xf4\x41\x1c"),
    ("auth_sha1", b"\x00\x0b\x02Zabc\x8e\x01\x05\x04"),
    ("auth_sha1_v2", b"\x00\x0d\xff\x00\x04Zabc\x91\x02\x30\x0b"),
    (
        "auth_sha1_v4",
        b"\x00\x0f\x6e\x0f\xff\x00\x04Zabc\x10\x03\xb6\x0f",
    ),
    (
        "auth_aes128_md5",
        b"\x0f\x00\x4f\xdf\xff\x04\x00Zabc\x9d\xd7\x76\x97",
    ),
    (
        "auth_aes128_sha1",
        b"\x0f\x00\xa4\x27\xff\x04\x00Zabc\xeb\xd0\x58\x32",
    ),
];

#[test]
fn fragmented_replies_require_complete_valid_frames() {
    for &(name, bytes) in REPLIES {
        for split in 1..bytes.len() {
            let mut auth = client(name, "");
            assert!(auth.decode(&bytes[..split]).unwrap().is_empty());
            assert!(auth.is_pending());
            assert_eq!(auth.decode(&bytes[split..]).unwrap(), b"abc");
            assert!(!auth.is_pending());
        }
        let mut corrupt = bytes.to_vec();
        *corrupt.last_mut().unwrap() ^= 1;
        let err = client(name, "").decode(&corrupt).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}

#[test]
fn coalesced_frames_can_end_and_resume_at_every_split() {
    for (name, param) in REPLIES.iter().map(|&(name, _)| (name, "")).chain([
        ("verify_simple", ""),
        ("verify_simple", "fastway-legacy"),
        ("auth_simple", "fastway-legacy"),
    ]) {
        let mut peer = client(name, param);
        if param.is_empty() && name != "verify_simple" {
            peer.encode(ADDRESS).unwrap();
        }
        let first = peer.encode(b"first").unwrap();
        let second = peer.encode(b"second").unwrap();
        let third = peer.encode(b"third").unwrap();
        let wire = [first.as_slice(), &second, &third].concat();
        if name.starts_with("auth_aes128_") {
            let mut receiver = client(name, param);
            let end = first.len() + second.len() + 4;
            assert!(receiver.decode(&wire[..5]).unwrap().is_empty());
            assert!(receiver.is_pending());
            assert_eq!(receiver.decode(&wire[5..end]).unwrap(), b"firstsecond");
            assert!(receiver.is_pending());
            assert_eq!(receiver.decode(&wire[end..]).unwrap(), b"third");
            assert!(!receiver.is_pending());
        }
        for split in 1..second.len() {
            let mut receiver = client(name, param);
            let (head, tail) = wire.split_at(first.len() + split);
            assert_eq!(receiver.decode(head).unwrap(), b"first");
            assert!(receiver.decode(&[]).unwrap().is_empty());
            assert!(receiver.is_pending());
            assert_eq!(receiver.decode(tail).unwrap(), b"secondthird");
            assert!(!receiver.is_pending());
        }

        let mut receiver = client(name, param);
        for byte in &first[..first.len() - 1] {
            assert!(receiver.decode(&[*byte]).unwrap().is_empty());
            assert!(receiver.is_pending());
        }
        assert_eq!(
            receiver.decode(&first[first.len() - 1..]).unwrap(),
            b"first"
        );
        assert!(!receiver.is_pending());
    }
}

#[test]
fn fragmented_invalid_headers_fail_before_any_body_bytes() {
    for &(name, bytes) in REPLIES {
        let mut receiver = client(name, "");
        let mut header = bytes[..4].to_vec();
        if matches!(name, "auth_simple" | "auth_sha1" | "auth_sha1_v2") {
            header = vec![0x20, 0];
        } else {
            header[2] ^= 1;
        }
        let (prefix, end) = header.split_at(header.len() - 1);
        assert!(receiver.decode(prefix).unwrap().is_empty());
        assert!(receiver.is_pending());
        assert_eq!(
            receiver.decode(end).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}

#[test]
fn corrupt_body_rejects_the_batch_even_after_a_valid_frame() {
    for &(name, _) in REPLIES {
        let mut peer = client(name, "");
        peer.encode(ADDRESS).unwrap();
        let first = peer.encode(b"first").unwrap();
        let mut second = peer.encode(b"second").unwrap();
        *second.last_mut().unwrap() ^= 1;
        let wire = [first.as_slice(), &second].concat();
        for split in [0, first.len() + 4, wire.len() - 1] {
            let mut receiver = client(name, "");
            let (head, tail) = wire.split_at(split);
            if split != 0 {
                assert_eq!(receiver.decode(head).unwrap(), b"first");
                assert!(receiver.is_pending());
            }
            assert_eq!(
                receiver.decode(tail).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }
}

#[test]
fn malformed_lengths_and_padding_are_rejected_even_with_valid_checksums() {
    for bytes in [
        &b"\x00\x06"[..],
        b"\x20\x00",
        b"\x00\x07\x00\x08\x00\x11\x00",
        b"\x00\x07\xff\x07\x01\x10\x01",
        b"\x00\x09\xff\x00\x02\x0b\x01\x28\x03",
        b"\x00\x09\xff\x00\x05\x0e\x01\x2b\x03",
    ] {
        assert!(client("auth_sha1_v2", "").decode(bytes).is_err());
    }
    for &(name, bytes) in &REPLIES[3..] {
        let mut header = bytes[..4].to_vec();
        header[2] ^= 1;
        assert!(client(name, "").decode(&header).is_err());
    }
}

#[test]
fn empty_reply_advances_only_the_receive_sequence() {
    let mut auth = client("auth_aes128_sha1", "");
    auth.encode(ADDRESS).unwrap();
    auth.encode(b"first write").unwrap();
    let data =
        b"\x09\x00\x4d\x44\x01\x73\x22\x3f\x22\x0f\x00\xf7\x3c\xff\x04\x00Zabc\xc2\x5c\x52\x03";
    assert_eq!(auth.decode(data).unwrap(), b"abc");
    assert!(auth.decode(data).is_err());
}

#[test]
fn multi_user_hello_carries_the_id_address_and_encrypted_length() {
    for (name, key, reply) in [
        (
            "auth_aes128_md5",
            b"\x1d\xea\x1c\x69\x04\xf2\x6c\x9e\x57\xfa\x0b\x55\xa5\xfd\xc3\xb6",
            b"\x0f\x00\x18\x10\xff\x04\x00Zabc\xde\xcc\x53\xa9",
        ),
        (
            "auth_aes128_sha1",
            b"\x44\xc5\x34\x92\x21\xf6\x63\xee\x6e\xc2\x80\x0c\xe9\x44\xd9\x5f",
            b"\x0f\x00\x30\x4d\xff\x04\x00Zabc\x18\xd1\xac\x4f",
        ),
    ] {
        let mut auth = client(name, "42:test:password");
        assert!(auth.encode(&[]).unwrap().is_empty());
        let hello = auth.encode(ADDRESS).unwrap();
        assert_eq!(hello[7..11], 42u32.to_le_bytes());
        let mut block = Array::try_from(&hello[11..27]).unwrap();
        Aes128::new(&(*key).into()).decrypt_block(&mut block);
        assert_eq!(&block[4..12], b"abcd\x1f\0\0\0");
        assert_eq!(block[12..14], (hello.len() as u16).to_le_bytes());
        let pad = u16::from_le_bytes([block[14], block[15]]) as usize;
        assert_eq!(&hello[31 + pad..hello.len() - 4], ADDRESS);
        assert_eq!(auth.decode(reply).unwrap(), b"abc");
        assert!(client(name, "").decode(reply).is_err());
    }
}

#[test]
fn large_writes_split_without_repeating_the_hello() {
    let data = vec![42; 70_000];
    for &(name, _) in REPLIES {
        let mut auth = client(name, "");
        auth.encode(ADDRESS).unwrap();
        let frames = auth.encode(&data).unwrap();
        assert_eq!(client(name, "").decode(&frames).unwrap(), data);
    }
}

#[test]
fn malformed_user_credentials_do_not_fall_back_to_single_user() {
    for param in [
        "bad",
        "bad:password",
        "4294967296:password",
        "42:",
        ":password",
    ] {
        let err = validate("auth_aes128_md5", param).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(!err.to_string().contains("password"));
    }
    for param in ["", "64", "42:test:password"] {
        validate("auth_aes128_sha1", param).unwrap();
    }
}

#[test]
fn sha1_tags_match_the_previous_backend_at_wire_and_block_boundaries() {
    use super::aes128::Hash;
    use hmac::{Hmac, Mac};
    use sha1::Sha1;

    let key = [0xa5; 129];
    let data = [0x5a; 8114];
    for key_len in [0, 16, 20, 24, 36, 48, 63, 64, 65, 129] {
        let key = &key[..key_len];
        for size in [0, 1, 2, 20, 55, 56, 63, 64, 65, 8114] {
            let data = &data[..size];
            let mut mac = Hmac::<Sha1>::new_from_slice(key).unwrap();
            mac.update(data);
            let expected = mac.finalize().into_bytes();
            assert_eq!(Hash::Sha1.tag::<2>(key, data), expected[..2]);
            assert_eq!(Hash::Sha1.tag::<4>(key, data), expected[..4]);
            assert_eq!(Hash::Sha1.tag::<6>(key, data), expected[..6]);
            assert_eq!(Hash::Sha1.tag::<10>(key, data), expected[..10]);
        }
    }
}

#[test]
fn legacy_hellos_carry_the_connection_id_before_the_address() {
    use hmac::{Hmac, Mac};
    use sha1::Sha1;

    let simple = client("auth_simple", "").encode(ADDRESS).unwrap();
    assert_eq!(crc32fast::hash(&simple), u32::MAX);
    let identity = 2 + simple[2] as usize;
    assert_eq!(&simple[identity + 4..identity + 12], b"abcd\x1f\0\0\0");
    assert_eq!(&simple[identity + 12..simple.len() - 4], ADDRESS);

    for name in ["auth_sha1", "auth_sha1_v2", "auth_sha1_v4"] {
        let hello = client(name, "").encode(ADDRESS).unwrap();
        let size = (hello.len() as u16).to_be_bytes();
        if name == "auth_sha1_v4" {
            assert_eq!(hello[..2], size);
            let crc = crc32fast::hash(&[&size[..], b"auth_sha1_v4synthetic key"].concat());
            assert_eq!(hello[2..6], crc.to_le_bytes());
        } else {
            let crc = if name == "auth_sha1" {
                0x0fb482a0_u32
            } else {
                0x9a60d46b_u32
            };
            assert_eq!(hello[..4], crc.to_le_bytes());
            assert_eq!(hello[4..6], size);
        }
        let (body, tag) = hello.split_at(hello.len() - 10);
        let mut mac = Hmac::<Sha1>::new_from_slice(b"synthetic ivsynthetic key").unwrap();
        mac.update(body);
        mac.verify_truncated_left(tag).unwrap();
        let pad = if hello[6] == 255 {
            u16::from_be_bytes([hello[7], hello[8]]) as usize
        } else {
            hello[6] as usize
        };
        let identity = &body[6 + pad..];
        if name == "auth_sha1_v2" {
            assert_eq!(&identity[..8], b"abcdefgh");
        } else {
            assert_eq!(&identity[4..8], b"abcd");
        }
        assert_eq!(&identity[8..12], &31u32.to_le_bytes());
        assert_eq!(&identity[12..], ADDRESS);
    }
}

#[test]
fn legacy_simple_is_selected_once_and_never_guessed_from_a_reply() {
    let standard = REPLIES[0].1;
    let legacy = b"\x00\x0b\x02Zabc\xcb\x0b\xbe\xe3";
    for (param, message, other) in [
        ("", standard, &legacy[..]),
        ("fastway-legacy", &legacy[..], standard),
    ] {
        let mut stream = client("verify_simple", param);
        assert_eq!(stream.decode(message).unwrap(), b"abc");
        assert_eq!(
            stream.decode(other).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}

#[test]
fn legacy_simple_splits_the_intro_and_rejects_incomplete_or_oversized_frames() {
    let mut sender = client("auth_simple", "fastway-legacy");
    let mut receiver = client("auth_simple", "fastway-legacy");
    let mut wire = sender.encode(ADDRESS).unwrap();
    wire.extend(sender.encode(&[3; 4097]).unwrap());
    let mut data = Vec::new();
    for chunk in wire.chunks(3) {
        data.extend(receiver.decode(chunk).unwrap());
    }
    assert_eq!(&data[..ADDRESS.len()], ADDRESS);
    assert_eq!(&data[ADDRESS.len()..], &[3; 4097]);
    assert!(!receiver.is_pending());

    let mut short = client("verify_simple", "fastway-legacy");
    let mut receiver = client("auth_simple", "fastway-legacy");
    assert!(receiver.decode(&short.encode(b"short").unwrap()).is_err());
    let mut receiver = client("verify_simple", "fastway-legacy");
    assert!(receiver.decode(&2023u16.to_be_bytes()).is_err());

    for (padding, size) in [(1u8, 2001), (17, 1), (0, 8)] {
        let mut bytes = (6u16 + u16::from(padding) + size).to_be_bytes().to_vec();
        bytes.resize(bytes.len() + usize::from(padding) + usize::from(size), 0);
        bytes[2] = padding;
        bytes.extend_from_slice(&crc32fast::hash(&bytes).to_le_bytes());
        assert!(
            client("verify_simple", "fastway-legacy")
                .decode(&bytes)
                .is_err()
        );
    }
}
