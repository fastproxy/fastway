import DesignSystem
import Domain
import Session
import SwiftUI

struct TunnelHistorySheet: View {
    let session: SessionStore
    @State private var entries: [TunnelLogEntry] = []
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: Theme.Spacing.card) {
            VStack(alignment: .leading, spacing: 4) {
                Text(tr("TUN History")).font(.title2).fontWeight(.medium).accessibilityAddTraits(.isHeader)
                Text(tr("Up to 32 interruptions and recovery attempts, saved on this Mac."))
                    .font(.callout)
                    .foregroundStyle(Theme.Text.secondary)
            }
            Group {
                if entries.isEmpty {
                    EmptyState(symbol: "clock", title: tr("No TUN Events"))
                } else {
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 10) {
                            ForEach(entries) { entry in
                                TunnelLogRow(entry: entry)
                                if entry.id != entries.last?.id { Hairline() }
                            }
                        }
                        .padding(14)
                    }
                }
            }
            .frame(maxWidth: .infinity)
            .frame(height: 280)
            .tileSurface()
            HStack {
                Spacer()
                Button(tr("Done")) { dismiss() }.keyboardShortcut(.defaultAction).primaryAction()
            }
            .controlSize(.large)
        }
        .padding(Theme.Spacing.page)
        .frame(width: 520)
        .background(Theme.Background.elevated)
        .onChange(of: session.phase, initial: true) { entries = session.tunnelLog }
        .onChange(of: session.recoveryAttempt) { entries = session.tunnelLog }
    }
}

private struct TunnelLogRow: View {
    let entry: TunnelLogEntry

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                StatusLabel(entry.title, tone: tone)
                if let reason = entry.reason {
                    Text(reason).font(.callout).foregroundStyle(Theme.Text.secondary).fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 0)
            Text(entry.date.formatted(.dateTime.month().day().hour().minute().second()))
                .monospacedDigit()
                .foregroundStyle(Theme.Text.secondary)
        }
        .accessibilityElement(children: .combine)
    }

    private var tone: StatusTone {
        if case .recovered = entry.event { return .success }
        return entry.isProblem ? .warning : .inactive
    }
}
