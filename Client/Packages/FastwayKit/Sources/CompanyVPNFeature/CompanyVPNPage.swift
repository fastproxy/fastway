import DesignSystem
import Domain
import Foundation
public import Session
public import SwiftUI
import UniformTypeIdentifiers

public struct CompanyVPNPage: View {
    private let session: SessionStore
    @Environment(\.scenePhase) private var scenePhase
    @State private var keyPassword = ""
    @State private var password = ""
    @State private var choosingCA = false
    @State private var choosingFile = false
    @State private var confirmingRemoval = false
    @State private var issue: CompanyVPNIssue?
    @State private var confirmation: String?

    public init(session: SessionStore) { self.session = session }

    public var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Theme.Spacing.card) {
                HStack {
                    Text("OpenConnect · Cisco AnyConnect SSL VPN")
                    Spacer()
                    Text(session.phase.isOnline ? tr("Connected via") : tr("Selected method"))
                    Text(session.transport.title).fontWeight(.medium)
                }
                .foregroundColor(Theme.Text.secondary)
                login
                settings
            }
            .padding(Theme.Spacing.page)
        }
        .navigationTitle(tr("Company VPN"))
        .onDisappear(perform: clearPasswords)
        .onChange(of: scenePhase) { _, phase in
            if phase != .active { clearPasswords() }
        }
        .onChange(of: session.canConnectCompanyVPN) { _, enabled in
            if !enabled { clearPasswords() }
        }
        .onChange(of: session.phase) { _, _ in
            clearPasswords()
            issue = nil
            confirmation = nil
        }
        .fileImporter(isPresented: $choosingFile, allowedContentTypes: fileTypes) { result in
            guard session.canEditProfile else { return }
            switch result {
            case .success(let url):
                field(choosingCA ? \.ca : \.certificate).wrappedValue = url.path
            case .failure: issue = .certificates
            }
        }
        .alert(isPresented: $confirmingRemoval) {
            Alert(title: Text(tr("Remove Company VPN settings?")),
                  message: Text(tr("Company destinations will follow normal routing rules. Certificate files will stay in place.")),
                  primaryButton: .cancel(Text(tr("Cancel"))),
                  secondaryButton: .destructive(Text(tr("Remove Settings"))) { save(nil) })
        }
    }

    private var fileTypes: [UTType] {
        (choosingCA ? ["pem", "crt", "cer"] : ["p12", "pfx"]).compactMap { UTType(filenameExtension: $0) }
    }

    private var edited: Bool { session.companyVPNDraft != CompanyVPNDraft(session.companyVPNSettings) }

    private var login: some View {
        Tile {
            VStack(alignment: .leading, spacing: 14) {
                HStack(spacing: 14) {
                    Image(systemName: "lock.shield").font(.title).foregroundColor(statusColor).accessibilityHidden(true)
                    VStack(alignment: .leading, spacing: 4) {
                        Text(statusTitle).font(.headline).accessibilityAddTraits(.isHeader)
                        Text(hint).font(.callout).foregroundColor(Theme.Text.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    Spacer(minLength: 0)
                    Button(actionTitle, action: performAction)
                        .primaryAction()
                        .fixedSize()
                        .disabled(!actionEnabled)
                }
                HStack(spacing: 16) {
                    secureField(tr("Certificate password"), text: $keyPassword)
                    secureField(tr("Account password"), text: $password)
                }
                .disabled(!session.canConnectCompanyVPN)
                if let issue, session.phase == .connected {
                    Text(issue.message).foregroundColor(Theme.Status.warning)
                }
            }
        }
    }

    private func secureField(_ title: String, text: Binding<String>) -> some View {
        HStack {
            Text(title).fixedSize()
            SecureField(tr("This session only"), text: text, onCommit: {
                if session.canConnectCompanyVPN { performAction() }
            })
            .textFieldStyle(RoundedBorderTextFieldStyle())
            .accessibility(label: Text(title))
        }
    }

    private var settings: some View {
        Tile {
            VStack(alignment: .leading, spacing: 12) {
                HStack {
                    Text(tr("Local Settings")).font(.headline).accessibilityAddTraits(.isHeader)
                    Spacer()
                    Button(tr("Remove Settings…")) { confirmingRemoval = true }
                        .disabled(session.companyVPNSettings == nil && !session.companyVPNUnreadable)
                    Button(tr("Save Settings")) { save(session.companyVPNDraft.settings) }
                        .keyboardShortcut("s", modifiers: .command)
                }
                .disabled(!session.canEditProfile)
                Hairline()
                VStack(spacing: 10) {
                    row(tr("VPN gateway"), \.gateway, "https://vpn.example.com")
                    row(tr("Username"), \.username, tr("Optional"))
                    row(tr("Authentication group"), \.group, tr("Optional"))
                    row(tr("CA certificate"), \.ca, tr("PEM certificate"))
                    row(tr("Client certificate"), \.certificate, tr("P12 or PFX file"))
                    row(tr("Company destinations"), \.targets, "corp.example.com, 10.42.0.0/16")
                }
                .disabled(!session.canEditProfile)
                VStack(alignment: .leading, spacing: 4) {
                    Text(tr("Separate domain suffixes and IPv4 networks with commas. Fastway blocks matching requests it receives while Company VPN is disconnected."))
                    Text(tr("Disconnect Fastway to edit. Certificates stay in place. Passwords are never saved."))
                }
                .fixedSize(horizontal: false, vertical: true)
                .font(.callout)
                .foregroundColor(Theme.Text.secondary)
                if let issue, session.phase != .connected {
                    Text(issue.message).foregroundColor(Theme.Status.warning)
                } else if let confirmation {
                    Text(confirmation).foregroundColor(Theme.Status.success)
                }
            }
        }
    }

    private func row(_ title: String, _ path: WritableKeyPath<CompanyVPNDraft, String>, _ example: String) -> some View {
        HStack(spacing: 12) {
            Text(title).frame(width: 158, alignment: .leading)
            TextField(example, text: field(path))
                .textFieldStyle(RoundedBorderTextFieldStyle())
                .accessibility(label: Text(title))
            if path == \.ca || path == \.certificate {
                Button(tr("Choose…")) {
                    choosingCA = path == \.ca
                    choosingFile = true
                }
                .accessibility(label: Text(path == \.ca ? tr("Choose CA certificate") : tr("Choose client certificate")))
            }
        }
    }

    private func field(_ path: WritableKeyPath<CompanyVPNDraft, String>) -> Binding<String> {
        Binding(get: { session.companyVPNDraft[keyPath: path] }, set: { value in
            guard session.canEditProfile else { return }
            session.companyVPNDraft[keyPath: path] = value
            issue = nil
            confirmation = nil
        })
    }

    private var statusTitle: String {
        if session.phase.isChanging || session.phase == .needsRecovery { return session.connectionTitle }
        if edited { return tr("Unsaved changes") }
        if session.companyVPNUnreadable { return tr("Settings unavailable") }
        if session.companyVPNSettings == nil { return tr("Not configured") }
        if session.phase == .disconnected { return tr("Fastway disconnected") }
        if !session.companyVPNActive && !session.canConnectCompanyVPN { return tr("Connection unavailable") }
        return session.companyVPNStatus.displayTitle
    }

    private var statusColor: Color {
        if edited || session.companyVPNUnreadable { return Theme.Status.warning }
        guard session.phase == .connected else { return Theme.Text.secondary }
        switch session.companyVPNStatus {
        case .connected: return Theme.Status.success
        case .connecting, .stopping: return Theme.Status.processing
        case .disconnected: return Theme.Text.secondary
        default: return Theme.Status.warning
        }
    }

    private var hint: String {
        if session.phase.isChanging { return tr("Wait for Fastway to finish.") }
        if session.phase == .needsRecovery { return session.notice?.message ?? session.connectionActionTitle }
        if session.companyVPNUnreadable { return CompanyVPNIssue.unreadable.message }
        if session.companyVPNSettings == nil || edited {
            return session.phase.isOnline ? tr("Disconnect Fastway to edit Company VPN settings.")
                : tr("Enter a gateway, certificates and company destinations, then save.")
        }
        if session.phase == .disconnected {
            if let notice = session.notice, !notice.isSuccess { return notice.message }
            return session.hasProfile ? tr("Connect Fastway first, then sign in to Company VPN manually.")
                : tr("Import a proxy configuration first.")
        }
        if !session.companyVPNActive && !session.canConnectCompanyVPN { return CompanyVPNIssue.unavailable.message }
        return session.companyVPNStatus.hint
    }

    private var actionTitle: String {
        if session.phase == .needsRecovery { return session.connectionActionTitle }
        if session.phase == .disconnected, session.companyVPNSettings != nil, !edited {
            return session.transport == .tunnel ? tr("Connect TUN") : tr("Connect System Proxy")
        }
        switch session.companyVPNStatus {
        case .connecting: return tr("Cancel Connection")
        case .connected, .connectedNoDNS: return tr("Disconnect Company VPN")
        case .stopping: return tr("Disconnecting…")
        default: return tr("Connect Company VPN")
        }
    }

    private var actionEnabled: Bool {
        switch session.phase {
        case .needsRecovery: return session.canToggleConnection
        case .disconnected: return !edited && session.companyVPNSettings != nil && session.canToggleConnection
        case .connected: return session.canConnectCompanyVPN || (session.companyVPNActive && session.companyVPNStatus != .stopping)
        default: return false
        }
    }

    private func performAction() {
        guard actionEnabled else { return }
        defer { clearPasswords() }
        issue = nil
        do {
            if session.phase != .connected {
                session.toggleConnection()
            } else if session.companyVPNActive {
                try session.disconnectCompanyVPN()
            } else {
                try session.connectCompanyVPN(keyPassword: keyPassword, password: password)
            }
        } catch {
            issue = error as? CompanyVPNIssue ?? .command
        }
    }

    private func clearPasswords() {
        keyPassword = ""
        password = ""
    }

    private func save(_ settings: CompanyVPNSettings?) {
        do {
            try session.saveCompanyVPN(settings)
            issue = nil
            confirmation = settings == nil ? tr("Settings removed") : tr("Settings saved")
        } catch {
            confirmation = nil
            issue = error as? CompanyVPNIssue ?? .writing
        }
    }
}
