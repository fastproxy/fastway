import AVFoundation
public import SwiftUI

public struct ApexIcon: View {
    private let size: CGFloat

    public init(size: CGFloat) { self.size = size }

    public var body: some View {
        Image("ApexIcon", bundle: .module)
            .resizable()
            .interpolation(.high)
            .frame(width: size, height: size)
            .accessibilityHidden(true)
    }
}

public struct ConnectionMark: View {
    private let size: CGFloat
    private let isConnected: Bool
    @State private var isPlaying = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    public init(size: CGFloat, isConnected: Bool) {
        self.size = size
        self.isConnected = isConnected
    }

    public var body: some View {
        ApexIcon(size: size)
            .overlay {
                if isPlaying && isConnected && !reduceMotion {
                    ConnectClip { isPlaying = false }
                        .frame(width: size * 1024 / 912, height: size * 1024 / 912)
                        .frame(width: size, height: size)
                        .clipShape(.rect(cornerRadius: size * 0.2237, style: .continuous))
                        .accessibilityHidden(true)
                }
            }
            .onChange(of: isConnected) { isPlaying = isConnected && !reduceMotion }
            .onChange(of: reduceMotion) { if reduceMotion { isPlaying = false } }
    }

}

private struct ConnectClip: NSViewRepresentable {
    let onFinish: () -> Void

    func makeNSView(context: Context) -> ClipView { ClipView(onFinish: onFinish) }
    func updateNSView(_ view: ClipView, context: Context) {}
    static func dismantleNSView(_ view: ClipView, coordinator: ()) { view.stop() }
}

private final class ClipView: NSView {
    private let player = AVPlayer()
    private let onFinish: () -> Void
    private var completion: Task<Void, Never>?

    init(onFinish: @escaping () -> Void) {
        self.onFinish = onFinish
        super.init(frame: .zero)
        guard let url = Bundle.module.url(forResource: "Connect", withExtension: "mp4") else { return }
        let item = AVPlayerItem(url: url)
        player.replaceCurrentItem(with: item)
        player.isMuted = true
        player.actionAtItemEnd = .pause
        player.preventsDisplaySleepDuringVideoPlayback = false
        let layer = AVPlayerLayer(player: player)
        layer.videoGravity = .resizeAspectFill
        self.layer = layer
        wantsLayer = true
        completion = Task { [weak self] in
            for await _ in NotificationCenter.default.notifications(named: AVPlayerItem.didPlayToEndTimeNotification, object: item).map({ _ in () }) {
                self?.onFinish()
                return
            }
        }
        player.play()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    func stop() {
        completion?.cancel()
        player.pause()
        player.replaceCurrentItem(with: nil)
    }
}

public enum MenuBarGlyph {
    public static func image(isConnected: Bool, isChanging: Bool, rate: ScaledQuantity) -> NSImage {
        let glyph = image(isConnected: isConnected, isChanging: isChanging)
        let attributes: [NSAttributedString.Key: Any] = [
            .font: NSFont.monospacedDigitSystemFont(ofSize: 12, weight: .medium), .foregroundColor: NSColor.black
        ]
        func measure(_ text: String) -> NSSize { (text as NSString).size(withAttributes: attributes) }
        let valueWidth = ceil(measure(ScaledQuantity.widestValue).width)
        let unitWidth = ceil(ScaledQuantity.rateUnits.map { measure($0).width }.max() ?? 0)
        let height = 2 * ceil(measure(rate.unit).height / 2)
        let valueStart = glyph.size.width + 5
        let unitStart = valueStart + valueWidth + 3
        let image = NSImage(size: NSSize(width: unitStart + unitWidth, height: height), flipped: true) { _ in
            glyph.draw(
                in: NSRect(x: 0, y: (height - glyph.size.height) / 2, width: glyph.size.width, height: glyph.size.height),
                from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil
            )
            let value = rate.value as NSString
            value.draw(at: NSPoint(x: valueStart + valueWidth - ceil(measure(rate.value).width), y: 0), withAttributes: attributes)
            (rate.unit as NSString).draw(at: NSPoint(x: unitStart, y: 0), withAttributes: attributes)
            return true
        }
        image.isTemplate = true
        return image
    }

    public static func image(isConnected: Bool, isChanging: Bool) -> NSImage {
        let size = NSSize(width: 20, height: 14)
        let image = NSImage(size: size, flipped: true) { rect in
            let scale = min(rect.width / 804, rect.height / 534)
            let transform = NSAffineTransform()
            transform.translateX(by: rect.midX - 402 * scale, yBy: rect.midY - 267 * scale)
            transform.scale(by: scale)
            transform.translateX(by: -122, yBy: -267)
            let track = trackPath()
            let bar = barPath()
            track.transform(using: transform as AffineTransform)
            bar.transform(using: transform as AffineTransform)
            NSColor.black.withAlphaComponent(isConnected || isChanging ? 1 : 0.5).setFill()
            track.fill()
            NSColor.black.withAlphaComponent(isConnected ? 1 : 0.5).setFill()
            bar.fill()
            return true
        }
        image.isTemplate = true
        return image
    }

    private static func trackPath() -> NSBezierPath {
        let path = NSBezierPath()
        path.move(to: NSPoint(x: 122, y: 801))
        path.line(to: NSPoint(x: 372, y: 381))
        path.curve(to: NSPoint(x: 573, y: 267), controlPoint: NSPoint(x: 440, y: 267))
        path.line(to: NSPoint(x: 926, y: 267))
        path.line(to: NSPoint(x: 832, y: 425))
        path.line(to: NSPoint(x: 580, y: 425))
        path.curve(to: NSPoint(x: 504, y: 469), controlPoint: NSPoint(x: 530, y: 425))
        path.line(to: NSPoint(x: 306, y: 801))
        path.close()
        return path
    }

    private static func barPath() -> NSBezierPath {
        let path = NSBezierPath()
        path.move(to: NSPoint(x: 558, y: 485))
        path.line(to: NSPoint(x: 796, y: 485))
        path.line(to: NSPoint(x: 702, y: 643))
        path.line(to: NSPoint(x: 464, y: 643))
        path.close()
        return path
    }
}

public enum MenuLatencyImage {
    public static func image(milliseconds: Int?) -> NSImage {
        let level = LatencyScale.level(for: milliseconds)
        let image = NSImage(size: NSSize(width: 38, height: 10), flipped: true) { rect in
            let lean = rect.height * 250 / 420
            for step in 0..<LatencyScale.steps {
                let x = CGFloat(step) * 7.4
                let path = NSBezierPath()
                path.move(to: NSPoint(x: x + lean, y: 0))
                path.line(to: NSPoint(x: x + lean + 2.6, y: 0))
                path.line(to: NSPoint(x: x + 2.6, y: rect.height))
                path.line(to: NSPoint(x: x, y: rect.height))
                path.close()
                NSColor.black.withAlphaComponent(step < level ? 1 : 0.28).setFill()
                path.fill()
            }
            return true
        }
        image.isTemplate = true
        return image
    }
}
