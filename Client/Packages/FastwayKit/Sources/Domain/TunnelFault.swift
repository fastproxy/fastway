import Foundation

public enum TunnelFault: Equatable, Sendable {
    case coreExited, controllerFailed, recoveryHelperExited, helperExited, helperSignalled, serviceUnavailable
    case routeInstall, routeRead, routeMissing, routeConflict, registrationClosed
    case deviceRead, deviceWrite, packetLoop, leaseEnded, workerSignalled, workerExited
    case interfaceChanged, serviceChanged, gatewayChanged, dnsMissing, networkUnavailable
    case withdrawalTimeout, startupTimeout, probeFailed
    case interfaceUnknown, gatewayUnreadable, dnsUnreadable, authorizationTimeout, switchUnavailable
    case connectivity(String), installation(String), other(String)

    public var message: String {
        switch self {
        case .coreExited: tr("The engine quit")
        case .controllerFailed: tr("The engine’s control interface didn’t respond")
        case .recoveryHelperExited: tr("The recovery helper quit")
        case .helperExited: tr("The TUN helper quit")
        case .helperSignalled: tr("The TUN helper was stopped")
        case .serviceUnavailable: tr("The TUN service is unavailable. Reconnect manually.")
        case .routeInstall: tr("Couldn’t add TUN routes")
        case .routeRead: tr("Couldn’t read TUN routes")
        case .routeMissing: tr("TUN routes were removed")
        case .routeConflict: tr("TUN routes conflict with other routes")
        case .registrationClosed: tr("TUN lost its connection to the engine")
        case .deviceRead: tr("Couldn’t read from the virtual interface")
        case .deviceWrite: tr("Couldn’t write to the virtual interface")
        case .packetLoop: tr("TUN stopped forwarding packets")
        case .leaseEnded: tr("The TUN session ended")
        case .workerSignalled: tr("The TUN forwarder was stopped")
        case .workerExited: tr("The TUN forwarder quit")
        case .interfaceChanged: tr("The network interface changed")
        case .serviceChanged: tr("The network service changed")
        case .gatewayChanged: tr("The default gateway changed")
        case .dnsMissing: tr("TUN DNS settings were removed")
        case .networkUnavailable, .interfaceUnknown: tr("Couldn’t find an active network interface")
        case .withdrawalTimeout: tr("Timed out waiting for TUN routes and DNS to be removed")
        case .startupTimeout: tr("Timed out creating the virtual interface")
        case .probeFailed, .connectivity: tr("TUN couldn’t reach the internet")
        case .gatewayUnreadable: tr("Couldn’t read the default gateway")
        case .dnsUnreadable: tr("Couldn’t read the network’s DNS servers")
        case .authorizationTimeout: tr("Timed out waiting for administrator approval")
        case .switchUnavailable: tr("This connection can’t switch to TUN")
        case .installation: tr("Couldn’t install the TUN service")
        case .other: tr("TUN stopped")
        }
    }

    public var technicalDetail: String? {
        switch self {
        case .connectivity(let detail), .installation(let detail), .other(let detail): detail.isEmpty ? nil : detail
        default: nil
        }
    }

    public var description: String { [message, technicalDetail].compactMap { $0 }.joined(separator: "\n") }
}
