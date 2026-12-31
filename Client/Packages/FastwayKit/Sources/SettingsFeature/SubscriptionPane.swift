import DesignSystem
import Domain
import LocalAuthentication
import Session
import SwiftUI

struct SubscriptionPane: View {
    let session: SessionStore
    @State private var selected: String?
    @State private var revealed: String?
    @State private var isImporting = false
    @State private var candidate: URL?
    @State private var editor: SubscriptionEditor?

    var body: some View {
        VStack(alignment: .leading, spacing: Theme.Spacing.card) {
            if let profile = session.profileName {
                if let usage = provider?.usage, usage.total > 0 { UsageHeadline(usage: usage) }
                SettingsGroup {
                    HStack(spacing: 16) {
                        Text(profile).lineLimit(1).truncationMode(.middle).help(profile)
                        Spacer(minLength: 0)
                        importButton
                    }
                }
                if !session.usesStandbyProfile { subscriptionGroup }
            } else {
                EmptyState(symbol: "doc.badge.plus", title: tr("No Configuration")) {
                    HStack(spacing: 10) {
                        editButton.primaryAction()
                        importButton
                    }
                    .controlSize(.large)
                }
                .containerRelativeFrame(.vertical) { height, _ in
                    max(0, height - 2 * Theme.Spacing.card)
                }
            }
        }
        .importsProfile(isPresented: $isImporting, candidate: $candidate, session: session)
        .sheet(item: $editor) { SubscriptionSheet(session: session, editor: $0) }
        .onDisappear { editor = nil }
    }

    private var importButton: some View {
        Button(tr("Import Configuration…")) { isImporting = true }
            .fixedSize()
            .disabled(!session.canEditProfile)
            .help(profileLockReason ?? importHelp)
    }

    private var editButton: some View {
        Button(subscription == nil ? tr("Add Subscription…") : tr("Edit…")) {
            editor = SubscriptionEditor(subscription: subscription, minutes: session.defaultRefreshMinutes)
        }
        .fixedSize()
        .disabled(!session.canEditProfile)
        .help(profileLockReason ?? tr("Subscription address and refresh interval"))
    }

    private var names: [String] {
        let saved = session.subscriptions.map(\.name)
        return saved + session.catalog.providers.map(\.name).filter { !saved.contains($0) }
    }

    private var name: String? { selected.flatMap { names.contains($0) ? $0 : nil } ?? names.first }
    private var subscription: Subscription? { session.subscriptions.first { $0.name == name } }
    private var provider: ProviderStatus? { session.catalog.providers.first { $0.name == name } }

    private var profileLockReason: String? {
        if session.phase == .needsRecovery { return tr("Restore the system proxy first.") }
        if session.isEditingProfile { return tr("Saving…") }
        if session.phase.isChanging { return session.phase.title }
        return session.phase.isOnline ? tr("Disconnect to edit this configuration.") : nil
    }

    private var importHelp: String {
        if session.usesStandbyProfile { return tr("Replace the cached subscription with a YAML or JSON configuration.") }
        return session.hasProfile ? tr("Replace the current configuration with a YAML or JSON file.") : tr("Import a YAML or JSON file.")
    }

    @ViewBuilder private var subscriptionGroup: some View {
        SettingsGroup {
            HStack(spacing: 10) {
                Text(tr("Source")).fixedSize()
                Spacer(minLength: 0)
                if names.count > 1 {
                    Picker(tr("Source"), selection: Binding(get: { name ?? "" }, set: { selected = $0; revealed = nil })) {
                        ForEach(names, id: \.self) { Text($0).tag($0) }
                    }
                    .labelsHidden()
                    .lineLimit(1)
                    .frame(maxWidth: 240)
                    .help(name ?? "")
                } else {
                    Text(name ?? tr("None")).foregroundStyle(Theme.Text.secondary)
                        .lineLimit(1).truncationMode(.middle).help(name ?? "")
                }
                editButton
            }
            if let subscription {
                AddressRow(subscription: subscription, revealed: $revealed)
                FactRow(tr("Refreshes Automatically"), value: tr("Every \(provider?.refreshMinutes ?? subscription.refreshMinutes) minutes"))
            }
            if let name {
                HStack(spacing: 10) {
                    if let provider, provider.nodeCount > 0 {
                        StatusLabel(loaded(provider), tone: .success)
                    } else {
                        StatusLabel(tr("No nodes loaded"), tone: .inactive)
                    }
                    Spacer(minLength: 0)
                    if session.refreshingProviders.contains(name) {
                        ProgressView().controlSize(.small).accessibilityLabel(tr("Refreshing"))
                    }
                    Button(tr("Refresh Now")) { session.refresh(provider: name) }.disabled(!session.canRefresh(provider: name))
                }
            }
        }
        .onDisappear { revealed = nil }
    }

    private func loaded(_ provider: ProviderStatus) -> String {
        provider.skippedCount == 0
            ? tr("\(provider.nodeCount) nodes loaded") : tr("\(provider.nodeCount) nodes loaded, \(provider.skippedCount) skipped")
    }
}

private struct UsageHeadline: View {
    let usage: SubscriptionUsage

    var body: some View {
        let remaining = ScaledQuantity.bytes(usage.remaining)
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                DisplayNumber(remaining.value, size: 52)
                Text(remaining.unit).font(.display(16)).foregroundStyle(Theme.Text.secondary)
                Text(tr("left")).foregroundStyle(Theme.Text.secondary)
                Spacer(minLength: 0)
                if let expires = usage.expires {
                    let date = expires.formatted(date: .long, time: .omitted)
                    Text(expires < .now ? tr("Expired \(date)") : tr("Expires \(date)")).foregroundStyle(Theme.Text.secondary)
                }
            }
            Meter(value: usage.remainingFraction, height: 12)
                .accessibilityLabel(tr("Data left out of \(ScaledQuantity.bytes(usage.total).text)"))
            Text(tr("Used \(ScaledQuantity.bytes(usage.used).text) of \(ScaledQuantity.bytes(usage.total).text)"))
                .font(.callout)
                .monospacedDigit()
                .foregroundStyle(Theme.Text.secondary)
        }
        .padding(.horizontal, 14)
    }
}

private struct AddressRow: View {
    let subscription: Subscription
    @Binding var revealed: String?

    var body: some View {
        HStack(spacing: 8) {
            Text(tr("Address"))
            Spacer(minLength: 0)
            if isRevealed {
                Text(subscription.address)
                    .foregroundStyle(Theme.Text.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .textSelection(.enabled)
                    .privacySensitive()
            } else {
                Text(verbatim: "••••••••••••••••").foregroundStyle(Theme.Text.secondary).accessibilityLabel(tr("Hidden"))
            }
            IconButton(isRevealed ? tr("Hide Address") : tr("Show Address"), symbol: isRevealed ? "eye.slash" : "eye", action: toggle)
                .padding(.trailing, -3)
        }
    }

    private var isRevealed: Bool { revealed == subscription.name }

    private func toggle() {
        if isRevealed {
            revealed = nil
            return
        }
        Task {
            let context = LAContext()
            let reason = tr("show your subscription address")
            if (try? await context.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: reason)) == true {
                revealed = subscription.name
            }
        }
    }
}
