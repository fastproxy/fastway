public import SwiftUI

public struct TableSummary<Plot: View, Legend: View>: View {
    private let value: String
    private let unit: String?
    private let caption: String
    private let plot: Plot
    private let legend: Legend

    public init(
        _ value: String, unit: String? = nil, caption: String,
        @ViewBuilder plot: () -> Plot, @ViewBuilder legend: () -> Legend
    ) {
        self.value = value
        self.unit = unit
        self.caption = caption
        self.plot = plot()
        self.legend = legend()
    }

    public var body: some View {
        HStack(alignment: .bottom, spacing: 28) {
            VStack(alignment: .leading, spacing: 8) {
                HStack(alignment: .firstTextBaseline, spacing: 5) {
                    DisplayNumber(value, size: value.count > 5 ? 30 : 38)
                    if let unit { Text(unit).font(.display(14)).foregroundStyle(Theme.Text.secondary) }
                }
                .frame(height: 40, alignment: .bottom)
                Text(caption).font(.callout).foregroundStyle(Theme.Text.secondary).frame(height: 17)
            }
            .fixedSize()
            .frame(minWidth: 96, alignment: .leading)
            .accessibilityElement(children: .combine)
            VStack(alignment: .leading, spacing: 8) {
                plot.frame(height: 40)
                legend
                    .font(.callout)
                    .foregroundStyle(Theme.Text.secondary)
                    .monospacedDigit()
                    .lineLimit(1)
                    .frame(height: 17)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.horizontal, Theme.Spacing.page)
        .padding(.top, Theme.Spacing.card)
        .padding(.bottom, Theme.Spacing.card)
    }
}
