import Domain
import Foundation
import Session
import Testing

private let page = URL(string: "https://github.com/fastproxy/fastway/releases")!

private func manifest(
    version: String = "20270105-2", schema: Int = 1, url: String = "https://github.com/fastproxy/fastway/releases/download/a/b.zip"
) -> Data {
    Data("""
    {"schema": \(schema), "channel": "next", "platforms": {
      "android": {"version": 7, "assets": "future"},
      "macos": {"version": "\(version)", "minimumSystemVersion": "27.1", "publishedAt": "2027-01-05T00:00:00Z",
        "notes": "https://github.com/fastproxy/fastway/releases/tag/a",
        "assets": [
          {"architecture": "x64", "kind": "pkg", "name": "c", "url": "\(url)", "size": 1, "sha256": ""},
          {"architecture": "arm64", "kind": "zip", "name": "b", "url": "\(url)", "size": 2, "sha256": ""}
        ]}
    }}
    """.utf8)
}

private struct StubUpdates: UpdateService {
    let result: Result<AppRelease, UpdateError>
    func latestRelease() async throws(UpdateError) -> AppRelease { try result.get() }
}

struct UpdateTests {
    @Test func versionsCompareByDateThenBuildNumber() throws {
        let versions = try ["20261231-10", "20270101-1", "20261231-9"].map { try #require(AppVersion($0)) }
        #expect(versions.sorted().map(\.description) == ["20261231-9", "20261231-10", "20270101-1"])
        #expect(["0.0.0", "20261231", "20261231-0", "2026-12-31", "macos-20261231-1"].allSatisfy { AppVersion($0) == nil })
    }

    @Test func manifestReadsOnlyItsPlatformAndRejectsForeignLinks() throws {
        let release = try UpdateManifest(manifest(), platform: "macos", releasePage: page).latest
        #expect(release.asset(for: "arm64")?.size == 2)
        #expect(!release.supports(.init(majorVersion: 27, minorVersion: 0, patchVersion: 9)))
        #expect(release.supports(.init(majorVersion: 27, minorVersion: 1, patchVersion: 0)))
        #expect(throws: UpdateError.notPublished) { try UpdateManifest(manifest(), platform: "windows", releasePage: page) }
        #expect(throws: UpdateError.newerFormat) { try UpdateManifest(manifest(schema: 2), platform: "macos", releasePage: page) }
        for url in [
            "https://example.com/fastproxy/fastway/releases/b.zip", "http://github.com/fastproxy/fastway/releases/b.zip",
            "https://github.com/fastproxy/fastway/releases/../../other/b.zip", "https://github.com/fastproxy/fastway/releases-b.zip",
            "https://github.com/fastproxy/fastway/releases/%2e%2e/%2e%2e/%2e%2e/other/b.zip"
        ] {
            #expect(throws: UpdateError.unreadable) { try UpdateManifest(manifest(url: url), platform: "macos", releasePage: page) }
        }
    }

    @Test func foundReleaseSurvivesRelaunchAndFailedChecks() async throws {
        let suite = "UpdateTests.\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let release = try UpdateManifest(manifest(), platform: "macos", releasePage: page).latest
        let service = StubUpdates(result: .success(release))
        let old = UpdateStore(service: service, version: AppVersion("20261231-1"), defaults: defaults)
        await old.check().value
        #expect(old.reminder == release)
        old.muteForToday()
        #expect(old.available == release && old.reminder == nil)
        let offline = StubUpdates(result: .failure(.unreachable))
        let relaunched = UpdateStore(service: offline, version: AppVersion("20261231-1"), defaults: defaults)
        #expect(relaunched.available == release && relaunched.reminder == nil)
        relaunched.refreshMute(.now + 86_400)
        #expect(relaunched.reminder == release)
        await relaunched.check().value
        #expect(relaunched.status == .failed(.unreachable) && relaunched.reminder == release)
        let installed = UpdateStore(service: service, version: release.version, defaults: defaults)
        #expect(installed.available == nil)
        await installed.check().value
        #expect(installed.status == .finished && installed.available == nil)
    }

    @Test func closingTheReminderFollowsTheLocalCalendarDay() throws {
        let suite = "UpdateTests.\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let release = try UpdateManifest(manifest(), platform: "macos", releasePage: page).latest
        defaults.set(try JSONEncoder().encode(release), forKey: "availableRelease")
        let updates = UpdateStore(service: StubUpdates(result: .success(release)), version: nil, defaults: defaults)
        var shanghai = Calendar(identifier: .gregorian)
        shanghai.timeZone = try #require(TimeZone(identifier: "Asia/Shanghai"))
        var losAngeles = shanghai
        losAngeles.timeZone = try #require(TimeZone(identifier: "America/Los_Angeles"))
        let closed = try #require(shanghai.date(from: DateComponents(year: 2027, month: 1, day: 5, hour: 22)))
        updates.muteForToday(closed, calendar: shanghai)
        updates.refreshMute(closed + 15 * 3600, calendar: losAngeles)
        #expect(updates.reminder == nil)
        updates.refreshMute(closed + 3 * 3600, calendar: shanghai)
        #expect(updates.reminder == release)
        updates.muteForToday(closed + 365 * 86_400, calendar: shanghai)
        updates.refreshMute(closed, calendar: shanghai)
        #expect(updates.reminder == release)
    }
}
