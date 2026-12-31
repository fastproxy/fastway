import Domain
import Foundation

extension FixtureEngine {
    static let longNodes: [ProxyNode] = nodes.enumerated().map { index, node in
        ProxyNode(
            name: index.isMultiple(of: 2) ? "\(node.name) Premium IEPL Dedicated Line | Streaming x2.5" : node.name,
            kind: node.kind, network: node.network, latency: index == 0 ? .measured(1284) : node.latency, engineID: node.engineID
        )
    }

    static let nodes: [ProxyNode] = [
        node(1, "🇯🇵 东京 03", "hysteria2", nil, 42), node(2, "🇯🇵 东京 01", "hysteria2", nil, 47),
        node(3, "🇭🇰 香港 02", "trojan", "ws", 51), node(4, "🇭🇰 香港 05", "ss", nil, 58),
        node(5, "🇸🇬 新加坡 01", "trojan", "grpc", 76), node(6, "🇹🇼 台北 02", "vmess", "ws", 83),
        node(7, "🇰🇷 首尔 01", "anytls", nil, 94), node(8, "🇭🇰 香港 08", "trojan", "ws", 102),
        node(9, "🇸🇬 新加坡 04", "ss", nil, 121), node(10, "🇯🇵 大阪 02", "vmess", "ws", 127),
        node(11, "🇺🇸 洛杉矶 02", "hysteria2", nil, 148), node(12, "🇺🇸 西雅图 01", "trojan", "tcp", 163),
        node(13, "🇺🇸 圣何塞 04", "trojan", "grpc", 171), node(14, "🇨🇦 多伦多 01", "ss", nil, 196),
        node(15, "🇺🇸 纽约 03", "vmess", "ws", 214), node(16, "🇩🇪 法兰克福 01", "trojan", "grpc", 238),
        node(17, "🇳🇱 阿姆斯特丹 02", "anytls", nil, 246), node(18, "🇬🇧 伦敦 02", "anytls", nil, 271),
        node(19, "🇨🇭 苏黎世 01", "trojan", "tcp", 283), node(20, "🇧🇷 圣保罗 01", "vmess", "ws", 334),
        ProxyNode(name: "🇫🇷 巴黎 01", kind: "ss", latency: .timedOut, engineID: 21),
        ProxyNode(name: "🇪🇸 马德里 01", kind: "trojan", network: "tcp", latency: .timedOut, engineID: 22),
        ProxyNode(name: "🇦🇺 悉尼 01", kind: "trojan", network: "ws", latency: .untested, engineID: 23),
        ProxyNode(name: "🇮🇳 孟买 02", kind: "vmess", network: "ws", latency: .untested, engineID: 24)
    ]

    static let rules = [
        "DOMAIN-SUFFIX,local,DIRECT", "IP-CIDR,192.168.0.0/16,DIRECT,no-resolve", "IP-CIDR,10.0.0.0/8,DIRECT,no-resolve",
        "DOMAIN-SUFFIX,ads.example.com,REJECT", "DOMAIN-KEYWORD,telemetry,REJECT", "DOMAIN-SUFFIX,openai.com,OpenAI",
        "DOMAIN-SUFFIX,chatgpt.com,OpenAI", "DOMAIN-SUFFIX,oaistatic.com,OpenAI", "DOMAIN-SUFFIX,github.com,AUTO",
        "DOMAIN-SUFFIX,githubusercontent.com,AUTO", "DOMAIN-SUFFIX,wikipedia.org,AUTO", "DOMAIN-SUFFIX,apple.com,DIRECT",
        "DOMAIN-SUFFIX,icloud.com,DIRECT", "DOMAIN-SUFFIX,example.cn,DIRECT", "IP-CIDR,203.0.113.0/24,AUTO,no-resolve",
        "DOMAIN,cdn.example.net,AUTO", "MATCH,AUTO"
    ]

    static let protocols: [PrivateProtocol] = [
        tested("h2", "HTTP/2 CONNECT", 312.40, 46.80, 88, 6, reused: 4),
        tested("hysteria2", "Hysteria 2", 428.15, 58.32, 74, 4, reused: 4),
        tested("http1", "HTTP/1.1 CONNECT", 268.90, 41.07, 131, 9, reused: 0),
        tested("tuic", "TUIC v5", 401.72, 55.18, 79, 5, reused: 4),
        tested("h3", "H3 · MASQUE TCP", 389.06, 52.44, 81, 7, reused: 4),
        tested("anytls", "AnyTLS v2", 296.33, 44.91, 126, 8, reused: 0),
        PrivateProtocol(
            id: "vless", name: "VLESS", isMultiplexed: false, attempts: 3, successes: 0, reused: 0, lastFailure: .tls,
            history: [PrivateMeasurement(
                date: Date(timeIntervalSince1970: 1_798_000_000), attempts: 5, successes: 0, reused: 0,
                firstByteMilliseconds: nil, jitterMilliseconds: nil, downloadMbps: nil, uploadMbps: nil, failure: .tls
            )]
        ),
        untested("trojan", "Trojan"), untested("ss", "Shadowsocks"), untested("naive", "NaiveProxy (H2)")
    ]

    private static func node(_ id: UInt64, _ name: String, _ kind: String, _ network: String?, _ delay: Int) -> ProxyNode {
        ProxyNode(name: name, kind: kind, network: network, latency: .measured(delay), engineID: id)
    }

    private static func untested(_ id: String, _ name: String) -> PrivateProtocol {
        PrivateProtocol(id: id, name: name, isMultiplexed: false, attempts: 0, successes: 0, reused: 0, lastFailure: nil, history: [])
    }

    private static func tested(
        _ id: String, _ name: String, _ down: Double, _ up: Double, _ first: Double, _ jitter: Double, reused: Int
    ) -> PrivateProtocol {
        let history = (0..<3).map { index in
            PrivateMeasurement(
                date: Date(timeIntervalSince1970: 1_798_000_000 + Double(index) * 600), attempts: 5, successes: 5, reused: reused,
                firstByteMilliseconds: first + Double(2 - index) * 6, jitterMilliseconds: jitter,
                downloadMbps: down - Double(2 - index) * 21, uploadMbps: up, failure: nil
            )
        }
        return PrivateProtocol(
            id: id, name: name, isMultiplexed: reused > 0, attempts: 40, successes: 39, reused: reused, lastFailure: nil, history: history
        )
    }
}
