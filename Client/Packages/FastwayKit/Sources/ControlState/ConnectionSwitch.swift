@MainActor
public final class ConnectionSwitch {
    private let action: (Bool) async throws -> Void

    public init(_ action: @escaping (Bool) async throws -> Void) { self.action = action }

    public func set(_ isOn: Bool) async throws { try await action(isOn) }
}
