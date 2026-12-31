import DesignSystem
import Session
import SwiftUI

struct WelcomePage: View {
    let session: SessionStore
    let actions: OverviewActions

    var body: some View {
        VStack(spacing: 0) {
            ApexIcon(size: 128)
            Text(verbatim: "Fastway")
                .font(.system(size: 40, weight: .medium))
                .padding(.top, 12)
                .accessibilityAddTraits(.isHeader)
            ProfileButtons(session: session, addSubscription: actions.addSubscription, importProfile: actions.importProfile)
                .controlSize(.extraLarge)
                .padding(.top, 28)
        }
        .padding(.bottom, 48)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

public struct ProfileButtons: View {
    private let session: SessionStore
    private let addSubscription: (() -> Void)?
    private let importProfile: () -> Void

    public init(session: SessionStore, addSubscription: (() -> Void)? = nil, importProfile: @escaping () -> Void) {
        self.session = session
        self.addSubscription = addSubscription
        self.importProfile = importProfile
    }

    public var body: some View {
        HStack(spacing: 12) {
            if let addSubscription {
                Button(tr("Add Subscription…"), systemImage: "plus", action: addSubscription).primaryAction()
                importButton
            } else {
                importButton.primaryAction()
            }
        }
        .labelStyle(.titleAndIcon)
        .disabled(!session.canEditProfile)
        .overlay(alignment: .leading) {
            if session.isEditingProfile && !session.isImporting {
                ProgressView()
                    .controlSize(.small)
                    .accessibilityLabel(tr("Loading configuration"))
                    .offset(x: -28)
            }
        }
    }

    private var importButton: some View {
        Button(tr("Import Configuration…"), systemImage: "folder", action: importProfile)
            .help(tr("YAML or JSON file"))
    }
}
