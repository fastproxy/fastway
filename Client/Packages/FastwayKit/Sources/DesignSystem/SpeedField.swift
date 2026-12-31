public import SwiftUI

public nonisolated enum SpeedScale {
    public static func peak(for bars: [SpeedBar]) -> Double {
        let highest = bars.reduce(0) { max($0, $1.download, $1.upload) }
        let target = max(highest * 1.08, 100_000)
        let magnitude = pow(10, floor(log10(target)))
        let steps: [Double] = [1, 1.2, 1.6, 2, 2.4, 4, 6, 8, 10]
        return (steps.first { $0 * magnitude >= target } ?? 10) * magnitude
    }

    public static func grid(for peak: Double) -> [Double] { [0.25, 0.5, 0.75].map { $0 * peak } }
}

public struct SpeedFieldText {
    let title: String
    let download: String
    let upload: String
    let seconds: String
    let summary: String
    let axis: [String]
    let caption: String?
    let hint: String

    public init(
        title: String, download: String, upload: String, seconds: String, summary: String, axis: [String],
        caption: String? = nil, hint: String = ""
    ) {
        self.title = title
        self.download = download
        self.upload = upload
        self.seconds = seconds
        self.summary = summary
        self.axis = axis
        self.caption = caption
        self.hint = hint
    }
}

public struct SpeedField: View {
    public enum Phase: Equatable, Sendable { case idle, connecting, live }

    private let phase: Phase
    private let window: SpeedWindow
    private let text: SpeedFieldText?
    private let layout: FieldLayout
    @State private var head: Double
    @State private var rise: Double
    @State private var lastLiveLayout: FieldLayout?
    @State private var inspectedAge: TimeInterval?
    @FocusState private var focused: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.appearsActive) private var appearsActive

    public init(
        phase: Phase, window: SpeedWindow = SpeedWindow([]), below: CGFloat = 44, showsGrid: Bool = false,
        text: SpeedFieldText? = nil
    ) {
        self.phase = phase
        self.window = window
        self.text = text
        let layout = FieldLayout(window: window, below: below, axisHeight: text == nil ? 0 : 24, showsGrid: showsGrid)
        self.layout = layout
        _head = State(initialValue: window.head)
        _rise = State(initialValue: phase == .live && window.end != nil ? 1 : 0)
        _lastLiveLayout = State(initialValue: phase == .live && !showsGrid ? layout : nil)
    }

    public var body: some View {
        VStack(spacing: 4) {
            if let text, let caption = text.caption {
                HStack(spacing: 12) {
                    Text(caption).foregroundStyle(Theme.Text.secondary)
                    Spacer(minLength: 0)
                    if let reading = inspectedReading { Text(reading).foregroundStyle(Theme.Text.primary) }
                }
                .padding(.horizontal, Theme.Spacing.page)
                .monospacedDigit()
                .font(.callout)
                .lineLimit(1)
            }
            field
        }
        .onChange(of: window.end) { previous, _ in advance(initial: previous == nil) }
        .onChange(of: window.duration) {
            inspectedAge = nil
            settle(rising: false)
        }
        .accessibilityElement()
        .accessibilityLabel(text?.title ?? "")
        .accessibilityValue([text?.caption, inspectedReading ?? text?.summary].compactMap { $0 }.joined(separator: ", "))
        .accessibilityHint(text?.hint ?? "")
        .accessibilityChartDescriptor(SpeedChart(window: window, text: text))
        .accessibilityHidden(phase != .live || text == nil)
    }

    private var inspectedIndex: Int? {
        guard let inspectedAge else { return nil }
        return window.bars.firstIndex { window.age(of: $0) == inspectedAge }
    }

    private var inspectedReading: String? {
        guard let text, let index = inspectedIndex else { return nil }
        let bar = window.bars[index]
        let time = bar.date.formatted(date: .omitted, time: .standard)
        return "\(time)    \(text.download) \(ScaledQuantity.rate(bar.download).text)    \(text.upload) \(ScaledQuantity.rate(bar.upload).text)"
    }

    @ViewBuilder private var field: some View {
        if layout.showsGrid && phase == .live {
            live
                .overlay { inspection }
                .focusable(!window.bars.isEmpty)
                .focused($focused)
                .onKeyPress(.leftArrow) { moveInspection(-1) }
                .onKeyPress(.rightArrow) { moveInspection(1) }
                .onKeyPress(.escape) {
                    inspectedAge = nil
                    focused = false
                    return .handled
                }
                .onChange(of: focused) { _, active in
                    inspectedAge = active ? (inspectedAge ?? 0) : nil
                }
                .help(text?.hint ?? "")
        } else {
            let isLive = phase == .live
            let animates = !reduceMotion && appearsActive
            Color.clear
                .overlay {
                    if isLive { live.transition(.opacity) }
                }
                .modifier(BarTransition(
                    layout: isLive ? layout : lastLiveLayout ?? layout,
                    connecting: phase == .connecting, animates: animates, progress: isLive ? 1 : 0
                ))
                .animation(animates ? .easeInOut(duration: 0.42) : nil, value: isLive)
                .onChange(of: isLive ? layout.uploadFraction : nil) {
                    if isLive { lastLiveLayout = layout }
                }
        }
    }

    private var live: some View {
        ZStack {
            if layout.showsGrid { FieldGrid(layout: layout) }
            LiveBars(bars: window.bars.dropLast(), layout: layout, showsBaseline: true, rise: rise)
                .modifier(FieldSlide(layout: layout, last: window.head, head: head, fades: false))
            LiveBars(bars: window.bars.suffix(1), layout: layout, showsBaseline: false, rise: rise)
                .modifier(FieldSlide(layout: layout, last: window.head, head: head, fades: true))
        }
        .overlay { if let text { annotations(text) } }
    }

    private var inspection: some View {
        GeometryReader { geometry in
            let field = FieldGeometry(size: geometry.size, layout: layout)
            ZStack {
                Color.clear
                if let index = inspectedIndex {
                    let bar = window.bars[index]
                    let x = field.now - layout.stepsBeforeEnd(bar) * field.step
                    let top = field.base - max(3.5, bar.download / layout.peak * field.plot)
                    let bottom = field.base + 3 + bar.upload / layout.peak * field.plot
                    field.bar(x: x, top: top, bottom: bottom)
                        .stroke(Theme.Text.primary, lineWidth: 1.5)
                    Circle().fill(Theme.Text.primary).frame(width: 7, height: 7)
                        .position(x: x + field.width / 2, y: field.base)
                }
            }
            .contentShape(.rect)
            .onContinuousHover { hover in
                switch hover {
                case .active(let point):
                    let slot = field.slot(at: point)
                    inspectedAge = slot >= 0 && slot < layout.span ? Double(slot * window.secondsPerBar) : nil
                case .ended:
                    if !focused { inspectedAge = nil }
                }
            }
            .onTapGesture { focused = true }
        }
    }

    private func moveInspection(_ delta: Int) -> KeyPress.Result {
        let bars = window.bars
        guard !bars.isEmpty else { return .ignored }
        let index = inspectedIndex.map { $0 + delta } ?? bars.count - 1
        inspectedAge = window.age(of: bars[min(bars.count - 1, max(0, index))])
        return .handled
    }

    private func annotations(_ text: SpeedFieldText) -> some View {
        GeometryReader { geometry in
            let field = FieldGeometry(size: geometry.size, layout: layout)
            ForEach(text.axis.indices, id: \.self) { index in
                let x = field.inset + CGFloat(index) * (field.now - field.inset) / 2 + field.width / 2
                Text(text.axis[index])
                    .monospacedDigit()
                    .fixedSize()
                    .position(x: max(52, x), y: geometry.size.height - 10)
            }
            if layout.showsGrid {
                ForEach(field.grid, id: \.self) { factor in
                    Text(ScaledQuantity.axis(abs(factor) * layout.peak))
                        .monospacedDigit()
                        .fixedSize()
                        .frame(width: 90, alignment: .trailing)
                        .offset(x: geometry.size.width - 90 - Theme.Spacing.page, y: field.base - factor * field.plot - 19)
                }
            }
        }
        .font(.callout)
        .foregroundStyle(Theme.Text.secondary)
        .allowsHitTesting(false)
    }

    private func advance(initial: Bool) {
        guard window.end != nil else {
            rise = 0
            return
        }
        guard phase == .live else { return }
        guard !initial, appearsActive, !reduceMotion, abs(window.head - head) <= 3 else { return settle(rising: rise == 0) }
        withAnimation(.smooth(duration: 0.4)) {
            head = window.head
            rise = 1
        }
    }

    private func settle(rising: Bool) {
        head = window.head
        withAnimation(reduceMotion || !appearsActive || !rising ? nil : .smooth(duration: 0.48)) { rise = 1 }
    }
}

struct SpeedChart: AXChartDescriptorRepresentable {
    let window: SpeedWindow
    let text: SpeedFieldText?

    func makeChartDescriptor() -> AXChartDescriptor {
        let bars = window.bars
        let ages = bars.map { -window.age(of: $0) }
        let top = SpeedScale.peak(for: bars)
        return AXChartDescriptor(
            title: text?.title, summary: [text?.caption, text?.summary].compactMap { $0 }.joined(separator: ", "),
            xAxis: AXNumericDataAxisDescriptor(
                title: text?.seconds ?? "", range: -Double(window.duration)...0, gridlinePositions: [],
                valueDescriptionProvider: { $0.formatted(.number.precision(.fractionLength(0))) }
            ),
            yAxis: AXNumericDataAxisDescriptor(
                title: text?.title ?? "", range: 0...top, gridlinePositions: [],
                valueDescriptionProvider: { ScaledQuantity.rate($0).text }
            ),
            series: [
                AXDataSeriesDescriptor(
                    name: text?.download ?? "", isContinuous: false,
                    dataPoints: zip(ages, bars).map { AXDataPoint(x: $0, y: $1.download) }
                ),
                AXDataSeriesDescriptor(
                    name: text?.upload ?? "", isContinuous: false,
                    dataPoints: zip(ages, bars).map { AXDataPoint(x: $0, y: $1.upload) }
                )
            ]
        )
    }
}

nonisolated struct FieldLayout: Sendable {
    let span: Int
    let below: CGFloat
    let axisHeight: CGFloat
    let showsGrid: Bool
    let peak: Double
    let uploadFraction: CGFloat
    private let end: Date?
    private let interval: Double

    init(window: SpeedWindow, below: CGFloat, axisHeight: CGFloat, showsGrid: Bool) {
        span = window.span
        self.below = below
        self.axisHeight = axisHeight
        self.showsGrid = showsGrid
        end = window.end
        interval = Double(window.secondsPerBar)
        peak = SpeedScale.peak(for: window.bars)
        let highestUpload = window.bars.map(\.upload).max() ?? 0
        uploadFraction = (highestUpload / peak * 8).rounded(.up) / 8
    }

    func stepsBeforeEnd(_ bar: SpeedBar) -> CGFloat { (end?.timeIntervalSince(bar.date) ?? 0) / interval }
}

nonisolated struct FieldGeometry {
    let inset: CGFloat
    let base: CGFloat
    let plot: CGFloat
    let step: CGFloat
    let width: CGFloat
    let now: CGFloat
    let grid: [Double]

    init(size: CGSize, layout: FieldLayout) {
        let available = max(1, size.height - layout.axisHeight - 8)
        let reserve = min(available / 2, max(0, layout.below - 8))
        let combined = 1 + layout.uploadFraction
        plot = min(available - reserve, available / combined, size.width * 0.42 / (Lean.ratio * combined))
        let lower = max(reserve, plot * layout.uploadFraction)
        base = available - lower
        inset = max(Theme.Spacing.page, (lower + 3) * Lean.ratio + 2)
        let tail = plot * Lean.ratio + (layout.showsGrid ? 92 : 12)
        step = max(1, (size.width - tail - inset) / CGFloat(layout.span + 1))
        width = step * 0.62
        now = inset + CGFloat(layout.span) * step
        let ticks = SpeedScale.grid(for: 1)
        let scale = plot
        grid = ticks + ticks.filter { $0 * scale <= lower }.map { -$0 }
    }

    func slot(at point: CGPoint) -> Int {
        let x = point.x - (base - point.y) * Lean.ratio
        return Int(((now + width / 2 - x) / step).rounded())
    }

    func bar(x: CGFloat, top: CGFloat, bottom: CGFloat, barWidth: CGFloat? = nil) -> Path {
        let width = barWidth ?? self.width
        return Path { path in
            path.move(to: CGPoint(x: x + (base - top) * Lean.ratio, y: top))
            path.addLine(to: CGPoint(x: x + width + (base - top) * Lean.ratio, y: top))
            path.addLine(to: CGPoint(x: x + width + (base - bottom) * Lean.ratio, y: bottom))
            path.addLine(to: CGPoint(x: x + (base - bottom) * Lean.ratio, y: bottom))
            path.closeSubpath()
        }
    }
}

private struct BarTransition: ViewModifier, @MainActor Animatable {
    let layout: FieldLayout
    let connecting: Bool
    let animates: Bool
    var progress: CGFloat
    @State private var start: Date?

    var animatableData: CGFloat {
        get { progress }
        set { progress = newValue }
    }

    func body(content: Content) -> some View {
        let fold = BarFold(progress: progress)
        content.opacity(fold.liveOpacity)
            .overlay {
                if progress < 1 {
                    TimelineView(.animation(paused: !connecting || !animates)) { clock in
                        let elapsed = max(0, clock.date.timeIntervalSince(start ?? clock.date))
                        let sweep = animates ? elapsed.truncatingRemainder(dividingBy: 1.8) / 1.8 : 0.4
                        Canvas { context, size in
                            let field = FieldGeometry(size: size, layout: layout)
                            let leading = sweep * (Double(layout.span) + 14) - 14
                            for index in 0..<layout.span {
                                let lit = connecting && Double(index) >= leading && Double(index) < leading + 14
                                let bar = fold.bar(at: index, count: layout.span, size: size, field: field)
                                context.fill(bar, with: .color(lit ? Theme.data : Theme.Stage.bar))
                            }
                        }
                    }
                    .opacity(1 - fold.liveOpacity)
                    .transition(.identity)
                    .allowsHitTesting(false)
                }
            }
            .onChange(of: connecting, initial: true) { start = connecting ? .now : nil }
    }
}

nonisolated struct BarFold {
    let progress: CGFloat
    private let handoff: CGFloat = 0.76

    var liveOpacity: Double { min(1, max(0, (progress - handoff) / (1 - handoff))) }

    func bar(at index: Int, count: Int, size: CGSize, field: FieldGeometry) -> Path {
        let i = CGFloat(index)
        let delay = 0.2 * i / CGFloat(max(1, count - 1))
        let t = min(1, max(0, (progress / handoff - delay) / 0.8))
        let height = min(62, max(24, size.height * 0.14))
        let idleBottom = (size.height + height) / 2
        let step = (size.width - 2 * Theme.Spacing.page - height * Lean.ratio) / (CGFloat(count - 1) + 0.62)
        let idleX = Theme.Spacing.page + i * step - (field.base - idleBottom) * Lean.ratio
        let bottom = idleBottom + (field.base - 1 - idleBottom) * t
        let top = bottom - (height + (3 - height) * t)
        let x = idleX + (field.inset + i * field.step - idleX) * t
        let width = step * 0.62 + (field.width - step * 0.62) * t
        return field.bar(x: x, top: top, bottom: bottom, barWidth: width)
    }
}

private struct FieldGrid: View {
    let layout: FieldLayout

    var body: some View {
        Canvas { context, size in
            let field = FieldGeometry(size: size, layout: layout)
            for factor in field.grid {
                let y = field.base - factor * field.plot
                context.fill(Path(CGRect(x: 0, y: y, width: size.width, height: 1)), with: .color(Theme.separator))
            }
        }
    }
}

private struct FieldSlide: ViewModifier, @MainActor Animatable {
    let layout: FieldLayout
    let last: Double
    var head: Double
    let fades: Bool
    var animatableData: Double {
        get { head }
        set { head = newValue }
    }

    func body(content: Content) -> some View {
        let behind = max(0, min(3, last - head))
        content
            .visualEffect { [layout] effect, proxy in
                effect.offset(x: behind * FieldGeometry(size: proxy.size, layout: layout).step)
            }
            .opacity(fades ? max(0, 1 - behind) : 1)
    }
}

private struct LiveBars: View, @MainActor Animatable {
    let bars: ArraySlice<SpeedBar>
    let layout: FieldLayout
    let showsBaseline: Bool
    var rise: Double
    @Environment(\.self) private var environment

    var animatableData: Double {
        get { rise }
        set { rise = newValue }
    }

    var body: some View {
        let palette = BarPalette(environment: environment)
        Canvas { context, size in
            let field = FieldGeometry(size: size, layout: layout)
            if showsBaseline {
                var dashes = Path()
                let empty = bars.first.map { Int(layout.stepsBeforeEnd($0)) } ?? 0
                for age in (empty + 1)..<(layout.span + 1) {
                    let x = field.now - CGFloat(age) * field.step
                    dashes.addPath(field.bar(x: x, top: field.base - 4, bottom: field.base - 1))
                }
                context.fill(dashes, with: .color(palette.old))
            }
            for bar in bars {
                let age = layout.stepsBeforeEnd(bar)
                let near = max(0, min(1, 1 - age * 60 / Double(layout.span) / 46))
                draw(bar, x: field.now - age * field.step, near: near, field: field, palette: palette, in: context)
            }
        }
    }

    private func draw(
        _ bar: SpeedBar, x: CGFloat, near: Double, field: FieldGeometry, palette: BarPalette, in context: GraphicsContext
    ) {
        let high = max(3.5, bar.download * rise / layout.peak * field.plot)
        let low = bar.upload * rise / layout.peak * field.plot
        let top = field.base - high
        context.fill(field.bar(x: x, top: top, bottom: field.base - 1), with: .color(palette.body(near)))
        context.fill(field.bar(x: x, top: top, bottom: top + 2.5), with: .color(palette.cap(near)))
        guard low > 0 else { return }
        let bottom = field.base + 3 + low
        context.fill(field.bar(x: x, top: field.base + 3, bottom: bottom), with: .color(palette.upload(near)))
        context.fill(field.bar(x: x, top: bottom - 2, bottom: bottom), with: .color(palette.uploadCap))
    }
}

private struct BarPalette {
    let old: Color
    let uploadCap: Color
    private let data: Color

    init(environment: EnvironmentValues) {
        old = Color(Theme.Stage.bar.resolve(in: environment))
        uploadCap = Color(Theme.control.resolve(in: environment))
        data = Color(Theme.data.resolve(in: environment))
    }

    func body(_ near: Double) -> Color { old.mix(with: data, by: pow(near, 2.4)) }
    func cap(_ near: Double) -> Color { uploadCap.mix(with: data, by: min(1, pow(near, 2.4) * 2)) }
    func upload(_ near: Double) -> Color { old.mix(with: uploadCap, by: near) }
}
