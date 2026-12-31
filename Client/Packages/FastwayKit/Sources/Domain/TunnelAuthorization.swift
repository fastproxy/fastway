import Foundation

public enum TunnelAuthorization: Equatable, Sendable {
    case explaining, waiting, failed(ClientError)

    public static var systemPrompt: String {
        tr("Fastway needs to install a system service to use TUN.")
    }
}
