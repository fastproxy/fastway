use super::*;

fn fixed_client(protocol: &str) -> Chain {
    let param = if protocol == "auth_chain_f" {
        "42:unit-pass#7200"
    } else {
        "42:unit-pass"
    };
    Chain::start(
        protocol,
        b"0123456789abcdef",
        b"example iv bytes",
        param,
        5,
        Handshake {
            id: ConnectionId {
                client: *b"wxyz1234",
                counter: 7,
            },
            time: 1_700_000_000,
            nonce: *b"abcd",
        },
    )
    .unwrap()
}

fn reply((len, pos, ends): (usize, usize, [u8; 4]), ciphertext: &[u8]) -> Vec<u8> {
    let mut frame = vec![0; len];
    frame[..2].copy_from_slice(&ends[..2]);
    frame[pos..pos + ciphertext.len()].copy_from_slice(ciphertext);
    frame[len - 2..].copy_from_slice(&ends[2..]);
    frame
}

#[test]
fn reference_request_and_fragmented_server_frames() {
    let cases = [
        (
            "auth_chain_a",
            "YWJjZPGegCg8ZvlZoBvSkkwB22EItINTq9uf6Q9bxO2Ds3wUTKg=",
            (543, 406),
            (227, 45, [177, 187, 194, 13]),
            (384, 156, [93, 100, 221, 182]),
        ),
        (
            "auth_chain_b",
            "YWJjZPGegCg8ZvlZoBvSkkXIY5srVosZLIgY24C/YzkfcutXTKg=",
            (174, 97),
            (782, 425, [236, 58, 183, 134]),
            (1314, 1257, [178, 186, 200, 136]),
        ),
        (
            "auth_chain_c",
            "YWJjZPGegCg8ZvlZoBvSkgF3+N89WRU/8kNOImXFW7vB1P1gTKg=",
            (110, 66),
            (1221, 325, [245, 77, 29, 157]),
            (782, 535, [126, 125, 239, 179]),
        ),
        (
            "auth_chain_d",
            "YWJjZPGegCg8ZvlZoBvSkuVF4XX2H+5jEon3cquAvHxi2j1xTKg=",
            (110, 66),
            (506, 29, [49, 174, 47, 218]),
            (619, 53, [252, 49, 181, 242]),
        ),
        (
            "auth_chain_e",
            "YWJjZPGegCg8ZvlZoBvSkvk5jc4YaqqsRdboE0IlnCFDhBCdTKg=",
            (82, 69),
            (46, 18, [192, 156, 162, 74]),
            (46, 8, [132, 184, 58, 62]),
        ),
        (
            "auth_chain_f",
            "YWJjZPGegCg8ZvlZoBvSknOv1u9YnByJPOsTOe4YXongwrkiTKg=",
            (139, 100),
            (103, 42, [47, 169, 236, 239]),
            (103, 79, [216, 24, 64, 59]),
        ),
    ];
    for (name, prefix, (length, offset), first, second) in cases {
        let mut client = fixed_client(name);
        let request = client.encode(b"\x01\x7f\0\0\x01\x01\xbb").unwrap();
        assert_eq!(request.len(), length, "{name}");
        assert_eq!(STANDARD.encode(&request[..38]), prefix, "{name}");
        assert_eq!(
            &request[offset..offset + 7],
            b"\xae\x5d\x1d\x8b\x6c\xb3\xed",
            "{name}"
        );

        let a = reply(first, b"\x1b\x27\x75\xee\x01\xde\x39");
        let b = reply(second, b"\x3e\x0c\x5b\xc4\x1f\x0b");
        for byte in &a[..a.len() - 1] {
            assert!(client.decode(&[*byte]).unwrap().is_empty());
            assert!(client.is_pending());
        }
        let rest = [&a[a.len() - 1..], &b].concat();
        assert_eq!(client.decode(&rest).unwrap(), b"hello world", "{name}");
        assert!(!client.is_pending());
    }
}

#[test]
fn rejects_changed_tag_and_oversized_frame() {
    let mut frame = reply(
        (227, 45, [177, 187, 194, 13]),
        b"\x1b\x27\x75\xee\x01\xde\x39",
    );
    frame[226] ^= 1;
    for malformed in [frame.as_slice(), &[0xB6, 0xAB]] {
        let mut client = fixed_client("auth_chain_a");
        assert_eq!(
            client.decode(malformed).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}

#[test]
fn validates_user_and_time_interval_before_dial() {
    for param in ["", "64", "64#7200", "#60", "0:p:a#ss", "4294967295:x#9"] {
        validate("auth_chain_f", param).unwrap();
    }
    for param in ["1:", ":p", "4294967296:p", "x:p", "#0", "64#bad", "1:p#0"] {
        assert_eq!(
            validate("auth_chain_f", param).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
}
