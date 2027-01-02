import AppKit
import Domain
import MenuBarFeature
import Session

final class AppDelegate: NSObject, NSApplicationDelegate {
    let app: AppModel
    private var isQuitting = false

    override init() {
        do {
            app = try AppModel()
        } catch {
            NSAlert(error: error).runModal()
            exit(EXIT_FAILURE)
        }
        super.init()
    }

    func applicationDidFinishLaunching(_ notification: Notification) { app.start() }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows: Bool) -> Bool {
        app.showMain()
        return false
    }

    func applicationDockMenu(_ sender: NSApplication) -> NSMenu? {
        let menu = NSMenu()
        menu.autoenablesItems = false
        menu.addItem(StatusItemController.connectionItem(session: app.session))
        return menu
    }

    func applicationWillTerminate(_ notification: Notification) { app.automation.stop() }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard !isQuitting else { return .terminateLater }
        if app.presence.staysInMenuBar, AppPresence.isQuittingFromDock {
            app.retireToMenuBar()
            return .terminateCancel
        }
        guard app.session.isBusy else { return finishSession() ? .terminateNow : .terminateCancel }
        isQuitting = true
        Task {
            while app.session.isBusy { try? await Task.sleep(for: .milliseconds(100)) }
            isQuitting = false
            sender.reply(toApplicationShouldTerminate: finishSession())
        }
        return .terminateLater
    }

    private func finishSession() -> Bool {
        while true {
            do {
                try app.session.prepareForQuit()
                return true
            } catch {
                let alert = NSAlert()
                alert.alertStyle = .warning
                alert.messageText = String(localized: "Your network settings could not be restored.")
                alert.informativeText = (error as? ClientError)?.message ?? error.localizedDescription
                alert.addButton(withTitle: String(localized: "Try Again"))
                alert.addButton(withTitle: String(localized: "Cancel"))
                alert.addButton(withTitle: String(localized: "Quit Anyway"))
                switch alert.runModal() {
                case .alertFirstButtonReturn: continue
                case .alertThirdButtonReturn: return true
                default: return false
                }
            }
        }
    }
}
