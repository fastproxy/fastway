import Darwin
import notify

public enum ControlState {
    public static let kind = "com.aiomni.fastway.client.connection"

    static var channel: String { "user.uid.\(getuid()).com.aiomni.fastway.client.connected" }

    public static var isConnected: Bool {
        var token: Int32 = 0
        guard notify_register_check(channel, &token) == NOTIFY_STATUS_OK else { return false }
        defer { notify_cancel(token) }
        var state: UInt64 = 0
        return notify_get_state(token, &state) == NOTIFY_STATUS_OK && state == 1
    }
}

@MainActor
public final class ControlStatePublisher {
    private var token: Int32?
    public private(set) var isConnected = false

    public init() {
        var registration: Int32 = 0
        if notify_register_check(ControlState.channel, &registration) == NOTIFY_STATUS_OK { token = registration }
    }

    isolated deinit {
        if let token { notify_cancel(token) }
    }

    public func publish(_ isConnected: Bool) {
        self.isConnected = isConnected
        guard let token else { return }
        notify_set_state(token, isConnected ? 1 : 0)
    }
}
