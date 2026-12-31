import DesignSystem
import ServiceManagement
import Session
import SwiftUI
import UserNotifications

struct GeneralPane: View {
    @Bindable var preferences: Preferences
    @State private var opensAtLogin = SMAppService.mainApp.status == .enabled
    @State private var loginIssue: String?
    @State private var notificationIssue: String?
    @Environment(\.openURL) private var openURL

    var body: some View {
        SettingsGroup {
            SettingsRow(tr("Appearance")) {
                SegmentedTabs(
                    tr("Appearance"), selection: $preferences.appearance,
                    options: [(.system, tr("System")), (.light, tr("Light")), (.dark, tr("Dark"))]
                )
            }
        }
        RunModePicker(selection: $preferences.runMode)
        SettingsGroup(tr("Menu Bar")) {
            SettingsRow(tr("Show icon")) {
                SettingsToggle(title: tr("Show icon"), isOn: Binding(
                    get: { preferences.displaysMenuBarItem }, set: { preferences.showsMenuBarItem = $0 }
                ))
                .disabled(preferences.runMode == .menuBar)
                .help(preferences.runMode == .menuBar ? tr("Required while Fastway stays in the menu bar.") : "")
            }
            SettingsRow(tr("Show download speed")) {
                SettingsToggle(title: tr("Show download speed"), isOn: $preferences.showsMenuBarRate)
                    .disabled(!preferences.displaysMenuBarItem)
            }
        }
        SettingsGroup(tr("Startup and Notifications")) {
            SettingsRow(tr("Open at login"), detail: loginIssue) {
                SettingsToggle(title: tr("Open at login"), isOn: Binding(get: { opensAtLogin }, set: setLogin))
            }
            SettingsRow(tr("Notify on unexpected disconnects"), detail: notificationIssue) {
                HStack(spacing: 10) {
                    if notificationIssue != nil { Button(tr("Open System Settings"), action: openNotificationSettings) }
                    SettingsToggle(
                        title: tr("Notify on unexpected disconnects"),
                        isOn: Binding(get: { preferences.notifiesOnDisconnect }, set: setNotifications)
                    )
                }
            }
        }
        .onAppear { opensAtLogin = SMAppService.mainApp.status == .enabled }
    }

    private func setLogin(_ enabled: Bool) {
        do {
            if enabled { try SMAppService.mainApp.register() } else { try SMAppService.mainApp.unregister() }
            loginIssue = SMAppService.mainApp.status == .requiresApproval
                ? tr("Allow Fastway in System Settings > General > Login Items.") : nil
        } catch {
            loginIssue = tr("Couldn’t save. Move Fastway to Applications and retry.")
        }
        opensAtLogin = SMAppService.mainApp.status == .enabled
    }

    private func setNotifications(_ enabled: Bool) {
        guard enabled else {
            preferences.notifiesOnDisconnect = false
            notificationIssue = nil
            return
        }
        Task {
            let granted = (try? await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound])) ?? false
            preferences.notifiesOnDisconnect = granted
            notificationIssue = granted ? nil : tr("Notifications are off in System Settings.")
        }
    }

    private func openNotificationSettings() {
        guard let url = URL(string: "x-apple.systempreferences:com.apple.Notifications-Settings.extension") else { return }
        openURL(url)
    }
}
