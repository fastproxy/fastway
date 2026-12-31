import Foundation
import Testing
@testable import FastwayCore

struct TunnelServiceTests {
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
