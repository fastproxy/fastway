pub const H2_STREAM_WINDOW: u32 = 1280 * 1024;
pub const H2_CONNECTION_WINDOW: u32 = 4 * 1024 * 1024;

const _: () = {
    assert!(H2_STREAM_WINDOW > 1024 * 1024);
    assert!(3 * H2_STREAM_WINDOW + 256 * 1024 <= H2_CONNECTION_WINDOW);
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listener {
    Primary,
    Tcp,
    Quic,
    WireGuard,
}

macro_rules! transports {
    ($($name:ident => $id:literal, $label:literal, $listener:ident, $alpn:literal, $mux:literal;)+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum Transport { $($name,)+ }

        impl Transport {
            pub const ALL: &'static [Self] = &[$(Self::$name,)+];

            pub fn parse(text: &str) -> Option<Self> {
                match text { $($id => Some(Self::$name),)+ _ => None }
            }

            pub fn id(self) -> &'static str {
                match self { $(Self::$name => $id,)+ }
            }

            pub fn label(self) -> &'static str {
                match self { $(Self::$name => $label,)+ }
            }

            pub fn listener(self) -> Listener {
                match self { $(Self::$name => Listener::$listener,)+ }
            }

            pub fn alpn(self) -> &'static [u8] {
                match self { $(Self::$name => $alpn,)+ }
            }

            pub fn multiplexed(self) -> bool {
                match self { $(Self::$name => $mux,)+ }
            }
        }
    }
}

transports! {
    H2 => "h2", "HTTP/2 CONNECT", Primary, b"h2", true;
    WireGuard => "wireguard", "WireGuard", WireGuard, b"", true;
    Hy2 => "hysteria2", "Hysteria 2", Primary, b"h3", true;
    H1 => "http1", "HTTP/1.1 CONNECT", Primary, b"http/1.1", false;
    Tuic => "tuic", "TUIC v5", Quic, b"fastway-tuic/5", true;
    H3 => "h3", "H3 · MASQUE TCP", Quic, b"h3", true;
    AnyTls => "anytls", "AnyTLS v2", Tcp, b"fastway-anytls/2", false;
    Vless => "vless", "VLESS", Tcp, b"fastway-vless/1", false;
    Trojan => "trojan", "Trojan", Tcp, b"fastway-trojan/1", false;
    Shadowsocks => "ss", "Shadowsocks", Tcp, b"fastway-ss/1", false;
    Naive => "naive", "NaiveProxy (H2)", Tcp, b"fastway-naive/1", false;
    TrustTunnel => "trusttunnel", "TrustTunnel (H2)", Tcp, b"fastway-trusttunnel/1", false;
    Socks5 => "socks5", "SOCKS5", Tcp, b"fastway-socks/5", false;
    Socks4a => "socks4a", "SOCKS4a", Tcp, b"fastway-socks/4a", false;
    Socks4 => "socks4", "SOCKS4 (IPv4)", Tcp, b"fastway-socks/4", false;
    VMess => "vmess", "VMess", Tcp, b"fastway-vmess/1", false;
    Ssr => "ssr", "ShadowsocksR", Tcp, b"fastway-ssr/1", false;
    Snell => "snell", "Snell v4", Tcp, b"fastway-snell/1", false;
    Mieru => "mieru", "Mieru v3", Tcp, b"fastway-mieru/3", false;
    Ssh => "ssh", "SSH", Tcp, b"fastway-ssh/1", false;
    Hysteria => "hysteria", "Hysteria", Quic, b"fastway-hysteria/1", true;
    Tuic4 => "tuic4", "TUIC v4", Quic, b"fastway-tuic/4", true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_listener_unambiguously_identifies_the_transport() {
        for &kind in Transport::ALL {
            assert_eq!(Transport::parse(kind.id()), Some(kind));
            if kind == Transport::WireGuard {
                assert_eq!(kind.listener(), Listener::WireGuard);
                assert!(kind.alpn().is_empty());
                continue;
            }
            assert_ne!(kind.listener(), Listener::WireGuard);
            assert!(!kind.alpn().is_empty() && kind.alpn().len() <= 255);
            let matches = Transport::ALL
                .iter()
                .filter(|p| p.listener() == kind.listener() && p.alpn() == kind.alpn());
            assert_eq!(matches.count(), 1);
        }
        assert_eq!(Transport::parse("unknown"), None);
    }
}
