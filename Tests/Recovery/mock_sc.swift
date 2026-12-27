// Minimal stateful substitutes used with a temporary copy of SystemProxy.swift.
// The only imported module is Foundation. No network or authorization calls.
import Foundation
final class AuthorizationRef {}
struct AuthorizationExternalForm { var byte: UInt8 = 0 }
let errAuthorizationSuccess: Int32 = 0
struct AuthorizationItem {
    let name: UnsafePointer<CChar>
    let valueLength: Int
    let value: UnsafeRawPointer?
    let flags: Int
}
struct AuthorizationRights { let count: Int; let items: UnsafeMutablePointer<AuthorizationItem> }
enum Flag { case extendRights, interactionAllowed }
func AuthorizationFree(_ ref: AuthorizationRef, _ flags: [Flag]) {}
func AuthorizationCreate(_ a: Any?, _ b: Any?, _ flags: [Flag], _ ref: inout AuthorizationRef?) -> Int32 { ref = AuthorizationRef(); return 0 }
func AuthorizationMakeExternalForm(_ ref: AuthorizationRef, _ form: inout AuthorizationExternalForm) -> Int32 { 0 }
func AuthorizationCopyRights(_ ref: AuthorizationRef, _ rights: inout AuthorizationRights, _ a: Any?, _ flags: [Flag], _ b: Any?) -> Int32 { 0 }

final class SCPreferences {}
final class SCNetworkService: NSObject {}
final class SCNetworkProtocol {}
let kSCNetworkProtocolTypeProxies = "Proxies" as CFString
let kSCNetworkInterfaceTypeEthernet = "Ethernet" as CFString
let kSCNetworkInterfaceTypeIEEE80211 = "WiFi" as CFString
final class Model {
    let original: [String: Any] = ["HTTPEnable": 0, "ProxyAutoConfigEnable": 1]
    lazy var persistent = original
    lazy var active = original
    lazy var pending = original
    var canList = true
    var canApply = true
    var canCommit = true
    var canRead = true
    var published = true
    var attempts = 0
}
var model = Model()

func SCError() -> Int32 { -1 }
func SCPreferencesCreateWithAuthorization(_ allocator: Any?,_ name: CFString,_ id: Any?,_ auth: AuthorizationRef) -> SCPreferences? { SCPreferences() }
func SCPreferencesLock(_ prefs: SCPreferences, _ wait: Bool) -> Bool { true }
func SCPreferencesUnlock(_ prefs: SCPreferences) {}
func SCPreferencesSynchronize(_ prefs: SCPreferences) { model.pending = model.persistent }
func SCPreferencesCommitChanges(_ prefs: SCPreferences) -> Bool {
    guard model.canCommit else { return false }
    model.persistent = model.pending
    return true
}
func SCPreferencesApplyChanges(_ prefs: SCPreferences) -> Bool {
    model.attempts += 1
    if !model.canApply { return false }
    if model.published { model.active = model.persistent }
    return true
}
func SCDynamicStoreCopyProxies(_ store: Any?) -> CFDictionary? { model.canRead ? model.active as CFDictionary : nil }
func SCNetworkSetCopyCurrent(_ p: SCPreferences) -> Int? { 1 }
func SCNetworkSetCopyServices(_ set: Int) -> CFArray? { [SCNetworkService()] as CFArray }
func SCNetworkServiceCopyAll(_ p: SCPreferences) -> CFArray? { model.canList ? [SCNetworkService()] as CFArray : nil }
func SCNetworkServiceGetEnabled(_ service: SCNetworkService) -> Bool { true }
func SCNetworkServiceGetInterface(_ service: SCNetworkService) -> Int? { 1 }
func SCNetworkInterfaceGetInterfaceType(_ iface: Int) -> CFString? { kSCNetworkInterfaceTypeIEEE80211 }
func SCNetworkServiceGetServiceID(_ service: SCNetworkService) -> CFString? { "one" as CFString }
func SCNetworkServiceCopyProtocol(_ service: SCNetworkService, _ proto: CFString) -> SCNetworkProtocol? { SCNetworkProtocol() }
func SCNetworkProtocolGetConfiguration(_ proxy: SCNetworkProtocol) -> CFDictionary? { model.pending as CFDictionary }
func SCNetworkProtocolSetConfiguration(_ proxy: SCNetworkProtocol, _ values: CFDictionary) -> Bool {
    model.pending = values as! [String: Any]
    return true
}

func runExample(_ name: String) throws -> Bool {
    model = Model()
    let dir = FileManager.default.temporaryDirectory.appendingPathComponent("FastwayMock-\(UUID())")
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: dir) }
    let proxy = SystemProxy(directory: dir)
    try proxy.enable(port: 9876, owner: "session")
    precondition(proxy.isApplied(port: 9876) && proxy.needsRestore)
    if name == "commit_then_apply_error" {
        model.canApply = false
        do {
            try proxy.restore()
            fatalError("did not inject apply failure")
        } catch FastwayError.networkConfiguration {}
        precondition(proxy.needsRestore && proxy.isApplied(port: 9876))
        precondition((model.persistent as NSDictionary).isEqual(model.original))
        model.canApply = true
    }
    if name == "third_party" {
        let other: [String: Any] = ["HTTPEnable": 1, "HTTPProxy": "proxy.invalid", "HTTPPort": 3210]
        model.active = other
        model.persistent = other
        try proxy.restore()
        return !proxy.needsRestore && model.attempts == 1 && (model.active as NSDictionary).isEqual(other)
    }
    if name == "partial_takeover" {
        model.persistent["HTTPPort"] = 4321
        model.active = model.persistent
        try proxy.restore()
        return !proxy.needsRestore && model.active["HTTPPort"] as? Int == 4321
            && model.active["HTTPSPort"] == nil && model.active["SOCKSPort"] == nil
    }
    if name == "list_failed" { model.canList = false }
    if name == "commit_failed" { model.canCommit = false }
    if name == "store_unavailable" { model.canRead = false }
    if name == "apply_not_published" { model.published = false }
    var reportedOK = false
    do {
        try proxy.restore()
        reportedOK = true
    } catch FastwayError.networkConfiguration {}
    let activeOriginal = (model.active as NSDictionary).isEqual(model.original)
    print(name, "reportedSuccess", reportedOK, "journalPresent", proxy.needsRestore,
          "originalRestored", activeOriginal, "applyCallsIncludingEnable", model.attempts)
    if name == "normal" || name == "commit_then_apply_error" {
        return reportedOK && activeOriginal && !proxy.needsRestore
    }
    guard !reportedOK && proxy.needsRestore else { return false }
    model.canList = true
    model.canRead = true
    model.canCommit = true
    model.published = true
    // A newly started helper should be able to finish interrupted recovery.
    try SystemProxy(directory: dir).restore(owner: "session")
    return !proxy.needsRestore && (model.active as NSDictionary).isEqual(model.original)
}
var ok = true
for scenario in ["normal", "list_failed", "commit_then_apply_error", "commit_failed", "store_unavailable", "apply_not_published", "third_party", "partial_takeover"] {
    if !(try runExample(scenario)) { print("FAILED", scenario); ok = false } else { print("PASS", scenario) }
}
if !ok { exit(1) }
