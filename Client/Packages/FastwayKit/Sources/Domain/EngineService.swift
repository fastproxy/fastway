import Foundation

public enum TunnelRecoveryFailure: Error, Sendable {
    case retryable(TunnelFault?), unavailable(TunnelFault?)
}

public enum TunnelEvent: Equatable, Sendable {
    case stopped(TunnelFault), disabled, cancelled, exhausted, disconnected, quit, switchedToProxy
}

@MainActor
public protocol EngineService: AnyObject {
    var profileName: String? { get }
    var defaultRefreshMinutes: Int { get }
    var dataDirectory: URL { get }
    var requiresCleanup: Bool { get }
    var isRunning: Bool { get }
    var health: EngineHealth { get }
    var activeTransport: Transport { get }
    var supportsTransportChanges: Bool { get }
    var hasRememberedSelections: Bool { get }
    var rememberedGroups: Set<String> { get }
    var preferredTransport: Transport { get set }
    var tunnelNeedsAuthorization: Bool { get }

    func recover() throws
    func authorizeTunnel() async throws
    func connect() async throws -> EngineSnapshot
    func disconnect() throws
    func setTransport(_ transport: Transport) async throws
    func snapshot() async throws -> EngineSnapshot

    var automaticallyRecoverTunnel: Bool { get set }
    var tunnelFault: TunnelFault? { get }
    var tunnelLog: [TunnelLogEntry] { get }
    func confirmTunnelLoss() async -> TunnelFault?
    func recoverTunnel(after delay: Duration, attempt: Int) async throws
    func recordTunnelEvent(_ event: TunnelEvent)

    func setMode(_ mode: RoutingMode) async throws
    func select(node: String?, in group: String) async throws
    func remember(node: String, in group: String, enabled: Bool) async throws
    func clearRememberedSelections() throws
    func measure(node: String, in group: String) async throws
    func measureDownload(node: ProxyNode, in group: String) async throws -> Double
    func measure(group: String, progress: @escaping @MainActor @Sendable (Int, Int) -> Void) async throws

    func importProfile(
        _ url: URL, script: URL?, confirm: @MainActor (ProfileImportPreview) -> Bool
    ) async throws
    func subscriptions() async throws -> [Subscription]
    func savedCatalog() async throws -> Catalog
    func refreshSavedCatalog(provider: String) async throws -> Catalog
    func refresh(provider: String) async throws
    func changeSubscription(_ change: SubscriptionChange) async throws

    var companyVPNStatus: CompanyVPNState { get }
    var canConnectCompanyVPN: Bool { get }
    func companyVPNSettings() throws -> CompanyVPNSettings?
    func saveCompanyVPN(_ settings: CompanyVPNSettings?) throws
    func connectCompanyVPN(keyPassword: String, password: String) throws
    func disconnectCompanyVPN() throws

    func privateServer(_ request: PrivateServerRequest) async throws -> PrivateServerStatus
    func networkIdentity() -> [String]?
}
