import DesignSystem
import Domain
public import Session
public import SwiftUI

public struct TunnelAuthorizationSheet: View {
    private let session: SessionStore
    @State private var shown: TunnelAuthorization

    public init(session: SessionStore) {
        self.session = session
        _shown = State(initialValue: session.authorization ?? .explaining)
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            switch shown {
            case .explaining: explanation
            case .waiting: waiting
            case .failed(let error): failure(error)
            }
        }
        .padding(Theme.Spacing.page)
        .frame(width: 440)
        .background(Theme.Background.elevated)
        .presentationPreventsAppTermination(false)
        .onChange(of: session.authorization) { _, next in
            guard let next else { return }
            shown = next
            if next == .waiting { AccessibilityNotification.Announcement(tr("Waiting for authorization…")).post() }
            if case .failed(let error) = next { AccessibilityNotification.Announcement(error.message).post() }
        }
    }

    private var offersSystemProxy: Bool { session.phase == .disconnected }

    @ViewBuilder private var explanation: some View {
        VStack(alignment: .leading, spacing: 6) {
            title(tr("TUN needs one-time authorization"))
            message(tr("TUN handles TCP, UDP, and DNS for this Mac. It needs a system service to be installed first."))
            VStack(alignment: .leading, spacing: 9) {
                fact(tr("Location")) {
                    Text(verbatim: "/Library/PrivilegedHelperTools/\ncom.aiomni.fastway.tun")
                        .font(.system(.callout, design: .monospaced))
                        .textSelection(.enabled)
                }
                Hairline()
                fact(tr("Password")) { Text(tr("Entered in a macOS window. Fastway never sees it.")) }
                Hairline()
                fact(tr("Afterward")) { Text(tr("TUN turns on without asking, until the service is updated.")) }
            }
            .padding(.top, 10)
        }
        actions(cancel: tr("Cancel"), primary: offersSystemProxy ? tr("Authorize and Connect") : tr("Authorize and Switch"))
    }

    @ViewBuilder private var waiting: some View {
        HStack(alignment: .top, spacing: 12) {
            ProgressView().controlSize(.small).frame(width: 22, height: 22).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 6) {
                title(tr("Waiting for authorization…"))
                message(tr("Confirm in the macOS password window. If you don’t see it, it may be behind another window."))
            }
        }
        HStack {
            Spacer()
            Button(tr("Cancel"), role: .cancel) { session.cancelAuthorization() }.keyboardShortcut(.cancelAction)
        }
        .controlSize(.large)
    }

    @ViewBuilder private func failure(_ error: ClientError) -> some View {
        HStack(alignment: .top, spacing: 12) {
            Image(systemName: StatusTone.warning.symbol)
                .font(.system(size: 18))
                .foregroundStyle(Theme.Status.warning)
                .frame(width: 22, height: 22)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 6) {
                title(headline(for: error))
                message(error == .tunnelAuthorizationCancelled
                    ? tr("Authorization was canceled. TUN is off and your network settings are unchanged.")
                    : tr("TUN is off and your network settings are unchanged."))
                if let detail = detail(for: error) { DetailButton(tr("Details"), detail: detail).padding(.top, 4) }
            }
        }
        actions(cancel: tr("Close"), primary: error == .tunnelFailed(.serviceUnavailable) ? tr("Try Again") : tr("Authorize Again"))
    }

    private func headline(for error: ClientError) -> String {
        switch error {
        case .tunnelAuthorizationCancelled: tr("Not authorized yet")
        case .tunnelFailed(.serviceUnavailable): tr("The TUN service isn’t responding")
        case .tunnelFailed(let fault): fault.message
        default: error.message
        }
    }

    private func detail(for error: ClientError) -> String? {
        if case .tunnelFailed(let fault) = error { return fault.technicalDetail }
        return error.technicalDetail
    }

    private func actions(cancel: String, primary: String) -> some View {
        HStack(spacing: 10) {
            if offersSystemProxy { Button(tr("Use System Proxy"), action: session.connectWithSystemProxy) }
            Spacer(minLength: 0)
            Button(cancel, role: .cancel) { session.cancelAuthorization() }.keyboardShortcut(.cancelAction)
            Button(primary, action: session.authorizeTunnel).keyboardShortcut(.defaultAction).primaryAction()
        }
        .controlSize(.large)
    }

    private func title(_ text: String) -> some View {
        Text(text).font(.title2).fontWeight(.medium).fixedSize(horizontal: false, vertical: true)
            .accessibilityAddTraits(.isHeader)
    }

    private func message(_ text: String) -> some View {
        Text(text).foregroundStyle(Theme.Text.secondary).fixedSize(horizontal: false, vertical: true)
    }

    private func fact(_ name: String, @ViewBuilder value: () -> some View) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Text(name).foregroundStyle(Theme.Text.secondary).frame(width: 72, alignment: .leading)
            value().fixedSize(horizontal: false, vertical: true)
        }
        .accessibilityElement(children: .combine)
    }
}
