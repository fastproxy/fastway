public import SwiftUI

public struct StageBackground: View {
    @Environment(\.colorSchemeContrast) private var contrast

    private let fadesBandsAtTop: Bool

    public init(fadesBandsAtTop: Bool = false) {
        self.fadesBandsAtTop = fadesBandsAtTop
    }

    public var body: some View {
        ZStack {
            LinearGradient(colors: [Theme.Stage.top, Theme.Stage.bottom], startPoint: .top, endPoint: .bottom)
            if contrast != .increased {
                band(from: 0.10, to: 0.34, opacity: 0.18)
                band(from: 0.38, to: 0.44, opacity: 0.10)
            }
        }
        .clipped()
        .accessibilityHidden(true)
    }

    private func band(from start: CGFloat, to end: CGFloat, opacity: Double) -> some View {
        let color = Theme.Stage.plane.opacity(opacity)
        let stops: [Gradient.Stop] = fadesBandsAtTop ? [
            .init(color: color.opacity(0), location: 0.075),
            .init(color: color.opacity(0.12), location: 0.10),
            .init(color: color.opacity(0.70), location: 0.16),
            .init(color: color.opacity(0.80), location: 0.20),
            .init(color: color.opacity(0), location: 1)
        ] : [
            .init(color: color, location: 0),
            .init(color: color.opacity(0), location: 1)
        ]
        return LinearGradient(stops: stops, startPoint: .top, endPoint: .bottom)
            .clipShape(StageBand(start: start, end: end))
    }
}

public struct SidebarBackground: View {
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency

    public init() {}

    public var body: some View {
        Theme.Background.sidebar.opacity(reduceTransparency ? 1 : 0.72)
    }
}

public struct Tile<Content: View>: View {
    private let content: Content

    public init(@ViewBuilder content: () -> Content) { self.content = content() }

    public var body: some View {
        content
            .padding(Theme.Spacing.card)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .tileSurface()
            .accessibilityElement(children: .contain)
    }
}

extension View {
    public func tileSurface() -> some View {
        background(Theme.Stage.tile, in: .rect(cornerRadius: Theme.Radius.card))
            .overlay {
                RoundedRectangle(cornerRadius: Theme.Radius.card).strokeBorder(Theme.separator, lineWidth: 1)
            }
    }

    public func stagePage(fadesBandsAtTop: Bool = false) -> some View {
        background { StageBackground(fadesBandsAtTop: fadesBandsAtTop).ignoresSafeArea() }
            .toolbarBackgroundVisibility(.hidden, for: .windowToolbar)
    }
}

public struct Hairline: View {
    public init() {}
    public var body: some View { Rectangle().fill(Theme.separator).frame(height: 1).accessibilityHidden(true) }
}

public struct SettingsGroup<Content: View>: View {
    private let title: String?
    private let content: Content

    public init(_ title: String? = nil, @ViewBuilder content: () -> Content) {
        self.title = title
        self.content = content()
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let title {
                Text(title)
                    .font(.callout)
                    .fontWeight(.medium)
                    .foregroundStyle(Theme.Text.secondary)
                    .padding(.leading, 14)
                    .accessibilityAddTraits(.isHeader)
            }
            VStack(alignment: .leading, spacing: 10) {
                Group(subviews: content) { rows in
                    ForEach(rows) { row in
                        row.frame(minHeight: 22)
                        if row.id != rows.last?.id { Hairline() }
                    }
                }
            }
            .padding(14)
            .tileSurface()
        }
    }
}

public struct SettingsRow<Control: View>: View {
    private let title: String
    private let detail: String?
    private let control: Control

    public init(_ title: String, detail: String? = nil, @ViewBuilder control: () -> Control) {
        self.title = title
        self.detail = detail
        self.control = control()
    }

    public var body: some View {
        HStack(spacing: 16) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                if let detail {
                    Text(detail)
                        .font(.callout)
                        .foregroundStyle(Theme.Text.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 0)
            control
        }
    }
}

public struct FactRow: View {
    private let title: String
    private let value: String

    public init(_ title: String, value: String) {
        self.title = title
        self.value = value
    }

    public var body: some View {
        HStack(spacing: 12) {
            Text(title).lineLimit(1).truncationMode(.middle).help(title)
            Spacer(minLength: 0)
            Text(value).foregroundStyle(Theme.Text.secondary).lineLimit(1).truncationMode(.middle).help(value)
        }
        .accessibilityElement(children: .combine)
    }
}

public struct EmptyState<Actions: View>: View {
    private let symbol: String
    private let title: String
    private let actions: Actions

    public init(symbol: String, title: String, @ViewBuilder actions: () -> Actions = { EmptyView() }) {
        self.symbol = symbol
        self.title = title
        self.actions = actions()
    }

    public var body: some View {
        VStack(spacing: 12) {
            Image(systemName: symbol)
                .font(.system(size: 42, weight: .regular))
                .foregroundStyle(Theme.Text.tertiary)
                .accessibilityHidden(true)
            Text(title)
                .font(.system(size: 20, weight: .medium))
                .multilineTextAlignment(.center)
                .accessibilityAddTraits(.isHeader)
            actions.controlSize(.large).padding(.top, 6)
        }
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}
