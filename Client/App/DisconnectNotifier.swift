import Domain
import UserNotifications

struct DisconnectNotifier {
    func post(_ notice: SessionNotice) {
        let content = UNMutableNotificationContent()
        content.title = String(localized: "Fastway Disconnected")
        content.body = notice.message
        content.sound = .default
        let request = UNNotificationRequest(identifier: "disconnect", content: content, trigger: nil)
        Task { try? await UNUserNotificationCenter.current().add(request) }
    }
}
