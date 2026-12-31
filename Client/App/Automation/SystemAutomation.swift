import AppIntents
import Automation
import ControlState
import Domain
import Observation
import Session
import WidgetKit

final class SystemAutomation {
    let focus: FocusRouting
    private let session: SessionStore
    private let publisher = ControlStatePublisher()

    init(session: SessionStore) {
        self.session = session
        let focus = FocusRouting(session: session)
        self.focus = focus
        let automation = ConnectionAutomation(session: session)
        AppDependencyManager.shared.add(dependency: automation)
        AppDependencyManager.shared.add(dependency: focus)
        let control = ConnectionSwitch { isOn in
            try await reportingFailures {
                if isOn { try await automation.connect() } else { try await automation.disconnect() }
            }
        }
        AppDependencyManager.shared.add(dependency: control)
    }

    func start() {
        ControlCenter.shared.reloadControls(ofKind: ControlState.kind)
        observeConnection()
        Task {
            guard let filter = try? await RoutingFocusFilter.current else { return }
            await focus.update(filter.mode?.mode)
        }
    }

    func stop() { publish(false) }

    private func observeConnection() {
        withObservationTracking {
            publish(session.phase.isOnline)
        } onChange: { [weak self] in
            Task { @MainActor in self?.observeConnection() }
        }
    }

    private func publish(_ isConnected: Bool) {
        guard publisher.isConnected != isConnected else { return }
        publisher.publish(isConnected)
        ControlCenter.shared.reloadControls(ofKind: ControlState.kind)
    }
}
