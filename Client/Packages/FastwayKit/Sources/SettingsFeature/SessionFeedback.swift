import DesignSystem
import Domain
import Foundation
public import Session
public import SwiftUI

public struct SessionFeedback: View {
    private let session: SessionStore
    private let showsConnectionAlerts: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.appearsActive) private var appearsActive

    public init(session: SessionStore, showsConnectionAlerts: Bool) {
        self.session = session
        self.showsConnectionAlerts = showsConnectionAlerts
    }

    public var body: some View {
        let providers = session.refreshingProviders.sorted()
        let result = session.operationNotice
        let items = [
            connectionItem(needsProfile: !session.hasProfile && session.phase == .disconnected),
            operationItem(providers: providers, result: result)
        ].compactMap(\.self)
        VStack(spacing: 8) {
            ForEach(items) { item in
                NoticeCapsule(
                    item.title, detail: item.detail, tone: item.tone, actionTitle: item.actionTitle, action: item.action,
                    detailsTitle: tr("Details"), dismissTitle: tr("Dismiss"), dismiss: item.dismiss
                )
                .transition(reduceMotion ? .opacity : .move(edge: .top).combined(with: .opacity))
            }
        }
        .padding(.top, items.isEmpty ? 0 : 8)
        .padding(.horizontal, Theme.Spacing.page)
        .animation(.easeOut(duration: 0.2), value: items.map(\.title))
        .onChange(of: items.map(\.title)) { previous, current in
            guard appearsActive else { return }
            for title in current where !previous.contains(title) { AccessibilityNotification.Announcement(title).post() }
        }
        .task(id: providers.isEmpty ? result : nil) {
            guard providers.isEmpty, let result, result.isSuccess else { return }
            try? await Task.sleep(for: .seconds(3))
            if !Task.isCancelled && session.operationNotice == result { session.dismissOperationNotice() }
        }
    }

    private func connectionItem(needsProfile: Bool) -> FeedbackItem? {
        if session.phase == .recoveringTunnel, showsConnectionAlerts {
            return FeedbackItem(
                slot: .connection, title: ConnectionPhase.recoveryWarning,
                detail: [session.recoveryProgress, session.recoveryFault?.message].compactMap(\.self).joined(separator: "\n"),
                tone: .processing
            )
        }
        guard let notice = session.notice, showsConnectionAlerts || session.phase.isOnline || needsProfile else { return nil }
        let canRetry = session.canToggleConnection && !session.phase.isOnline
        return FeedbackItem(
            slot: .connection, title: notice.message, detail: notice.technicalDetail, tone: .warning,
            actionTitle: canRetry ? session.connectionActionTitle : nil, action: { session.toggleConnection() },
            dismiss: session.phase == .needsRecovery || notice == .proxyOverridden ? nil : { session.dismissNotice() }
        )
    }

    private func operationItem(providers: [String], result: SessionNotice?) -> FeedbackItem? {
        if session.isImporting {
            return FeedbackItem(
                slot: .operation, title: tr("Checking configuration…"), tone: .processing,
                actionTitle: tr("Cancel Import"), action: { session.cancelImport() }
            )
        }
        if !providers.isEmpty {
            let names = providers.map(Subscription.title).formatted(.list(type: .and))
            return FeedbackItem(slot: .operation, title: tr("Refreshing \(names)…"), tone: .processing)
        }
        guard let result else { return nil }
        if case .refreshFailed(let name, _) = result {
            return FeedbackItem(
                slot: .operation,
                title: session.phase.isOnline ? tr("Refresh failed for \(Subscription.title(for: name)) · Still connected") : result.message,
                detail: result.technicalDetail, tone: .warning,
                actionTitle: session.canRefresh(provider: name) ? tr("Try Again") : nil,
                action: { session.refresh(provider: name) }, dismiss: session.dismissOperationNotice
            )
        }
        guard !result.isSuccess else {
            return FeedbackItem(slot: .operation, title: title(for: result), tone: .success)
        }
        return FeedbackItem(
            slot: .operation, title: result.message, detail: result.technicalDetail,
            tone: .error, dismiss: session.dismissOperationNotice
        )
    }

    private func title(for result: SessionNotice) -> String {
        if case .profileImported = result, let name = session.profileName { return tr("Imported \(name)") }
        return result.message
    }
}

private struct FeedbackItem: Identifiable {
    enum Slot { case connection, operation }

    let slot: Slot
    let title: String
    var detail: String?
    let tone: StatusTone
    var actionTitle: String?
    var action: () -> Void = {}
    var dismiss: (() -> Void)?

    var id: Slot { slot }
}
