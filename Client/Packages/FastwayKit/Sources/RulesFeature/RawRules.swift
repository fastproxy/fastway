import Domain
import SwiftUI

struct RawRules: NSViewRepresentable {
    let snapshot: RuleSnapshot
    let selection: RuleSelection

    final class Coordinator {
        weak var displayed: RuleSnapshot?
    }

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeNSView(context: Context) -> NSScrollView {
        let scroll = NSTextView.scrollableTextView()
        scroll.drawsBackground = false
        scroll.hasHorizontalScroller = true
        scroll.autohidesScrollers = true
        guard let text = scroll.documentView as? NSTextView else { return scroll }
        text.isEditable = false
        text.isSelectable = true
        text.isRichText = false
        text.drawsBackground = false
        text.isHorizontallyResizable = true
        text.textContainer?.widthTracksTextView = false
        text.textContainer?.containerSize = CGSize(width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude)
        text.textContainerInset = CGSize(width: 3, height: 8)
        text.font = .monospacedSystemFont(ofSize: 13, weight: .regular)
        text.setAccessibilityLabel(tr("Raw Rules"))
        selection.rawText = text
        return scroll
    }

    func updateNSView(_ scroll: NSScrollView, context: Context) {
        guard context.coordinator.displayed !== snapshot, let text = scroll.documentView as? NSTextView else { return }
        context.coordinator.displayed = snapshot
        text.string = snapshot.results.text(for: [])
        text.setSelectedRange(NSRange(location: 0, length: 0))
        text.scrollToBeginningOfDocument(nil)
    }
}
