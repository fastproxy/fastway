import AppKit
import Observation
import Session

final class AppPresence {
    private let preferences: Preferences
    private var retirement: Task<Void, Never>?

    init(preferences: Preferences) { self.preferences = preferences }

    func start() {
        for name in [NSWindow.willCloseNotification, NSWindow.didBecomeMainNotification] {
            Task { [weak self] in
                for await _ in NotificationCenter.default.notifications(named: name).map({ _ in () }) {
                    try? await Task.sleep(for: .milliseconds(50))
                    self?.refresh()
                }
            }
        }
        Task { [weak self] in
            for await _ in NotificationCenter.default.notifications(named: NSWindow.willBeginSheetNotification).map({ _ in () }) {
                self?.allowQuittingFromSheets()
            }
        }
        observe()
    }

    var staysInMenuBar: Bool { preferences.runMode == .menuBar }

    func prepareForWindow() {
        retirement?.cancel()
        setPolicy(.regular)
    }

    func retire() {
        retirement?.cancel()
        retirement = Task {
            if NSApp.isHidden { NSApp.unhideWithoutActivation() }
            for _ in 0..<20 where NSApp.isHidden { try? await Task.sleep(for: .milliseconds(10)) }
            for _ in 0..<20 where windows.contains(where: { $0.attachedSheet != nil }) {
                try? await Task.sleep(for: .milliseconds(50))
            }
            guard !Task.isCancelled else { return }
            for window in windows {
                while let sheet = window.attachedSheet { window.endSheet(sheet, returnCode: .cancel) }
                window.close()
            }
            refresh()
        }
    }

    static var isQuittingFromDock: Bool {
        guard let event = NSAppleEventManager.shared().currentAppleEvent,
              event.eventClass == AEEventClass(kCoreEventClass), event.eventID == AEEventID(kAEQuitApplication),
              let sender = event.attributeDescriptor(forKeyword: AEKeyword(keySenderPIDAttr))?.int32Value else { return false }
        return NSRunningApplication(processIdentifier: sender)?.bundleIdentifier == "com.apple.dock"
    }

    private var windows: [NSWindow] {
        NSApp.windows.filter { $0.isMiniaturized || ($0.canBecomeMain && $0.isVisible) }
    }

    private func observe() {
        withObservationTracking { _ = preferences.runMode } onChange: { [weak self] in
            Task { @MainActor in self?.observe() }
        }
        allowQuittingFromSheets()
        refresh()
    }

    private func allowQuittingFromSheets() {
        guard staysInMenuBar else { return }
        for window in NSApp.windows { window.attachedSheet?.preventsApplicationTerminationWhenModal = false }
    }

    private func refresh() {
        guard staysInMenuBar, windows.isEmpty else { return setPolicy(.regular) }
        guard !NSApp.isHidden else { return }
        setPolicy(.accessory)
    }

    private func setPolicy(_ policy: NSApplication.ActivationPolicy) {
        if NSApp.activationPolicy() != policy { NSApp.setActivationPolicy(policy) }
    }
}
