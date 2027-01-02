public import Domain
import FastwayCore

extension EngineAdapter {
    public var companyVPNStatus: CompanyVPNState {
        switch session.companyVPN?.status {
        case nil, .disconnected: .disconnected
        case .connecting: .connecting
        case .connected: .connected
        case .connectedNoDNS: .connectedNoDNS
        case .stopping: .stopping
        case .failed: .failed
        case .missing: .missing
        case .invalid: .invalid
        case .timeout: .timeout
        case .networkChanged: .networkChanged
        }
    }

    public var canConnectCompanyVPN: Bool { session.canConnectCompanyVPN }

    public func companyVPNSettings() throws -> CompanyVPNSettings? {
        do {
            let configuration = try isRunning ? session.companyVPN?.configuration : session.store.companyVPN()
            return configuration.map {
                CompanyVPNSettings(gateway: $0.gateway, username: $0.username, group: $0.group,
                                   ca: $0.ca, certificate: $0.certificate, routes: $0.routes)
            }
        } catch {
            throw CompanyVPNIssue.unreadable
        }
    }

    public func saveCompanyVPN(_ settings: CompanyVPNSettings?) throws {
        guard !isRunning, !requiresCleanup else { throw CompanyVPNIssue.busy }
        do {
            try session.store.saveCompanyVPN(settings.map {
                CompanyVPNConfiguration(gateway: $0.gateway, username: $0.username, group: $0.group,
                                        ca: $0.ca, certificate: $0.certificate, routes: $0.routes)
            })
        } catch { throw CompanyVPNIssue(error) }
    }

    public func connectCompanyVPN(keyPassword: String, password: String) throws {
        do { try session.connectCompanyVPN(keyPassword: keyPassword, password: password) }
        catch { throw CompanyVPNIssue(error) }
    }

    public func disconnectCompanyVPN() throws {
        do { try session.disconnectCompanyVPN() }
        catch { throw CompanyVPNIssue(error) }
    }
}

private extension CompanyVPNIssue {
    init(_ error: any Error) {
        guard let error = error as? FastwayError else { self = .writing; return }
        if case .anotherInstance = error { self = .busy; return }
        guard case .companyVPN(let issue) = error else { self = .writing; return }
        self = switch issue {
        case .targets: .targets
        case .targetsTooLong: .targetsTooLong
        case .invalidCharacters: .invalidCharacters
        case .gateway: .gateway
        case .certificates: .certificates
        case .passwords: .passwords
        case .loginTooLong: .loginTooLong
        case .invalidConfiguration, .unreadable: .unreadable
        case .removal: .writing
        case .busy: .busy
        case .command: .command
        case .unavailable: .unavailable
        }
    }
}
