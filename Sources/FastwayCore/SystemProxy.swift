import Foundation
import Security
import SystemConfiguration

final class SystemProxy {
    private static let host = "127.0.0.1"
    private static let groups = [
        ["HTTPEnable", "HTTPProxy", "HTTPPort"],
        ["HTTPSEnable", "HTTPSProxy", "HTTPSPort"],
        ["SOCKSEnable", "SOCKSProxy", "SOCKSPort"],
        ["ProxyAutoConfigEnable"], ["ProxyAutoDiscoveryEnable"]
    ]

    private let journal: URL
    private var authorization: AuthorizationRef?
    private var preferences: SCPreferences?
    var needsRestore: Bool { FileManager.default.fileExists(atPath: journal.path) }

    init(directory: URL, authorization: AuthorizationRef? = nil) {
        journal = directory.appendingPathComponent("proxy-recovery.plist")
        self.authorization = authorization
    }

    deinit {
        preferences = nil
        if let authorization { AuthorizationFree(authorization, []) }
    }

    func recoveryAuthorization() throws -> Data {
        var form = AuthorizationExternalForm()
        guard AuthorizationMakeExternalForm(try authorizationReference(), &form) == errAuthorizationSuccess else {
            throw FastwayError.networkPermission
        }
        return withUnsafeBytes(of: form) { Data($0) }
    }

    private func authorizationReference() throws -> AuthorizationRef {
        if let authorization { return authorization }
        guard AuthorizationCreate(nil, nil, [], &authorization) == errAuthorizationSuccess, let authorization else {
            throw FastwayError.networkPermission
        }
        return authorization
    }

    func isApplied(port: UInt16) -> Bool {
        guard let values = SCDynamicStoreCopyProxies(nil) as? [String: Any] else { return false }
        let expected = Self.settings(port: port)
        return Self.groups.prefix(3).allSatisfy { keys in
            keys.allSatisfy { Self.equal(values[$0], expected[$0]) }
        }
    }

    func enable(port: UInt16, owner: String) throws {
        let patch = Self.settings(port: port)
        try edit { preferences in
            let services = currentServices(preferences)
            guard !services.isEmpty else { throw FastwayError.noNetworkService }
            var baseline: [String: [String: Any]] = [:]
            for (key, networkProxy) in services {
                let values = configuration(networkProxy)
                baseline[key] = values.filter { patch[$0.key] != nil }
            }
            let data = try PropertyListSerialization.data(
                fromPropertyList: ["port": Int(port), "owner": owner, "services": baseline],
                format: .binary, options: 0
            )
            try writePrivate(data, to: journal)
            for networkProxy in services.values {
                let updated = configuration(networkProxy).merging(patch) { _, owned in owned }
                guard SCNetworkProtocolSetConfiguration(networkProxy, updated as CFDictionary) else {
                    throw FastwayError.networkConfiguration(SCError())
                }
            }
            return true
        }
    }

    func restore(owner: String? = nil) throws {
        guard needsRestore else { return }
        let data = try Data(contentsOf: journal)
        guard let contents = try PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any],
              let port = contents["port"] as? Int, let proxyPort = UInt16(exactly: port),
              let baseline = contents["services"] as? [String: [String: Any]]
        else { throw FastwayError.networkConfiguration(-1) }
        if let owner, contents["owner"] as? String != owner { return }
        let expected = Self.settings(port: proxyPort)
        let owned = Self.groups.prefix(3).filter { keys in
            !baseline.values.contains { prior in
                keys.allSatisfy { Self.equal(prior[$0], expected[$0]) }
            }
        }
        func hasReleasedProxy() -> Bool {
            guard let active = SCDynamicStoreCopyProxies(nil) as? [String: Any] else { return false }
            return !owned.contains { keys in keys.allSatisfy { Self.equal(active[$0], expected[$0]) } }
        }

        // A prior commit may have succeeded without reaching configd. The
        // marker also survives the GUI exiting between commit and apply.
        let reapply = contents["restoring"] as? Bool == true || !hasReleasedProxy()
        try edit(reapply: reapply) { preferences in
            guard let services = SCNetworkServiceCopyAll(preferences) as? [SCNetworkService] else {
                throw FastwayError.networkConfiguration(SCError())
            }
            var changed = false
            for service in services {
                guard let id = SCNetworkServiceGetServiceID(service) as String? else {
                    throw FastwayError.networkConfiguration(SCError())
                }
                guard let prior = baseline[id] else { continue }
                guard let networkProxy = SCNetworkServiceCopyProtocol(service, kSCNetworkProtocolTypeProxies) else {
                    throw FastwayError.networkConfiguration(SCError())
                }
                var values = configuration(networkProxy)
                let ownsProxy = Self.groups.prefix(3).contains { keys in
                    keys.allSatisfy { key in Self.equal(values[key], expected[key]) }
                }
                guard ownsProxy else { continue }
                for keys in Self.groups where keys.allSatisfy({ key in Self.equal(values[key], expected[key]) }) {
                    for key in keys { values[key] = prior[key] }
                }
                guard SCNetworkProtocolSetConfiguration(networkProxy, values as CFDictionary) else {
                    throw FastwayError.networkConfiguration(SCError())
                }
                changed = true
            }
            if changed && contents["restoring"] as? Bool != true {
                var pending = contents
                pending["restoring"] = true
                let bytes = try PropertyListSerialization.data(fromPropertyList: pending, format: .binary, options: 0)
                try writePrivate(bytes, to: journal)
            }
            return changed
        }
        // configd publishes its dynamic store asynchronously. Leave the journal
        // intact if the store cannot be read or still points at our listener.
        let deadline = ContinuousClock.now + .milliseconds(750)
        repeat {
            if hasReleasedProxy() {
                try FileManager.default.removeItem(at: journal)
                return
            }
            Thread.sleep(forTimeInterval: 0.025)
        } while ContinuousClock.now < deadline
        throw FastwayError.networkConfiguration(SCError())
    }

    private func currentServices(_ preferences: SCPreferences) -> [String: SCNetworkProtocol] {
        guard let location = SCNetworkSetCopyCurrent(preferences),
              let services = SCNetworkSetCopyServices(location) as? [SCNetworkService]
        else { return [:] }
        var result: [String: SCNetworkProtocol] = [:]
        for service in services {
            guard SCNetworkServiceGetEnabled(service),
                  let interface = SCNetworkServiceGetInterface(service),
                  let type = SCNetworkInterfaceGetInterfaceType(interface),
                  CFEqual(type, kSCNetworkInterfaceTypeEthernet) || CFEqual(type, kSCNetworkInterfaceTypeIEEE80211),
                  let id = SCNetworkServiceGetServiceID(service) as String?,
                  let networkProxy = SCNetworkServiceCopyProtocol(service, kSCNetworkProtocolTypeProxies)
            else { continue }
            result[id] = networkProxy
        }
        return result
    }

    private func configuration(_ networkProxy: SCNetworkProtocol) -> [String: Any] {
        SCNetworkProtocolGetConfiguration(networkProxy) as? [String: Any] ?? [:]
    }

    private func edit(reapply: Bool = false, _ operation: (SCPreferences) throws -> Bool) throws {
        let authorization = try authorizationReference()
        // Acquire the right on our long-lived authorization, rather than leaving
        // it to a fresh SCHelper session for every connect/disconnect operation.
        let status = "system.services.systemconfiguration.network".withCString { name in
            var item = AuthorizationItem(name: name, valueLength: 0, value: nil, flags: 0)
            return withUnsafeMutablePointer(to: &item) { item in
                var rights = AuthorizationRights(count: 1, items: item)
                return AuthorizationCopyRights(authorization, &rights, nil,
                                               [.extendRights, .interactionAllowed], nil)
            }
        }
        guard status == errAuthorizationSuccess else { throw FastwayError.networkPermission }
        if preferences == nil {
            preferences = SCPreferencesCreateWithAuthorization(nil, "Fastway" as CFString, nil, authorization)
        }
        guard let preferences else { throw FastwayError.networkPermission }
        guard SCPreferencesLock(preferences, false) else { throw FastwayError.networkConfiguration(SCError()) }
        defer { SCPreferencesUnlock(preferences) }
        SCPreferencesSynchronize(preferences)
        let changed = try operation(preferences)
        if changed && !SCPreferencesCommitChanges(preferences) {
            throw FastwayError.networkConfiguration(SCError())
        }
        if (changed || reapply) && !SCPreferencesApplyChanges(preferences) {
            throw FastwayError.networkConfiguration(SCError())
        }
    }

    private static func equal(_ lhs: Any?, _ rhs: Any?) -> Bool {
        guard let lhs = lhs as? NSObject, let rhs = rhs as? NSObject else { return lhs == nil && rhs == nil }
        return lhs.isEqual(rhs)
    }

    private static func settings(port: UInt16) -> [String: Any] {
        [
            "HTTPEnable": 1, "HTTPProxy": host, "HTTPPort": Int(port),
            "HTTPSEnable": 1, "HTTPSProxy": host, "HTTPSPort": Int(port),
            "SOCKSEnable": 1, "SOCKSProxy": host, "SOCKSPort": Int(port),
            "ProxyAutoConfigEnable": 0, "ProxyAutoDiscoveryEnable": 0
        ]
    }
}
