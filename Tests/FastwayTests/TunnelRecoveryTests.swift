import AppKit
import Testing
@testable import Fastway
@testable import FastwayCore

@Suite(.serialized)
@MainActor
struct TunnelRecoveryTests {
    @Test
    func tunLossShouldRecoverAndRecord() async throws {
        try await withTunnel(delays: TunnelRetryBudget().delays) { model, driver in
            let session = model.session
            let store = session.store
            let port = try #require(model.snapshot?.proxyPort)
            model.choose("second", group: "Pick")
            try await wait { model.snapshot?.defaultGroup?.fixed == "second" }
            model.setMode(.global)
            try await wait { model.snapshot?.mode == .global }
            driver.current?.issue = .routeMissing
            try await wait { driver.starts == 2 && model.connection == .connected }

            #expect(session.isRunning && session.usesTunnel && !session.tunnelFailed)
            #expect(model.snapshot?.proxyPort == port)
            #expect(model.snapshot?.defaultGroup?.fixed == "second")
            #expect(model.snapshot?.mode == .global)
            #expect(driver.installations == [true, false])
            #expect(store.tunnelEvents.map(\.event) == [.lost(reason: .routeMissing), .retry(attempt: 1), .recovered(attempt: 1)])
            let menu = NSMenu()
            AppController(model: model).populateStatusMenu(menu)
            let history = try #require(menu.item(withTitle: "TUN 事件记录")?.submenu)
            #expect(history.items.last?.title.contains(TunnelIssue.routeMissing.message) == true)
            #expect(menu.item(withTitle: "TUN 自动恢复")?.state == .on)

            model.disconnect()
            try await wait { model.connection == .disconnected }
            #expect(!session.requiresCleanup)
            let reopened = ProfileStore(directory: store.directory)
            #expect(reopened.tunnelEvents.last?.event == .disconnected)
            let file = store.directory.appendingPathComponent("tun-events.json")
            let attributes = try FileManager.default.attributesOfItem(atPath: file.path)
            #expect(attributes[.posixPermissions] as? Int == 0o600)
            let text = try String(contentsOf: file, encoding: .utf8)
            #expect(!text.contains("127.0.0.1") && !text.contains("second") && !text.contains("input.yaml"))
        }
    }

    @Test
    func failedChecksStopAfterThreeAttempts() async throws {
        try await withTunnel { model, driver in
            driver.verificationFailure = .probeFailed
            driver.current?.issue = .gatewayChanged
            try await wait { model.connection == .disconnected }
            #expect(driver.starts == 4)
            #expect(!model.session.isRunning && !model.session.requiresCleanup)
            #expect(model.session.store.tunnelEvents.map(\.event) == [
                .lost(reason: .gatewayChanged),
                .retry(attempt: 1), .failed(attempt: 1, reason: .probeFailed),
                .retry(attempt: 2), .failed(attempt: 2, reason: .probeFailed),
                .retry(attempt: 3), .failed(attempt: 3, reason: .probeFailed), .exhausted
            ])
            #expect(model.message?.contains(TunnelIssue.probeFailed.message) == true)
        }
    }

    @Test
    func disabledRecoveryStillRecordsTheCause() async throws {
        try await withTunnel { model, driver in
            model.automaticallyRecoverTunnel = false
            driver.current?.issue = .workerSignalled
            try await wait { model.connection == .disconnected }
            #expect(driver.starts == 1)
            #expect(model.session.store.tunnelEvents.map(\.event) == [.lost(reason: .workerSignalled), .disabled])
            #expect(model.message?.contains(TunnelIssue.workerSignalled.message) == true)
        }
    }

    @Test
    func cancelDuringBackoffCannotReattachToNewSession() async throws {
        try await withTunnel(delays: [.seconds(1)]) { model, driver in
            driver.current?.issue = .dnsMissing
            try await wait { model.connection == .recovering }
            let menu = NSMenu()
            let controller = AppController(model: model)
            controller.populateStatusMenu(menu)
            let cancel = try #require(menu.item(withTitle: "取消恢复"))
            let action = try #require(cancel.action)
            #expect(cancel.isEnabled)
            #expect(menu.item(withTitle: "TUN 模式")?.isEnabled == false)
            #expect(!model.canChangeProfile && !model.canChangeTransport)
            #expect(NSApplication.shared.sendAction(action, to: controller, from: cancel))
            try await wait { model.connection == .disconnected }
            model.toggleConnection()
            try await wait { model.connection == .connected }
            try await Task.sleep(for: .milliseconds(1200))
            #expect(model.connection == .connected && !model.session.usesTunnel)
            #expect(driver.starts == 1)
            #expect(model.session.store.tunnelEvents.first?.event == .lost(reason: .dnsMissing))
            #expect(model.session.store.tunnelEvents.last?.event == .cancelled)
        }
    }

    @Test
    func quittingDuringRecoveryReleasesTheSession() async throws {
        try await withTunnel(delays: [.milliseconds(300)]) { model, driver in
            driver.current?.issue = .registrationClosed
            try await wait { model.connection == .recovering }
            try model.finishForQuit()
            try await Task.sleep(for: .milliseconds(450))
            #expect(driver.starts == 1)
            #expect(!model.session.isRunning && !model.session.requiresCleanup)
            #expect(model.session.store.tunnelEvents.last?.event == .quit)
        }
    }

    @Test
    func failedManualSwitchNeverRestartsTheTunnel() async throws {
        try await withTunnel { model, driver in
            driver.stopFailure = .withdrawalTimeout
            model.setTunnelEnabled(false)
            try await wait { model.connection == .disconnected }
            #expect(model.session.store.tunnelEvents.map(\.event) == [.stopped(reason: .withdrawalTimeout)])
            #expect(driver.starts == 1)
        }
    }

    @Test
    func failedServiceCheckRequiresManualConnection() async throws {
        try await withTunnel { model, driver in
            driver.startFailure = .serviceUnavailable
            driver.current?.issue = .helperSignalled
            try await wait { model.connection == .disconnected }
            #expect(driver.installations == [true, false])
            #expect(model.session.store.tunnelEvents.last?.event == .stopped(reason: .serviceUnavailable))
        }
    }

    @Test
    func recoveredTunnelsThatKeepFailingCannotLoop() async throws {
        try await withTunnel { model, driver in
            for attempt in 1...3 {
                driver.current?.issue = .deviceRead
                try await wait { model.connection == .connected && driver.starts == attempt + 1 }
            }
            driver.current?.issue = .deviceWrite
            try await wait { model.connection == .disconnected }
            #expect(driver.starts == 4)
            #expect(model.session.store.tunnelEvents.last?.event == .exhausted)
        }
    }

    @Test
    func boundedHistoryRejectsDamagedRecordsAndPassiveWriters() async throws {
        try await withTunnel { model, _ in
            let store = model.session.store
            let file = store.directory.appendingPathComponent("tun-events.json")
            try Data(repeating: 0, count: 32769).write(to: file)
            #expect(store.tunnelEvents.isEmpty)
            for attempt in 1...35 {
                model.session.recordTunnelEvent(.retry(attempt: attempt))
            }
            let passive = EngineSession(store: store, managesSystemProxy: false)
            passive.recordTunnelEvent(.quit)
            #expect(store.tunnelEvents.count == 32)
            #expect(store.tunnelEvents.first?.event == .retry(attempt: 4))
            #expect(store.tunnelEvents.last?.event == .retry(attempt: 35))
        }
    }

    @Test
    func disconnectMenuStillCancelsRecoveryOnlyForItsOwnSession() async throws {
        try await withTunnel(delays: [.seconds(1)]) { model, driver in
            let controller = AppController(model: model)
            let menu = NSMenu()
            controller.populateStatusMenu(menu)
            let disconnect = try #require(menu.item(withTitle: "断开"))
            let action = try #require(disconnect.action)
            driver.current?.issue = .deviceRead
            try await wait { model.connection == .recovering }
            #expect(NSApplication.shared.sendAction(action, to: controller, from: disconnect))
            try #require(model.connection == .disconnecting)
            try await wait { model.connection == .disconnected }
            model.toggleConnection()
            try await wait { model.connection == .connected }
            #expect(NSApplication.shared.sendAction(action, to: controller, from: disconnect))
            #expect(model.connection == .connected)
            #expect(driver.starts == 1)
        }
    }

    @Test
    func staleCancelMenuCannotConnectAfterExhaustion() async throws {
        try await withTunnel(delays: [.milliseconds(250)]) { model, driver in
            let controller = AppController(model: model)
            let menu = NSMenu()
            driver.verificationFailure = .probeFailed
            driver.current?.issue = .deviceWrite
            try await wait { model.connection == .recovering }
            controller.populateStatusMenu(menu)
            let cancel = try #require(menu.item(withTitle: "取消恢复"))
            let action = try #require(cancel.action)
            try await wait { model.connection == .disconnected }
            #expect(NSApplication.shared.sendAction(action, to: controller, from: cancel))
            #expect(model.connection == .disconnected)
        }
    }

    @Test
    func lateWorkerStatusExplainsDNSWithdrawal() async throws {
        try await withTunnel { model, driver in
            driver.current?.exitOnStop = .routeConflict
            driver.current?.issue = .dnsMissing
            try await wait { driver.starts == 2 && model.connection == .connected }
            #expect(model.session.store.tunnelEvents.map(\.event) == [
                .lost(reason: .routeConflict), .retry(attempt: 1), .recovered(attempt: 1)
            ])
        }
    }

    @Test
    func cancellingWhileAwaitingWorkerStatusPreservesTheObservedLoss() async throws {
        try await withTunnel { model, driver in
            driver.current?.stopDelay = .seconds(5)
            driver.current?.issue = .dnsMissing
            try await wait { model.connection == .recovering }
            model.automaticallyRecoverTunnel = false
            try await wait { model.connection == .disconnected }
            #expect(driver.starts == 1)
            #expect(model.session.store.tunnelEvents.map(\.event) == [.lost(reason: .dnsMissing), .cancelled])
        }
    }

    @Test
    func shortLivedRecoveriesShareTheBudget() {
        var budget = TunnelRetryBudget()
        let start = ContinuousClock.now
        #expect(budget.nextDelay() == .seconds(5))
        budget.recovered(at: start)
        budget.observedHealthy(at: start + .seconds(59))
        #expect(budget.nextDelay() == .seconds(10))
        #expect(budget.nextDelay() == .seconds(20))
        #expect(budget.nextDelay() == nil)
        budget.recovered(at: start + .seconds(100))
        budget.observedHealthy(at: start + .seconds(160))
        #expect(budget.nextDelay() == .seconds(5))
    }

    private func withTunnel(delays: [Duration] = [.zero, .zero, .zero],
                            _ check: (AppModel, Driver) async throws -> Void) async throws {
        let name = UUID().uuidString
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(name)
        let defaults = try #require(UserDefaults(suiteName: name))
        defer {
            defaults.removePersistentDomain(forName: name)
            try? FileManager.default.removeItem(at: root)
        }
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        let config = root.appendingPathComponent("input.yaml")
        try """
        proxies:
          - {name: first, type: http, server: 127.0.0.1, port: 1}
          - {name: second, type: http, server: 127.0.0.1, port: 2}
        proxy-groups:
          - {name: Pick, type: select, proxies: [first, second]}
        rules:
          - MATCH,Pick
        """.write(to: config, atomically: true, encoding: .utf8)
        let store = ProfileStore(directory: root.appendingPathComponent("store"))
        let driver = Driver()
        let session = EngineSession(store: store, managesSystemProxy: false, makeTunnel: { driver.make() })
        try await session.importProfile(config)
        let model = AppModel(session: session, defaults: defaults, retryBudget: TunnelRetryBudget(delays: delays))
        defer { try? model.finishForQuit() }
        model.startObserving(connectOnLaunch: true)
        try await wait { model.connection == .connected }
        try await session.setTunnelEnabled(true)
        try #require(session.usesTunnel && !session.tunnelFailed)
        try await check(model, driver)
    }

    private func wait(_ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(12)
        while !condition() && ContinuousClock.now < deadline { try await Task.sleep(for: .milliseconds(20)) }
        try #require(condition())
    }

    @MainActor
    private final class Driver {
        weak var current: SimulatedTunnel?
        var installations = [Bool]()
        var starts: Int { installations.count }
        var verificationFailure: TunnelIssue?
        var startFailure: TunnelIssue?
        var stopFailure: TunnelIssue?

        func make() -> SimulatedTunnel {
            let tunnel = SimulatedTunnel(self)
            current = tunnel
            return tunnel
        }
    }

    @MainActor
    private final class SimulatedTunnel: TunnelTransport {
        let network = TunnelNetwork(interface: "lo0", servers: ["127.0.0.1"], gateways: ["127.0.0.1"], service: "fixture")
        let driver: Driver
        var issue: TunnelIssue?
        var exitOnStop: TunnelIssue?
        var stopDelay: Duration?

        init(_ driver: Driver) { self.driver = driver }

        func start(program: URL, pid: Int32, port: UInt16, allowInstallation: Bool) async throws {
            driver.installations.append(allowInstallation)
            if let failure = driver.startFailure { throw failure }
        }

        func verifyConnectivity(endpoints: [URL]) async throws {
            if let failure = driver.verificationFailure { throw failure }
        }

        func releaseLease() { issue = exitOnStop ?? .leaseEnded }
        func stop() async throws {
            releaseLease()
            if let stopDelay { try await Task.sleep(for: stopDelay) }
            if let failure = driver.stopFailure { throw failure }
        }
    }
}
