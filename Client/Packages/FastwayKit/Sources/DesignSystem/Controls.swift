public import SwiftUI

public struct SegmentedTabs<Value: Hashable>: View {
    private let label: String
    private let options: [(value: Value, title: String)]
    private let helpText: String
    @Binding private var selection: Value
    @Environment(\.isEnabled) private var isEnabled
    @FocusState private var isFocused: Bool
    @State private var hovered: Value?

    public init(_ label: String, selection: Binding<Value>, options: [(value: Value, title: String)], help: String = "") {
        self.label = label
        self.options = options
        self.helpText = help
        _selection = selection
    }

    public var body: some View {
        EqualWidthRow(spacing: 2) {
            ForEach(options, id: \.value) { option in
                Button { selection = option.value } label: { segment(option) }
                    .buttonStyle(PressableButtonStyle())
                    .help(helpText)
                    .focusable(false)
                    .onHover { inside in hovered = inside ? option.value : (hovered == option.value ? nil : hovered) }
            }
        }
        .padding(2)
        .background(Theme.separator.opacity(0.75), in: .rect(cornerRadius: Theme.Radius.control))
        .fixedSize()
        .focusable(isEnabled, interactions: .activate)
        .focused($isFocused)
        .focusEffectDisabled()
        .overlay {
            if isFocused {
                RoundedRectangle(cornerRadius: Theme.Radius.control + 2).stroke(Theme.focus, lineWidth: 3).padding(-3)
            }
        }
        .onMoveCommand(perform: move)
        .accessibilityRepresentation {
            Picker(label, selection: $selection) {
                ForEach(options, id: \.value) { Text($0.title).tag($0.value) }
            }
            .pickerStyle(.segmented)
            .help(helpText)
            .disabled(!isEnabled)
        }
    }

    private func segment(_ option: (value: Value, title: String)) -> some View {
        let isSelected = option.value == selection
        return Text(option.title)
            .fontWeight(isSelected ? .medium : .regular)
            .foregroundStyle(!isEnabled ? Theme.Text.disabled : isSelected ? Theme.accent : Theme.Text.primary)
            .padding(.horizontal, 11)
            .frame(maxWidth: .infinity)
            .frame(height: 20)
            .background(
                fill(isSelected: isSelected, isHovered: hovered == option.value),
                in: .rect(cornerRadius: Theme.Radius.segment)
            )
            .contentShape(.rect)
    }

    private func fill(isSelected: Bool, isHovered: Bool) -> Color {
        if isSelected { return isEnabled ? Theme.selection : Theme.Stage.tile.opacity(0.5) }
        return isHovered && isEnabled ? Theme.hover : .clear
    }

    private func move(_ direction: MoveCommandDirection) {
        guard isEnabled, let index = options.firstIndex(where: { $0.value == selection }) else { return }
        let next = switch direction {
        case .left: index - 1
        case .right: index + 1
        default: index
        }
        if options.indices.contains(next) { selection = options[next].value }
    }
}

private struct EqualWidthRow: Layout {
    let spacing: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let sizes = subviews.map { $0.sizeThatFits(.unspecified) }
        let width = sizes.map(\.width).max() ?? 0
        let gaps = spacing * CGFloat(max(0, subviews.count - 1))
        return CGSize(width: width * CGFloat(subviews.count) + gaps, height: sizes.map(\.height).max() ?? 0)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let gaps = spacing * CGFloat(max(0, subviews.count - 1))
        let width = (bounds.width - gaps) / CGFloat(max(1, subviews.count))
        for (index, subview) in subviews.enumerated() {
            subview.place(
                at: CGPoint(x: bounds.minX + CGFloat(index) * (width + spacing), y: bounds.minY),
                proposal: ProposedViewSize(width: width, height: bounds.height)
            )
        }
    }
}

public struct IconButton: View {
    private let title: String
    private let symbol: String
    private let action: () -> Void
    @State private var isHovered = false
    @Environment(\.isEnabled) private var isEnabled

    public init(_ title: String, symbol: String, action: @escaping () -> Void) {
        self.title = title
        self.symbol = symbol
        self.action = action
    }

    public var body: some View {
        Button(action: action) {
            Image(systemName: symbol)
                .contentTransition(.symbolEffect(.replace))
                .foregroundStyle(isEnabled ? Theme.Text.secondary : Theme.Text.disabled)
                .frame(width: 24, height: 24)
                .background(isHovered && isEnabled ? Theme.hover : .clear, in: .rect(cornerRadius: Theme.Radius.segment))
                .contentShape(.rect)
        }
        .buttonStyle(PressableButtonStyle())
        .onHover { isHovered = $0 }
        .help(title)
        .accessibilityLabel(title)
    }
}

public struct PressableButtonStyle: ButtonStyle {
    public init() {}
    public func makeBody(configuration: Configuration) -> some View {
        configuration.label.opacity(configuration.isPressed ? 0.7 : 1)
    }
}

extension View {
    public func primaryAction() -> some View {
        buttonStyle(.borderedProminent).tint(Theme.accentFill)
    }

    public func toolbarSegments(isEnabled: Bool) -> some View {
        pickerStyle(.segmented).opacity(isEnabled ? 1 : 0.4).disabled(!isEnabled)
    }

    public func primaryToolbarAction() -> some View {
        buttonStyle(.glassProminent).tint(Theme.accentGlass)
    }
}

public struct SidebarItem<ID: Hashable>: Identifiable {
    public let id: ID
    public let title: String
    public let symbol: String

    public init(id: ID, title: String, symbol: String) {
        self.id = id
        self.title = title
        self.symbol = symbol
    }
}

public struct SidebarList<ID: Hashable>: View {
    private let items: [SidebarItem<ID>]
    @Binding private var selection: ID
    @State private var hovered: ID?

    public init(items: [SidebarItem<ID>], selection: Binding<ID>) {
        self.items = items
        _selection = selection
    }

    public var body: some View {
        List(selection: Binding(get: { Optional(selection) }, set: { if let value = $0 { selection = value } })) {
            ForEach(items) { item in
                let isSelected = item.id == selection
                Label {
                    Text(item.title).fontWeight(isSelected ? .medium : .regular).foregroundStyle(Theme.Text.primary)
                } icon: {
                    Image(systemName: item.symbol).foregroundStyle(isSelected ? Theme.accent : Theme.Text.secondary)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(.rect)
                .onHover { inside in hovered = inside ? item.id : (hovered == item.id ? nil : hovered) }
                .tag(item.id)
                .listRowBackground(
                    RoundedRectangle(cornerRadius: Theme.Radius.control)
                        .fill(isSelected ? Theme.selection : hovered == item.id ? Theme.hover : .clear)
                        .padding(.horizontal, 10)
                )
            }
        }
        .scrollContentBackground(.hidden)
        .background { SidebarBackground().ignoresSafeArea() }
    }
}

public struct DetailButton: View {
    private let title: String
    private let detail: String
    @State private var isPresented = false

    public init(_ title: String, detail: String) {
        self.title = title
        self.detail = detail
    }

    public var body: some View {
        Button(title) { isPresented = true }
            .fixedSize()
            .popover(isPresented: $isPresented) {
                ScrollView {
                    Text(detail).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
                }
                .scrollBounceBehavior(.basedOnSize)
                .frame(width: 300)
                .frame(maxHeight: 220)
                .fixedSize(horizontal: true, vertical: true)
                .padding(16)
            }
    }
}

public struct CopyButton: View {
    private let title: String
    private let text: String
    @State private var isCopied = false

    public init(_ title: String, text: String) {
        self.title = title
        self.text = text
    }

    public var body: some View {
        IconButton(title, symbol: isCopied ? "checkmark" : "doc.on.doc") {
            Pasteboard.copy(text)
            isCopied = true
        }
        .task(id: isCopied) {
            guard isCopied else { return }
            try? await Task.sleep(for: .seconds(1.6))
            isCopied = false
        }
    }
}

public enum Pasteboard {
    public static func copy(_ text: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
    }
}
