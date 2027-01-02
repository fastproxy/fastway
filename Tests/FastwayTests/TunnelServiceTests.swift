import Foundation
import Testing
@testable import FastwayCore

struct TunnelServiceTests {
    @Test func physicalNetworkTracksBothFamiliesAndIPv6OnlyUplinks() {
        var state: [String: [String: Any]] = [
            "State:/Network/Global/IPv6": ["PrimaryInterface": "en1", "PrimaryService": "six"],
            "State:/Network/Interface/en1/IPv6": ["Addresses": ["2001:db8::2", "2001:db8::1"]]
        ]
        let six = PhysicalNetwork.identity { state[$0] }
        #expect(six != nil)
        #expect(PhysicalNetwork.primary { state[$0] }?["PrimaryInterface"] as? String == "en1")
        state["State:/Network/Interface/en1/IPv6"] = ["Addresses": ["2001:db8::1", "2001:db8::2"]]
        #expect(PhysicalNetwork.identity { state[$0] } == six)
        state["State:/Network/Global/IPv4"] = ["PrimaryInterface": "en0", "PrimaryService": "four"]
        state["State:/Network/Interface/en0/IPv4"] = ["Addresses": ["192.0.2.1"]]
        #expect(PhysicalNetwork.primary { state[$0] }?["PrimaryInterface"] as? String == "en0")
        let both = PhysicalNetwork.identity { state[$0] }
        #expect(both != six)
        state["State:/Network/Global/IPv6"] = nil
        #expect(PhysicalNetwork.identity { state[$0] } != both)
    }

    private func withHelper(_ script: String, _ test: (URL, URL) async throws -> Void) async throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let program = folder.appendingPathComponent("helper")
        let attempts = folder.appendingPathComponent("attempts")
        try "#!/bin/sh\necho \"$1\" >> '\(attempts.path)'\n\(script)\n".write(to: program, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: program.path)
        try await test(program, attempts)
    }

    @Test func waitsUntilAFreshlyInstalledServiceAnswers() async throws {
        try await withHelper("[ $(wc -l < \"$(dirname \"$0\")/attempts\") -ge 3 ]") { program, attempts in
            try await TunnelService.waitUntilReady(program: program, limit: .seconds(20))
            let calls = try String(contentsOf: attempts, encoding: .utf8).split(separator: "\n")
            #expect(calls == ["--check-service", "--check-service", "--check-service"])
        }
    }

    @Test func givesUpWhenTheServiceNeverAnswers() async throws {
        try await withHelper("exec sleep 30") { program, _ in
            let started = ContinuousClock.now
            await #expect(throws: TunnelIssue.serviceUnavailable) {
                try await TunnelService.waitUntilReady(program: program, limit: .milliseconds(400))
            }
            #expect(ContinuousClock.now - started < .seconds(5))
        }
    }
}
