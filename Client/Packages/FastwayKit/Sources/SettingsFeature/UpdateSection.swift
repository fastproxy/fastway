import DesignSystem
import Domain
import Foundation
import Session
import SwiftUI

struct UpdateSection: View {
    @Bindable var updates: UpdateStore
    let releases: URL
    @Environment(\.openURL) private var openURL

    var body: some View {
        SettingsGroup(tr("Software Update")) {
            SettingsRow(title, detail: detail) { action }
            SettingsRow(tr("Check for updates automatically"), detail: tr("Contacts github.com once a day.")) {
                SettingsToggle(title: tr("Check for updates automatically"), isOn: $updates.checksAutomatically)
                    .disabled(updates.version == nil)
            }
        }
    }

    private var title: String {
        if updates.status == .checking { return tr("Checking for updates…") }
        if let release = updates.available { return tr("Version \(release.version.description) is available") }
        return switch updates.status {
        case .failed: tr("Couldn’t check for updates")
        case .finished: tr("Fastway is up to date")
        case .idle, .checking: tr("Check for a new version")
        }
    }

    private var detail: String? {
        if case .failed(let error) = updates.status { return error.message }
        if updates.status != .checking, let release = updates.available {
            guard release.supports(ProcessInfo.processInfo.operatingSystemVersion) else {
                return tr("Requires macOS \(release.minimumSystemVersion) or later.")
            }
            guard let asset = release.downloadForThisMac else { return tr("No download is available for this Mac.") }
            return tr("\(asset.size.formatted(.byteCount(style: .file))) · Downloads in your browser")
        }
        return updates.lastChecked.map { tr("Last checked: \($0.formatted(date: .abbreviated, time: .shortened))") }
    }

    @ViewBuilder private var action: some View {
        if updates.status == .checking {
            ProgressView().controlSize(.small)
        } else if updates.status == .failed(.newerFormat) {
            Button(tr("Open GitHub")) { openURL(releases) }
        } else if let release = updates.available {
            HStack(spacing: 10) {
                Button(tr("Release Notes")) { openURL(release.notes) }
                if let asset = release.downloadForThisMac {
                    Button(tr("Download")) {
                        openURL(asset.url)
                        updates.muteForToday()
                    }
                    .primaryAction()
                }
            }
        } else {
            Button(tr("Check Now")) { updates.check() }
        }
    }
}
