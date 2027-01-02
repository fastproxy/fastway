import DesignSystem
public import Domain
public import Session
public import SwiftUI

public struct SubscriptionEditor: Identifiable {
    public let id = UUID()
    let subscription: Subscription?
    let minutes: Int

    public init(subscription: Subscription? = nil, minutes: Int) {
        self.subscription = subscription
        self.minutes = subscription?.refreshMinutes ?? minutes
    }
}

public struct SubscriptionSheet: View {
    private enum Problem: Equatable {
        case address, minutes, saving(ClientError)
    }

    private let session: SessionStore
    private let editor: SubscriptionEditor
    private let onSave: (String) -> Void
    @State private var address = ""
    @State private var minutes: String
    @State private var problem: Problem?
    @State private var isSaving = false
    @State private var confirmingReplacement = false
    @Environment(\.dismiss) private var dismiss

    public init(session: SessionStore, editor: SubscriptionEditor, onSave: @escaping (String) -> Void = { _ in }) {
        self.session = session
        self.editor = editor
        self.onSave = onSave
        _minutes = State(initialValue: String(editor.minutes))
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: Theme.Spacing.card) {
            Text(editor.subscription == nil ? tr("Add Subscription") : tr("Edit \(Subscription.title(for: editor.subscription?.name ?? ""))"))
                .font(.title2)
                .fontWeight(.medium)
                .lineLimit(1)
                .accessibilityAddTraits(.isHeader)
            if editor.subscription == nil, let group = session.subscriptions.first?.addGroup {
                Text(tr("The new subscription will join “\(group)”. Existing subscriptions and saved nodes will stay in place."))
                    .font(.callout).foregroundColor(Theme.Text.secondary).fixedSize(horizontal: false, vertical: true)
            }
            VStack(alignment: .leading, spacing: 6) {
                Text(tr("Subscription Address"))
                SecureField(editor.subscription == nil ? "https://" : tr("Keep current address"), text: $address)
                    .textFieldStyle(RoundedBorderTextFieldStyle())
                    .accessibilityLabel(tr("Subscription Address"))
                    .help(editor.subscription == nil ? tr("HTTP or HTTPS URL") : tr("Leave blank to keep the current address."))
                if problem == .address { message(tr("Invalid HTTP or HTTPS URL.")) }
            }
            .disabled(isSaving)
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 8) {
                    Text(tr("Refresh every"))
                    TextField(tr("Minutes"), text: $minutes)
                        .labelsHidden()
                        .textFieldStyle(RoundedBorderTextFieldStyle())
                        .multilineTextAlignment(.trailing)
                        .font(.system(.body, design: .monospaced))
                        .frame(width: 60)
                        .help(tr("1–1440 minutes"))
                    Text(tr("minutes"))
                }
                if problem == .minutes { message(tr("Enter 1–1440 minutes.")) }
            }
            .disabled(isSaving)
            if case .saving(let error) = problem { message(error.message) }
            HStack(spacing: 10) {
                Spacer()
                if isSaving { ProgressView().controlSize(.small) }
                Button(tr("Cancel")) { dismiss() }.keyboardShortcut(.cancelAction).disabled(isSaving)
                Button(isSaving ? tr("Saving…") : tr("Save")) { save() }
                    .keyboardShortcut(.defaultAction)
                    .primaryAction()
                    .disabled(isSaving || !canSave)
            }
        }
        .padding(Theme.Spacing.page)
        .frame(width: 460)
        .background(Theme.Background.elevated)
        .onChange(of: address) { problem = nil }
        .onChange(of: minutes) { problem = nil }
        .alert(isPresented: $confirmingReplacement) {
            Alert(
                title: Text(tr("Replace “\(Subscription.title(for: editor.subscription?.name ?? ""))”?")),
                message: Text(tr("Replacing the address clears saved nodes for all groups. Add a subscription to keep them.")),
                primaryButton: .cancel(Text(tr("Cancel"))),
                secondaryButton: .destructive(Text(tr("Replace"))) { save(confirmingPinReset: true) }
            )
        }
    }

    private var trimmed: String { address.trimmingCharacters(in: .whitespacesAndNewlines) }

    private var canSave: Bool {
        guard let source = editor.subscription else { return session.canAddSubscription }
        return session.canEditProfile && !session.usesStandbyProfile && session.subscriptions.contains(source)
            && ((!trimmed.isEmpty && trimmed != source.address) || Int(minutes) != source.refreshMinutes)
    }

    private func message(_ text: String) -> some View {
        StatusLabel(text, tone: .error).font(.callout).fixedSize(horizontal: false, vertical: true)
    }

    private func save(confirmingPinReset: Bool = false) {
        guard canSave else { return }
        let url = trimmed
        guard (url.isEmpty && editor.subscription != nil) || Subscription.isValid(address: url) else {
            problem = .address
            return
        }
        guard let interval = Int(minutes), Subscription.refreshRange.contains(interval) else {
            problem = .minutes
            return
        }
        guard !session.subscriptions.contains(where: { $0.name != editor.subscription?.name && $0.address == url }) else {
            problem = .saving(.subscriptionExists)
            return
        }
        let change: SubscriptionChange
        if let source = editor.subscription {
            let replacement = url.isEmpty || url == source.address ? nil : url
            if replacement != nil && session.hasRememberedSelections && !confirmingPinReset {
                confirmingReplacement = true
                return
            }
            change = .update(source, address: replacement, minutes: interval)
        } else {
            change = .add(address: url, minutes: interval)
        }
        let previous = Set(session.subscriptions.map(\.name))
        guard let task = session.changeSubscription(change, confirmingPinReset: confirmingPinReset) else { return }
        problem = nil
        isSaving = true
        Task {
            let failure = await task.value
            isSaving = false
            if let failure {
                problem = .saving(failure)
                return
            }
            if let name = editor.subscription?.name ?? session.subscriptions.first(where: { !previous.contains($0.name) })?.name {
                onSave(name)
            }
            dismiss()
        }
    }
}
