import Foundation

public enum FastwayError: LocalizedError {
    case invalidProfile(String)
    case companyVPN(CompanyVPNError)
    case missingProfile
    case missingEngine
    case subscriptionRefresh
    case engineStart(String)
    case tunnelStart(String)
    case controller(Int)
    case noNetworkService
    case networkPermission
    case networkConfiguration(Int32)
    case anotherInstance
    case proxyUnreachable
    case proxyOverridden
    case savedSelectionUnavailable
    case savedSelectionLimit

    public var errorDescription: String? {
        switch self {
        case let .invalidProfile(detail): "无法导入配置。\(detail)"
        case let .companyVPN(detail): detail.rawValue
        case .missingProfile: "请先导入代理配置。"
        case .savedSelectionUnavailable: "无法确认已记住的节点，连接已停止。请检查订阅，或在节点页清除固定记录后重试。"
        case .savedSelectionLimit: "最多记住 64 个策略组，固定记录总长不能超过 64 KiB。"
        case .missingEngine: "找不到 Rust 内核。请使用打包后的 Fastway.app。"
        case .subscriptionRefresh: "订阅刷新失败，原缓存未更改。请检查订阅地址、节点协议和网络。"
        case let .engineStart(detail): "Rust 内核未能启动。\(detail)"
        case let .tunnelStart(detail): "TUN 连接失败。\(detail)"
        case let .controller(status): "内核请求失败（HTTP \(status)）。"
        case .noNetworkService: "当前网络位置没有启用的 Wi-Fi 或以太网服务。"
        case .networkPermission: "macOS 未授权更新系统代理。"
        case let .networkConfiguration(code): "无法更新 macOS 系统代理（\(code)）。"
        case .anotherInstance: "另一个 Fastway 实例正在使用此配置。"
        case .proxyUnreachable: "代理未通过外网连接检查，未启用系统代理。请检查节点、订阅或网络后重试。"
        case .proxyOverridden: "系统代理未切换到 Fastway，可能被其他代理软件修改。请关闭其他软件的系统代理后重试。"
        }
    }
}

public enum CompanyVPNError: String, Sendable {
    case targets = "请填写 1 到 64 个小写域名后缀或 IPv4 网段，网段须使用网络地址和 /1 到 /32 前缀。"
    case targetsTooLong = "公司目标总长度不能超过 4096 字节。"
    case invalidCharacters = "设置不能包含换行，用户名和认证组开头不能有空格或制表符。"
    case gateway = "请使用 HTTPS 网关地址，可含端口和路径，不能含账号、密码、查询或片段。"
    case certificates = "请选择 PEM 格式的 CA 证书和 P12 或 PFX 客户端证书。"
    case passwords = "每个密码最多 512 字节且不能含换行，证书密码开头不能有空格或制表符。"
    case loginTooLong = "公司 VPN 登录信息过长。"
    case invalidConfiguration = "公司 VPN 配置无效，请重新保存或移除。"
    case unreadable = "无法读取公司 VPN 配置，请重新保存或移除。"
    case removal = "无法移除公司 VPN 配置。"
    case busy = "公司 VPN 正在使用中。"
    case command = "无法发送公司 VPN 指令，请断开后重新连接 Fastway。"
    case unavailable = "请先确认 Fastway 的 TUN 代理或系统代理已正常连接。"
}
