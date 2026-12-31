import DesignSystem
import Session
import SwiftUI

struct RunModePicker: View {
    @Binding var selection: RunMode

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(tr("Run Mode"))
                .font(.callout)
                .fontWeight(.medium)
                .foregroundStyle(Theme.Text.secondary)
                .padding(.leading, 14)
                .accessibilityAddTraits(.isHeader)
            HStack(alignment: .top, spacing: Theme.Spacing.gap) {
                ForEach(RunMode.allCases, id: \.self) { mode in
                    RunModeCard(mode: mode, isSelected: mode == selection) { selection = mode }
                }
            }
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityElement(children: .contain)
            .accessibilityLabel(tr("Run Mode"))
        }
    }
}

private struct RunModeCard: View {
    let mode: RunMode
    let isSelected: Bool
    let select: () -> Void
    @State private var isHovered = false

    var body: some View {
        Button(action: select) {
            VStack(alignment: .leading, spacing: 10) {
                RunModePreview(mode: mode)
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Image(systemName: isSelected ? "checkmark.circle.fill" : "circle")
                        .foregroundStyle(isSelected ? Theme.accent : Theme.Text.tertiary)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(title).fontWeight(.medium)
                        Text(detail).font(.callout).foregroundStyle(Theme.Text.secondary)
                    }
                    .fixedSize(horizontal: false, vertical: true)
                }
            }
            .padding(12)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .background(isHovered && !isSelected ? Theme.hover : Theme.Stage.tile, in: .rect(cornerRadius: Theme.Radius.card))
            .overlay {
                RoundedRectangle(cornerRadius: Theme.Radius.card)
                    .strokeBorder(isSelected ? Theme.accent : Theme.separator, lineWidth: isSelected ? 2 : 1)
            }
            .contentShape(.rect(cornerRadius: Theme.Radius.card))
        }
        .buttonStyle(PressableButtonStyle())
        .onHover { isHovered = $0 }
        .accessibilityLabel(title)
        .accessibilityHint(detail)
        .accessibilityAddTraits(isSelected ? .isSelected : [])
    }

    private var title: String {
        switch mode {
        case .dock: tr("Menu Bar and Dock")
        case .menuBar: tr("Stay in Menu Bar After Quitting")
        }
    }

    private var detail: String {
        switch mode {
        case .dock: tr("The Dock icon always shows. ⌘Q quits Fastway.")
        case .menuBar: tr("Closing the window or pressing ⌘Q hides the Dock icon. The connection stays on. Quit completely from the menu bar.")
        }
    }
}

private struct RunModePreview: View {
    let mode: RunMode

    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: Theme.Radius.control).fill(Theme.Background.sidebar)
            VStack(spacing: 0) {
                HStack(spacing: 5) {
                    Spacer()
                    Image(nsImage: MenuBarGlyph.image(isConnected: true, isChanging: false))
                        .resizable().scaledToFit().frame(height: 8).foregroundStyle(Theme.accent)
                    ForEach(0..<2, id: \.self) { _ in Capsule().fill(Theme.control).frame(width: 9, height: 3) }
                }
                .padding(.horizontal, 7)
                .frame(height: 14)
                .background(Theme.separator)
                Spacer(minLength: 0)
                HStack(spacing: 4) {
                    ForEach(0..<3, id: \.self) { _ in
                        RoundedRectangle(cornerRadius: 3.5).fill(Theme.control).frame(width: 14, height: 14)
                    }
                    if mode == .dock { ApexIcon(size: 14) }
                }
                .padding(4)
                .background(Theme.separator, in: .rect(cornerRadius: 6))
                .padding(.bottom, 6)
            }
            if mode == .dock {
                RoundedRectangle(cornerRadius: 4)
                    .fill(Theme.Stage.tile)
                    .strokeBorder(Theme.control, lineWidth: 1)
                    .frame(width: 58, height: 24)
                    .offset(y: -8)
            }
        }
        .clipShape(.rect(cornerRadius: Theme.Radius.control))
        .frame(height: 76)
        .accessibilityHidden(true)
    }
}
