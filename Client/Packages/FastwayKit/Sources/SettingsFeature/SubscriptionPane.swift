import AppKit
import DesignSystem
import Domain
import LocalAuthentication
import Session
import SwiftUI

struct SubscriptionPane: View {
    let session: SessionStore
    @State private var selected: String?
    @State private var isImporting = false
    @State private var candidate: URL?
    @State private var editor: SubscriptionEditor?
    @State private var removal: Subscription?

    var body: some View {
        VStack(alignment: .leading, spacing: Theme.Spacing.card) {
            if let profile = session.profileName {
                if let usage = provider?.usage, !session.usesStandbyProfile {
                    UsageHeadline(usage: usage)
                }
                SettingsGroup {
                    HStack(spacing: 16) {
                        Text(profile).lineLimit(1).truncationMode(.middle).help(profile)
                        Spacer(minLength: 0)
                        importButton
                    }
                    if let until = session.catalog.standbyUntil {
                        FactRow(tr("Standby until"), value: DateFormatter.localizedString(from: until, dateStyle: .medium, timeStyle: .short))
                        hint(tr("This configuration uses cached nodes. Import another configuration to change subscriptions."))
                    } else if session.subscriptions.first?.addGroup == nil {
                        hint(tr("To add a subscription to this configuration, specify its group in YAML."))
                    }
                }
                if !session.usesStandbyProfile, let name {
                    subscriptionGroup(name)
                    if let policy = subscription?.autoPolicy { policyGroup(policy) }
                }
            } else {
                EmptyState(symbol: "doc.badge.plus", title: tr("No Configuration")) {
                    HStack(spacing: 10) {
                        addButton.primaryAction()
                        importButton
                    }
                }
                .frame(minHeight: 300)
            }
        }
        .importsProfile(isPresented: $isImporting, candidate: $candidate, session: session)
        .sheet(item: $editor) { editor in
            SubscriptionSheet(session: session, editor: editor) { selected = $0 }
        }
        .alert(item: $removal) { source in
            Alert(
                title: Text(tr("Remove “\(Subscription.title(for: source.name))”?")),
                message: Text(tr("Fastway will stop refreshing this subscription and using its nodes. Other subscriptions will stay in place.")),
                primaryButton: .cancel(Text(tr("Cancel"))),
                secondaryButton: .destructive(Text(tr("Remove Subscription"))) {
                    session.changeSubscription(.remove(source))
                }
            )
        }
        .onDisappear { editor = nil }
    }

    private var importButton: some View {
        Button(tr("Import Configuration…")) { isImporting = true }
            .fixedSize()
            .disabled(!session.canEditProfile)
            .help(profileLockReason ?? importHelp)
    }

    private var addButton: some View {
        Button(tr("Add Subscription…")) {
            editor = SubscriptionEditor(minutes: session.defaultRefreshMinutes)
        }
        .fixedSize()
        .disabled(!session.canAddSubscription)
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
        if session.authorization == .waiting { return tr("Waiting for authorization…") }
        if session.phase.isChanging { return session.phase.title }
        return session.phase.isOnline ? tr("Disconnect to edit this configuration.") : nil
    }

    private var importHelp: String {
        if session.usesStandbyProfile { return tr("Replace the cached subscription with a YAML or JSON configuration.") }
        return session.hasProfile ? tr("Replace the current configuration with a YAML or JSON file.") : tr("Import a YAML or JSON file.")
    }

    private func subscriptionGroup(_ name: String) -> some View {
        SettingsGroup {
            HStack(spacing: 10) {
                Text(tr("Source")).fixedSize()
                Spacer(minLength: 0)
                if names.count > 1 {
                    Picker(tr("Source"), selection: Binding(get: { name }, set: { selected = $0 })) {
                        ForEach(names, id: \.self) { Text(Subscription.title(for: $0)).tag($0) }
                    }
                    .labelsHidden()
                    .lineLimit(1)
                    .frame(maxWidth: 240)
                    .disabled(session.isEditingProfile)
                    .help(Subscription.title(for: name))
                } else {
                    let title = Subscription.title(for: name)
                    Text(title).foregroundColor(Theme.Text.secondary)
                        .lineLimit(1).truncationMode(.middle).help(title)
                }
                if let subscription {
                    Button(tr("Edit…")) {
                        editor = SubscriptionEditor(subscription: subscription, minutes: session.defaultRefreshMinutes)
                    }
                    .fixedSize()
                    .disabled(!session.canEditProfile)
                    .help(profileLockReason ?? tr("Subscription address and refresh interval"))
                }
            }
            if let subscription {
                AddressRow(subscription: subscription)
                    .id(subscription.name)
                    .id(session.phase.isChanging)
                FactRow(tr("Refreshes Automatically"), value: tr("Every \(provider?.refreshMinutes ?? subscription.refreshMinutes) minutes"))
            }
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
            if subscription?.canRemove == true || session.subscriptions.first?.addGroup != nil {
                HStack {
                    if let subscription, subscription.canRemove {
                        Button(tr("Remove Subscription…")) { removal = subscription }
                            .disabled(!session.canRemoveSubscription(subscription))
                    }
                    Spacer(minLength: 0)
                    if session.subscriptions.first?.addGroup != nil { addButton }
                }
                if let profileLockReason {
                    hint(profileLockReason)
                } else if subscription?.canRemove == true && session.hasRememberedSelections {
                    hint(tr("Clear saved nodes before removing a subscription."))
                }
            }
        }
    }

    private func policyGroup(_ policy: SubscriptionPolicy) -> some View {
        SettingsGroup {
            SettingsRow(tr("Routing Policy")) {
                SegmentedTabs(tr("Routing Policy"), selection: Binding(
                    get: { policy },
                    set: { session.changeSubscription(.policy($0)) }
                ), options: [(.urlTest, tr("Speed Test")), (.adaptive, tr("Adaptive"))])
                .disabled(!session.canEditProfile)
            }
            hint(tr("Applies to all subscriptions. Adaptive tries one node per connection and skips failed nodes. Speed Test can try up to three nodes at once."))
        }
    }

    private func hint(_ text: String) -> some View {
        Text(text).font(.callout).foregroundColor(Theme.Text.secondary).fixedSize(horizontal: false, vertical: true)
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
                if usage.total > 0 {
                    DisplayNumber(remaining.value, size: 52)
                    Text(remaining.unit).font(.display(16)).foregroundColor(Theme.Text.secondary)
                    Text(tr("left")).foregroundColor(Theme.Text.secondary)
                } else if usage.used > 0 {
                    Text(tr("Used \(ScaledQuantity.bytes(usage.used).text)")).font(.body.monospacedDigit())
                }
                Spacer(minLength: 0)
                if let expires = usage.expires {
                    let date = DateFormatter.localizedString(from: expires, dateStyle: .long, timeStyle: .none)
                    Text(expires < Date() ? tr("Expired \(date)") : tr("Expires \(date)")).foregroundColor(Theme.Text.secondary)
                }
            }
            if usage.total > 0 {
                Meter(value: usage.remainingFraction, height: 12)
                    .accessibilityLabel(tr("Data left out of \(ScaledQuantity.bytes(usage.total).text)"))
                Text(tr("Used \(ScaledQuantity.bytes(usage.used).text) of \(ScaledQuantity.bytes(usage.total).text)"))
                    .font(.callout.monospacedDigit())
                    .foregroundColor(Theme.Text.secondary)
            }
        }
        .padding(.horizontal, 14)
    }
}

private struct AddressRow: View {
    let subscription: Subscription
    @State private var revealed: Subscription?
    @State private var authentication: LAContext?

    var body: some View {
        HStack(spacing: 8) {
            Text(tr("Address"))
            Spacer(minLength: 0)
            if isRevealed {
                address.textSelection(.enabled).privacySensitive()
            } else {
                Text(verbatim: "••••••••••••••••").foregroundColor(Theme.Text.secondary).accessibilityLabel(tr("Hidden"))
            }
            IconButton(isRevealed ? tr("Hide Address") : tr("Show Address"), symbol: isRevealed ? "eye.slash" : "eye", action: toggle)
                .padding(.trailing, -3)
                .disabled(authentication != nil)
        }
        .onChange(of: subscription) { _, _ in conceal() }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didResignActiveNotification)) { _ in revealed = nil }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didHideNotification)) { _ in conceal() }
        .onDisappear(perform: conceal)
    }

    private var isRevealed: Bool { revealed == subscription }

    private var address: some View {
        Text(verbatim: subscription.address).foregroundColor(Theme.Text.secondary).lineLimit(1).truncationMode(.middle)
    }

    private func conceal() {
        authentication?.invalidate()
        authentication = nil
        revealed = nil
    }

    private func toggle() {
        if isRevealed {
            conceal()
            return
        }
        let context = LAContext()
        authentication = context
        Task {
            let reason = tr("show your subscription address")
            let allowed = try? await context.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: reason)
            guard authentication === context else { return }
            authentication = nil
            if allowed == true, NSApp.isActive, !NSApp.isHidden { revealed = subscription }
        }
    }
}
