import DesignSystem
import Domain
import Foundation
public import Session
public import SwiftUI

public struct SessionFeedback: View {
    private let session: SessionStore
    private let showsConnectionAlerts: Bool

    public init(session: SessionStore, showsConnectionAlerts: Bool) {
        self.session = session
        self.showsConnectionAlerts = showsConnectionAlerts
    }

    public var body: some View {
        let providers = session.refreshingProviders.sorted()
        let result = session.operationNotice
        let needsProfile = !session.hasProfile && session.phase == .disconnected
        VStack(alignment: .leading, spacing: 0) {
            if session.phase == .recoveringTunnel, showsConnectionAlerts {
                FeedbackRow(
                    title: [session.recoveryProgress, session.recoveryFault?.message].compactMap { $0 }.joined(separator: " · "),
                    note: ConnectionPhase.recoveryWarning, tone: .processing
                )
            } else if let notice = session.notice, showsConnectionAlerts || session.phase.isOnline || needsProfile {
                connectionRow(notice)
            }
            if session.isImporting {
                FeedbackRow(
                    title: tr("Checking configuration…"), tone: .processing,
                    actionTitle: tr("Cancel Import"), action: { session.cancelImport() }
                )
            } else if !providers.isEmpty {
                let names = providers.formatted(.list(type: .and))
                FeedbackRow(title: tr("Refreshing \(names)…"), tone: .processing)
            } else if let result {
                resultRow(result)
            }
        }
        .task(id: providers.isEmpty ? result : nil) {
            guard providers.isEmpty, let result, result.isSuccess else { return }
            try? await Task.sleep(for: .seconds(3))
            if !Task.isCancelled && session.operationNotice == result { session.dismissOperationNotice() }
        }
    }

    private func connectionRow(_ notice: SessionNotice) -> FeedbackRow {
        let canRetry = session.canToggleConnection && !session.phase.isOnline
        return FeedbackRow(
            title: notice.message, detail: notice.technicalDetail, tone: .warning,
            actionTitle: canRetry ? session.connectionActionTitle : nil, action: { session.toggleConnection() },
            dismiss: canRetry ? nil : { session.dismissNotice() }
        )
    }

    private func resultRow(_ result: SessionNotice) -> FeedbackRow {
        if case .refreshFailed(let name, _) = result {
            return FeedbackRow(
                title: session.phase.isOnline ? tr("Refresh failed for \(name) · Still connected") : result.message,
                detail: result.technicalDetail, tone: .warning,
                actionTitle: session.canRefresh(provider: name) ? tr("Try Again") : nil,
                action: { session.refresh(provider: name) }, dismiss: session.dismissOperationNotice
            )
        }
        return FeedbackRow(
            title: title(for: result), detail: result.technicalDetail,
            tone: result.isSuccess ? .success : .error, dismiss: session.dismissOperationNotice
        )
    }

    private func title(for result: SessionNotice) -> String {
        if case .profileImported = result, let name = session.profileName { return tr("Imported \(name)") }
        return result.message
    }
}

private struct FeedbackRow: View {
    let title: String
    var note: String?
    var detail: String?
    let tone: StatusTone
    var actionTitle: String?
    var action: () -> Void = {}
    var dismiss: (() -> Void)?

    var body: some View {
        HStack(spacing: 10) {
            if tone == .processing {
                ProgressView().controlSize(.small).accessibilityHidden(true)
            } else {
                Image(systemName: tone.symbol).foregroundStyle(tone.color).accessibilityHidden(true)
            }
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .lineLimit(3).truncationMode(.middle)
                    .fixedSize(horizontal: false, vertical: true)
                    .help(title)
                if let note {
                    Text(note).font(.callout).foregroundStyle(Theme.Status.warning).fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 0)
            if let detail { DetailButton(tr("Details"), detail: detail) }
            if let actionTitle { Button(actionTitle, action: action).fixedSize() }
            if let dismiss { IconButton(tr("Dismiss"), symbol: "xmark", action: dismiss) }
        }
        .accessibilityElement(children: .contain)
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .frame(minHeight: 36)
        .background(Theme.Stage.tile, in: .rect(cornerRadius: Theme.Radius.control))
        .overlay { RoundedRectangle(cornerRadius: Theme.Radius.control).strokeBorder(Theme.separator, lineWidth: 1) }
        .padding(.top, 8)
    }
}
