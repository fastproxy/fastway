import AppKit
import DesignSystem
import Domain
public import Session
public import SwiftUI

public struct UpdateCard: View {
    private let updates: UpdateStore
    private let width: CGFloat
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var isShown = false

    public init(updates: UpdateStore, width: CGFloat) {
        self.updates = updates
        self.width = width
    }

    public var body: some View {
        ZStack(alignment: .bottomLeading) {
            if isShown, let release = updates.reminder, let asset = release.downloadForThisMac {
                UpdateStrip(version: release.version, download: asset.url, width: width) { updates.muteForToday() }
                    .transition(reduceMotion ? .opacity : .move(edge: .bottom).combined(with: .opacity))
            }
        }
        .animation(motion, value: isShown)
        .animation(motion, value: updates.reminder)
        .task {
            try? await Task.sleep(for: .seconds(1))
            isShown = true
        }
    }

    private var motion: Animation { reduceMotion ? .easeOut(duration: 0.2) : .smooth(duration: 0.4) }
}

private struct UpdateStrip: View {
    let version: AppVersion
    let download: URL
    let width: CGFloat
    let close: () -> Void
    @Environment(\.openURL) private var openURL
    @State private var isHovered = false

    var body: some View {
        HStack(spacing: 0) {
            Button {
                openURL(download)
                close()
            } label: {
                HStack(spacing: 10) {
                    Slash().fill(Theme.Inverse.accent).frame(width: 26 * Lean.ratio + 6, height: 26)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(isHovered ? tr("Download") : tr("New Version"))
                            .font(.callout)
                            .foregroundStyle(Theme.Inverse.secondary)
                        Text(version.description)
                            .fontWeight(.medium)
                            .monospacedDigit()
                            .minimumScaleFactor(0.85)
                            .foregroundStyle(Theme.Inverse.primary)
                    }
                    .lineLimit(1)
                }
                .padding(.leading, 12)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
                .contentShape(.rect)
            }
            .buttonStyle(.plain)
            .onHover { isHovered = $0 }
            .accessibilityLabel(tr("Download version \(version.description)"))
            CloseButton(action: close)
        }
        .frame(height: 52)
        .frame(width: width - 20)
        .background(Theme.Inverse.surface, in: .rect(cornerRadius: Theme.Radius.floating))
        .padding(10)
        .accessibilityElement(children: .contain)
        .onAppear { AccessibilityNotification.Announcement(tr("Version \(version.description) is available")).post() }
    }
}

private struct CloseButton: View {
    let action: () -> Void
    @State private var isHovered = false

    var body: some View {
        Button(action: action) {
            Image(systemName: "xmark")
                .font(.caption.weight(.medium))
                .foregroundStyle(isHovered ? Theme.Inverse.primary : Theme.Inverse.secondary)
                .frame(width: 32)
                .frame(maxHeight: .infinity)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .onHover { isHovered = $0 }
        .help(tr("Don’t remind me again today"))
        .accessibilityLabel(tr("Don’t remind me again today"))
    }
}

extension AppRelease {
    var downloadForThisMac: Asset? {
        supports(ProcessInfo.processInfo.operatingSystemVersion) ? asset(for: "arm64") : nil
    }
}
