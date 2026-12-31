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
    private enum Field { case address, minutes }

    private enum Problem: Equatable {
        case address, minutes, saving(ClientError)
    }

    private let session: SessionStore
    private let editor: SubscriptionEditor
    @State private var address = ""
    @State private var minutes: String
    @State private var problem: Problem?
    @State private var isSaving = false
    @FocusState private var focus: Field?
    @Environment(\.dismiss) private var dismiss

    public init(session: SessionStore, editor: SubscriptionEditor) {
        self.session = session
        self.editor = editor
        _minutes = State(initialValue: String(editor.minutes))
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: Theme.Spacing.card) {
            Text(editor.subscription == nil ? tr("Add Subscription") : tr("Edit \(editor.subscription?.name ?? "")"))
                .font(.title2)
                .fontWeight(.medium)
                .lineLimit(1)
                .accessibilityAddTraits(.isHeader)
            VStack(alignment: .leading, spacing: 6) {
                Text(tr("Subscription Address"))
                TextField(tr("Subscription Address"), text: $address, prompt: addressPrompt)
                    .labelsHidden()
                    .textFieldStyle(.roundedBorder)
                    .controlSize(.large)
                    .textContentType(.URL)
                    .focused($focus, equals: .address)
                    .help(editor.subscription == nil ? tr("HTTP or HTTPS URL") : tr("Leave blank to keep the current address."))
                    .overlay {
                        if problem == .address {
                            RoundedRectangle(cornerRadius: Theme.Radius.control).stroke(Theme.Status.error, lineWidth: 1.5)
                        }
                    }
                if problem == .address {
                    message(tr("Invalid HTTP or HTTPS URL."))
                }
            }
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 8) {
                    Text(tr("Refresh every"))
                    TextField(tr("Minutes"), text: $minutes)
                        .labelsHidden()
                        .textFieldStyle(.roundedBorder)
                        .multilineTextAlignment(.trailing)
                        .monospacedDigit()
                        .frame(width: 60)
                        .focused($focus, equals: .minutes)
                        .help(tr("1–1440 minutes"))
                    Text(tr("minutes"))
                }
                if problem == .minutes { message(tr("Enter 1–1440 minutes.")) }
            }
            if case .saving(let error) = problem { message(error.message) }
            HStack(spacing: 10) {
                Spacer()
                if isSaving { ProgressView().controlSize(.small) }
                Button(tr("Cancel"), role: .cancel) { dismiss() }.keyboardShortcut(.cancelAction).disabled(isSaving)
                Button(isSaving ? tr("Saving…") : tr("Save"), action: save)
                    .keyboardShortcut(.defaultAction)
                    .primaryAction()
                    .disabled(isSaving)
            }
            .controlSize(.large)
        }
        .padding(Theme.Spacing.page)
        .frame(width: 460)
        .background(Theme.Background.elevated)
        .onAppear { focus = .address }
        .onChange(of: address) { if problem == .address { problem = nil } }
        .onChange(of: minutes) { if problem == .minutes { problem = nil } }
        .interactiveDismissDisabled(isSaving)
    }

    private var addressPrompt: Text {
        editor.subscription == nil ? Text(verbatim: "https://") : Text(tr("Keep current address"))
    }

    private func message(_ text: String) -> some View {
        StatusLabel(text, tone: .error).font(.callout).fixedSize(horizontal: false, vertical: true)
    }

    private func save() {
        let trimmed = address.trimmingCharacters(in: .whitespacesAndNewlines)
        let keepsAddress = trimmed.isEmpty && editor.subscription != nil
        guard keepsAddress || Subscription.isValid(address: trimmed) else {
            problem = .address
            focus = .address
            return
        }
        guard let interval = Int(minutes), Subscription.refreshRange.contains(interval) else {
            problem = .minutes
            focus = .minutes
            return
        }
        guard let task = session.saveSubscription(
            address: keepsAddress ? nil : trimmed, minutes: interval, provider: editor.subscription?.name
        ) else { return }
        problem = nil
        isSaving = true
        Task {
            let failure = await task.value
            isSaving = false
            if let failure { problem = .saving(failure) } else { dismiss() }
        }
    }
}
