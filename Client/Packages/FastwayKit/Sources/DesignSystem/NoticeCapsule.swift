public import SwiftUI

public struct NoticeCapsule: View {
    private let title: String
    private let detail: String?
    private let tone: StatusTone
    private let actionTitle: String?
    private let action: () -> Void
    private let detailsTitle: String
    private let dismissTitle: String
    private let dismiss: (() -> Void)?

    public init(
        _ title: String, detail: String? = nil, tone: StatusTone, actionTitle: String? = nil, action: @escaping () -> Void = {},
        detailsTitle: String, dismissTitle: String, dismiss: (() -> Void)? = nil
    ) {
        self.title = title
        self.detail = detail
        self.tone = tone
        self.actionTitle = actionTitle
        self.action = action
        self.detailsTitle = detailsTitle
        self.dismissTitle = dismissTitle
        self.dismiss = dismiss
    }

    public var body: some View {
        ViewThatFits(in: .horizontal) {
            row(detail: detail)
            row(detail: [title, detail].compactMap(\.self).joined(separator: "\n\n"))
        }
        .frame(maxWidth: 420)
        .fixedSize(horizontal: false, vertical: true)
        .accessibilityElement(children: .contain)
    }

    private func row(detail: String?) -> some View {
        HStack(spacing: 8) {
            if tone == .processing {
                ProgressView().controlSize(.small).accessibilityHidden(true)
            } else {
                Image(systemName: tone.symbol).foregroundStyle(tone.color).accessibilityHidden(true)
            }
            Text(title).lineLimit(1).truncationMode(.tail).help(title)
            if let detail { DetailButton(detailsTitle, detail: detail).buttonBorderShape(.capsule) }
            if let actionTitle { Button(actionTitle, action: action).buttonBorderShape(.capsule).fixedSize() }
            if let dismiss { IconButton(dismissTitle, symbol: "xmark", action: dismiss) }
        }
        .padding(.leading, 12)
        .padding(.trailing, detail == nil && actionTitle == nil && dismiss == nil ? 16 : 6)
        .frame(minHeight: 36)
        .background {
            RoundedRectangle(cornerRadius: 18, style: .circular)
                .fill(Theme.Background.elevated)
                .strokeBorder(Theme.separator, lineWidth: 1)
                .shadow(color: .black.opacity(0.18), radius: 10, y: 4)
        }
    }
}
