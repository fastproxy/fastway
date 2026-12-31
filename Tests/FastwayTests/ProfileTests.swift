import AppKit
import Foundation
import Testing
@testable import FastwayCore
@testable import Fastway

/// Local, synthetic inputs. No TUN or system settings are enabled.
@Suite(.serialized)
@MainActor
struct ProfileTests {
    private func temporary() throws -> URL {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("FastwayReview-\(UUID())")
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        return url
    }

    private func profile(_ name: String) -> Data {
        Data("""
        proxies:
          - {name: \(name), type: http, server: 127.0.0.1, port: 1}
        proxy-groups:
          - {name: test, type: select, proxies: [\(name)]}
        rules:
          - MATCH,DIRECT
        """.utf8)
    }

    private func wait(_ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(6)
        while !condition() && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(30))
        }
        try #require(condition())
    }

    @Test
    func releasedProfileCanBeReopenedWhileACopyOfItsDescriptorExists() throws {
        let dir = try temporary()
        defer { try? FileManager.default.removeItem(at: dir) }
        let store = ProfileStore(directory: dir)
        let inherited: Int32
        do {
            let owner = try store.lock()
            defer { withExtendedLifetime(owner) {} }
            // Simulate the brief interval before an exec closes a copied descriptor.
            var file = stat()
            try #require(lstat(dir.appendingPathComponent("session.lock").path, &file) == 0)
            let descriptor = try #require((0..<getdtablesize()).first { fd in
                var info = stat()
                return fstat(fd, &info) == 0 && info.st_ino == file.st_ino && info.st_dev == file.st_dev
            })
            inherited = fcntl(descriptor, F_DUPFD_CLOEXEC, 0)
            try #require(inherited >= 0)
            #expect(throws: FastwayError.self) { _ = try store.lock() }
        }
        defer { close(inherited) }
        _ = try store.lock()
    }

    @Test
    func editingAnActiveProfileFromAnotherInstanceShouldFail() async throws {
        let dir = try temporary()
        defer { try? FileManager.default.removeItem(at: dir) }
        let store = ProfileStore(directory: dir)
        try store.importProfile(data: profile("one"), selectedURL: dir.appendingPathComponent("one.yaml"))
        let first = EngineSession(store: store, managesSystemProxy: false)
        defer { try? first.stop() }
        let (client, _) = try await first.start()
        let other = EngineSession(store: store, managesSystemProxy: false)
        let candidate = dir.appendingPathComponent("two.yaml")
        try profile("two").write(to: candidate)
        do {
            try await other.importProfile(candidate)
        } catch FastwayError.anotherInstance { return }
        let current = try await client.snapshot().groups.first?.current
        #expect(store.name == "one.yaml", "running node \(current ?? "-"), on disk \(store.name ?? "-")")
    }

    @Test
    func aPassiveInstanceCanQuitWhileTheOwnerIsRunning() async throws {
        let dir = try temporary()
        defer { try? FileManager.default.removeItem(at: dir) }
        let store = ProfileStore(directory: dir)
        try store.importProfile(data: profile("one"), selectedURL: dir.appendingPathComponent("one.yaml"))
        let first = EngineSession(store: store, managesSystemProxy: false)
        defer { try? first.stop() }
        _ = try await first.start()
        // Invalid placeholder so even if the lock regresses this does not call SystemConfiguration.
        let journal = dir.appendingPathComponent("proxy-recovery.plist")
        try Data("placeholder".utf8).write(to: journal)
        let other = EngineSession(store: store)
        do {
            try other.recover()
        } catch FastwayError.anotherInstance {}
        let passiveModel = AppModel(session: other)
        try passiveModel.finishForQuit()
        #expect(first.isRunning)
        #expect(try Data(contentsOf: journal) == Data("placeholder".utf8))
    }

    @Test
    func metadataWriteFailureLeavesOldProfileIntact() throws {
        let dir = try temporary()
        defer { try? FileManager.default.removeItem(at: dir) }
        let store = ProfileStore(directory: dir)
        let original = profile("one")
        try original.write(to: store.profileURL)
        try FileManager.default.createDirectory(at: dir.appendingPathComponent("profile.json"), withIntermediateDirectories: false)
        #expect(throws: (any Error).self) {
            try store.importProfile(data: profile("two"), selectedURL: dir.appendingPathComponent("two.yaml"))
        }
        let kept = try Data(contentsOf: store.profileURL) == original
        #expect(kept, "the failed import changed profile.yaml")
    }

    @Test
    func clearingASubscriptionShouldNotReportFalseSuccess() async throws {
        _ = NSApplication.shared
        let dir = try temporary()
        defer { try? FileManager.default.removeItem(at: dir) }
        let session = EngineSession(store: ProfileStore(directory: dir), managesSystemProxy: false)
        let model = AppModel(session: session)
        defer { try? model.finishForQuit() }
        let url = "https://example.invalid/mock"
        try await session.setSubscription(address: url, minutes: 15)
        model.startObserving()
        try await wait { !model.subscriptionSettings.isEmpty }
        let page = SettingsPage(model: model)
        model.onChange = { page.update() }
        defer { model.onChange = nil }
        func descendants(_ view: NSView) -> [NSView] {
            [view] + view.subviews.flatMap { descendants($0) }
        }
        page.focusSubscription()
        let controls = descendants(page.view)
        let address = try #require(controls.compactMap { $0 as? NSTextField }.first { $0.accessibilityLabel() == "订阅地址" })
        let save = try #require(controls.compactMap { $0 as? NSButton }.first { $0.title == "保存" })
        try #require(address.stringValue == url)
        address.stringValue = ""
        page.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: address))
        if !save.isEnabled { return }
        save.performClick(nil)
        try await wait { !model.profileBusy }
        let stored = try await session.subscriptionSettings().first?.address
        let falseSuccess = model.message?.hasPrefix("订阅已保存") == true && stored == url && address.stringValue.isEmpty
        #expect(!falseSuccess, "field was empty, stored address unchanged, save enabled \(save.isEnabled), message \(model.message ?? "-")")
    }

    @Test
    func subscriptionEditorCancelsDraftAndSelectsNewSourceWithoutRevealingAddresses() async throws {
        _ = NSApplication.shared
        let dir = try temporary()
        defer { try? FileManager.default.removeItem(at: dir) }
        let session = EngineSession(store: ProfileStore(directory: dir), managesSystemProxy: false)
        let model = AppModel(session: session)
        let original = "http://127.0.0.1:1/first"
        let second = "http://127.0.0.1:1/second"
        try await session.addSubscription(address: original, minutes: 15)
        model.startObserving()
        try await wait { model.subscriptionSettings.count == 1 }
        let page = SettingsPage(model: model)
        model.onChange = { page.update() }
        defer {
            model.onChange = nil
            try? model.finishForQuit()
        }
        func visible(_ view: NSView) -> [NSView] {
            view.isHidden ? [] : [view] + view.subviews.flatMap { visible($0) }
        }
        func button(_ title: String) throws -> NSButton {
            try #require(visible(page.view).compactMap { $0 as? NSButton }.first { $0.title == title })
        }
        func fields() -> [NSTextField] { visible(page.view).compactMap { $0 as? NSTextField } }
        func enter(_ value: String) throws {
            let address = try #require(fields().first { $0.accessibilityLabel() == "订阅地址" })
            address.stringValue = value
            page.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: address))
        }
        #expect(!fields().contains { $0.stringValue == original })
        try button("新增订阅").performClick(nil)
        #expect(fields().contains { $0.stringValue.contains("AUTO") })
        try enter(second)
        try button("取消").performClick(nil)
        #expect(model.subscriptionSettings.map(\.address) == [original])
        #expect(!fields().contains { $0.stringValue == original || $0.stringValue == second })
        try button("新增订阅").performClick(nil)
        try enter(original)
        try button("添加").performClick(nil)
        #expect(fields().contains { $0.stringValue == "该订阅地址已存在。" })
        try enter(second)
        try button("添加").performClick(nil)
        let deadline = ContinuousClock.now + .seconds(6)
        while model.profileBusy && ContinuousClock.now < deadline {
            page.update()
            try await Task.sleep(for: .milliseconds(1))
        }
        try #require(!model.profileBusy)
        #expect(model.subscriptionSettings.map(\.address) == [original, second])
        let picker = try #require(visible(page.view).compactMap { $0 as? NSPopUpButton }.first)
        #expect(picker.titleOfSelectedItem == model.subscriptionSettings.last?.name)
        #expect(!fields().contains { $0.stringValue == original || $0.stringValue == second })
        #expect(try button("移除订阅…").isEnabled)
        #expect(try button("立即刷新").isEnabled)
        let policy = try #require(visible(page.view).compactMap { $0 as? NSSegmentedControl }
            .first { $0.accessibilityLabel() == "选路策略" })
        #expect(policy.selectedSegment == 0)
        policy.selectedSegment = 1
        #expect(policy.sendAction(policy.action, to: policy.target))
        try await wait { !model.profileBusy }
        #expect(policy.selectedSegment == 1)
        #expect(model.subscriptionSettings.map(\.autoPolicy) == [.adaptive, .adaptive])
        #expect(model.subscriptionSettings.map(\.address) == [original, second])
        #expect(!fields().contains { $0.stringValue == original || $0.stringValue == second })
    }

    @Test
    func addingDistinctSourcesPreservesPinsAndRemovingRequiresExplicitUnpin() async throws {
        let dir = try temporary()
        defer { try? FileManager.default.removeItem(at: dir) }
        let store = ProfileStore(directory: dir)
        let session = EngineSession(store: store, managesSystemProxy: false)
        let first = "http://127.0.0.1:1/feed?source=one"
        let second = "http://127.0.0.1:1/feed?source=two"
        try await session.addSubscription(address: first, minutes: 15)
        let pins = ["AUTO": SavedSelection(name: "one", identity: String(repeating: "a", count: 64))]
        do {
            let locked = try store.lock()
            defer { withExtendedLifetime(locked) {} }
            try locked.saveSelections(pins)
            do {
                try await session.addSubscription(address: second, minutes: 30)
                Issue.record("Another session held the profile lock.")
            } catch FastwayError.anotherInstance {}
        }
        try await session.addSubscription(address: second, minutes: 30)
        let both = try await session.subscriptionSettings()
        #expect(both.map(\.address) == [first, second])
        #expect(both.map(\.refreshMinutes) == [15, 30])
        #expect(session.hasRememberedSelections)
        #expect(store.savedSelections == pins)
        try await session.setAutoPolicy(.adaptive)
        let adaptive = try await session.subscriptionSettings()
        #expect(adaptive.map(\.autoPolicy) == [.adaptive, .adaptive])
        #expect(adaptive.map(\.refreshMinutes) == [15, 30])
        #expect(store.savedSelections == pins)
        try await session.setAutoPolicy(.urlTest)
        #expect(try await session.subscriptionSettings() == both)
        #expect(store.savedSelections == pins)
        let name = try #require(both.last?.name)
        let before = try Data(contentsOf: store.profileURL)
        do {
            try await session.removeSubscription(provider: name)
            Issue.record("Removal silently invalidated a saved selection.")
        } catch FastwayError.invalidProfile {}
        do {
            try await session.addSubscription(address: first, minutes: 1)
            Issue.record("A duplicate address was accepted.")
        } catch FastwayError.invalidProfile {}
        #expect(try Data(contentsOf: store.profileURL) == before)
        #expect(store.savedSelections == pins)
        try session.forgetSelection()
        try await session.removeSubscription(provider: name)
        let retained = try await session.subscriptionSettings()
        #expect(retained.map(\.address) == [first])
        #expect(retained.first?.canRemove == false)
        let last = try #require(retained.first?.name)
        do {
            try await session.removeSubscription(provider: last)
            Issue.record("The last subscription was removed.")
        } catch FastwayError.invalidProfile {}
        #expect(try await session.subscriptionSettings() == retained)
    }

    @Test
    func interruptedImportRestoresBothFilesBeforeReadingTheProfile() throws {
        let dir = try temporary()
        defer { try? FileManager.default.removeItem(at: dir) }
        let store = ProfileStore(directory: dir)
        let metadata = dir.appendingPathComponent("profile.json")
        let journal = dir.appendingPathComponent("profile-recovery.plist")
        try store.importProfile(data: profile("original"), selectedURL: dir.appendingPathComponent("one.yaml"))
        let original = try ["profile": Data(contentsOf: store.profileURL), "metadata": Data(contentsOf: metadata)]
        try writePrivate(PropertyListEncoder().encode(original), to: journal)
        try writePrivate(profile("changed"), to: store.profileURL)
        try FileManager.default.removeItem(at: metadata)
        let session = EngineSession(store: store, managesSystemProxy: false)
        try session.recover()
        #expect(!session.requiresCleanup)
        #expect(!store.needsRecovery)
        #expect(store.name == "one.yaml")
        #expect(try Data(contentsOf: store.profileURL) == original["profile"])
        #expect(try Data(contentsOf: metadata) == original["metadata"])
        for url in [store.profileURL, metadata] {
            let attributes = try FileManager.default.attributesOfItem(atPath: url.path)
            #expect(attributes[.posixPermissions] as? Int == 0o600)
        }
    }

    @Test
    func interruptedFirstImportRollsBackAndBrokenJournalBlocksOverwrite() throws {
        let dir = try temporary()
        defer { try? FileManager.default.removeItem(at: dir) }
        let store = ProfileStore(directory: dir)
        let journal = dir.appendingPathComponent("profile-recovery.plist")
        try writePrivate(PropertyListEncoder().encode([String: Data]()), to: journal)
        try writePrivate(profile("changed"), to: store.profileURL)
        let session = EngineSession(store: store, managesSystemProxy: false)
        try session.recover()
        #expect(store.name == nil)
        try writePrivate(Data("broken".utf8), to: journal)
        #expect(throws: (any Error).self) {
            try store.importProfile(data: profile("changed"), selectedURL: dir.appendingPathComponent("new.yaml"))
        }
        #expect(store.name == nil)
        #expect(store.needsRecovery)
        try FileManager.default.removeItem(at: journal)
        try store.importProfile(data: profile("retry"), selectedURL: dir.appendingPathComponent("retry.yaml"))
        #expect(store.name == "retry.yaml")
    }

    @Test
    func savedSelectionLimitsPreserveThePreviousSet() throws {
        let dir = try temporary()
        defer { try? FileManager.default.removeItem(at: dir) }
        let store = ProfileStore(directory: dir)
        let locked = try store.lock()
        try locked.importProfile(data: profile("one"), selectedURL: dir.appendingPathComponent("one.yaml"))
        let choice = SavedSelection(name: "one", identity: String(repeating: "a", count: 64))
        let valid = Dictionary(uniqueKeysWithValues: (0..<64).map { ("组\($0)", choice) })
        try locked.saveSelections(valid)
        for invalid in [valid.merging(["extra": choice]) { $1 },
                        [String(repeating: "x", count: 65536): choice]] {
            do {
                try locked.saveSelections(invalid)
                Issue.record("Oversized selection data was accepted")
            } catch FastwayError.savedSelectionLimit {}
            #expect(try locked.readSelections() == valid)
        }
        try locked.importProfile(data: profile("two"), selectedURL: dir.appendingPathComponent("two.yaml"))
        #expect(try locked.readSelections().isEmpty)
    }

    @Test
    func subscriptionEditsRequireLockAndDistinguishEmptyFromUnchanged() async throws {
        let dir = try temporary()
        defer { try? FileManager.default.removeItem(at: dir) }
        let store = ProfileStore(directory: dir)
        let session = EngineSession(store: store, managesSystemProxy: false)
        let original = "https://example.invalid/sub"
        try await session.setSubscription(address: original, minutes: 5)
        let saved = try #require(try await session.subscriptionSettings().first)
        do {
            let lock = try store.lock()
            defer { withExtendedLifetime(lock) {} }
            try lock.saveSelections(["test": SavedSelection(name: "one", identity: String(repeating: "a", count: 64))])
            do {
                try await session.setSubscription(address: nil, minutes: 7, provider: saved.name)
                Issue.record("Subscription edit ran while another instance had the lock.")
            } catch FastwayError.anotherInstance {}
        }
        do {
            try await session.setSubscription(address: "   ", minutes: 9, provider: saved.name)
            Issue.record("Empty address was accepted.")
        } catch FastwayError.invalidProfile {}
        #expect(try await session.subscriptionSettings().first == saved)
        try await session.setSubscription(address: nil, minutes: 8, provider: saved.name)
        let result = try #require(try await session.subscriptionSettings().first)
        #expect(result.address == saved.address)
        #expect(result.refreshMinutes == 8)
        #expect(session.hasRememberedSelections)
        try await session.setSubscription(address: "https://example.invalid/other", minutes: 8, provider: saved.name)
        #expect(!session.hasRememberedSelections)
        #expect(store.savedSelections.isEmpty)
    }

    @Test
    func incrementalSnapshotsPreserveOnlySectionsWithMatchingVersions() throws {
        let base: [String: Any] = [
            "mode": "rule", "proxyPort": 8080, "uploadTotal": 10, "downloadTotal": 20,
            "activeCount": 0, "catalogRevision": 2, "rulesRevision": 5,
        ]
        func read(_ fields: [String: Any], _ previous: EngineSnapshot? = nil) throws -> EngineSnapshot {
            let data = try JSONSerialization.data(withJSONObject: base.merging(fields) { _, next in next })
            return try EngineSnapshot.decode(data, since: previous)
        }
        let initial = try read(["groups": [["name": "A", "kind": "select", "nodes": []]],
                                "providers": [], "unsupportedCount": 0, "rules": ["MATCH,A"]])
        #expect(initial.quality == nil)
        let empty = try read(["quality": ["successes": 0, "failures": 1, "standbyRecoveries": 2,
                                           "preconnectHits": 3]], initial)
        #expect(empty.quality?.medianDialMs == nil)
        #expect(empty.quality?.failures == 1)
        #expect(empty.quality?.standbyRecoveries == 2)
        #expect(empty.quality?.preconnectHits == 3)
        let measured = try read(["quality": ["successes": 4, "failures": 1, "standbyRecoveries": 2,
                                              "preconnectHits": 3, "medianDialMs": 0]], empty)
        #expect(measured.quality?.successes == 4)
        #expect(measured.quality?.medianDialMs == 0)
        #expect(try read([:], measured).quality == nil)
        #expect(initial.standby == nil)
        let backup = try read(["standby": ["state": "active", "until": 2_000_000_000, "activeCount": 2]], initial)
        #expect(backup.standby?.state == .active)
        #expect(backup.standby?.activeCount == 2)
        #expect(backup.standby?.until == 2_000_000_000)
        #expect(backup.catalog.standbyUntil == 2_000_000_000)
        let expired = try read(["standby": ["state": "expired", "until": 2_000_000_000, "activeCount": 0]], backup)
        #expect(expired.standby?.state == .expired)
        #expect(expired.standby?.activeCount == 0)
        #expect(try read([:], expired).standby == nil)
        let next = try read(["uploadTotal": 99, "mode": "global"], initial)
        #expect(next.uploadTotal == 99)
        #expect(next.mode == .global)
        #expect(next.groups.first?.name == "A")
        #expect(next.rules == ["MATCH,A"])
        let updated = try read(["rulesRevision": 6, "rules": ["MATCH,REJECT"]], next)
        #expect(updated.rules == ["MATCH,REJECT"])
        #expect(updated.groups.first?.name == "A")
        #expect(throws: (any Error).self) { _ = try read(["rulesRevision": 7], next) }
        #expect(throws: (any Error).self) { _ = try read(["catalogRevision": 3], next) }
    }
}
