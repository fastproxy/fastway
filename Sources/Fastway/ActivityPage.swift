import AppKit
import FastwayCore

@MainActor
final class ActivityPage: NSViewController {
    private let model: AppModel
    private let metrics = Metrics()
    private let chart = TrafficChart()
    private let empty = EmptyState()
    private let details = NSView()
    private let elapsed = UIStyle.caption(size: 13)
    private let pause = ActionButton("暂停显示", symbol: "pause")
    private let downloaded = UIStyle.label(size: 18, weight: .semibold, monospaced: true)
    private let uploaded = UIStyle.label(size: 18, weight: .semibold, monospaced: true)
    private let peakDown = UIStyle.label(size: 18, weight: .semibold, monospaced: true)
    private let peakUp = UIStyle.label(size: 18, weight: .semibold, monospaced: true)
    private let ranges: [TimeInterval] = [30, 60, 300]
    private lazy var range = UIStyle.segmented(["30 秒", "1 分钟", "5 分钟"], width: 64,
                                                target: self, action: #selector(update))
    private var paused: Reading?
    var onOverview: (() -> Void)?

    private struct Reading {
        let start: Date?
        let snapshot: EngineSnapshot
        let speed: AppModel.Traffic
        let samples: [AppModel.Traffic]
        let time = Date()
    }

    init(model: AppModel) { self.model = model; super.init(nibName: nil, bundle: nil) }
    required init?(coder: NSCoder) { nil }

    override func loadView() {
        view = NSView()
        let heading = UIStyle.header("流量监测", detail: elapsed, actions: [pause])
        pause.pressed = { [weak self] in
            guard let self else { return }
            paused = paused == nil ? reading : nil
            update()
        }
        pause.toolTip = "只暂停图表和数字更新，后台继续采样"
        let container = NSView()
        UIStyle.pin(details, in: container)
        UIStyle.pin(empty, in: container)
        empty.show("chart.xyaxis.line", "还没有流量数据", "连接后可查看实时速率、累计用量和线路延迟。", pressed: onOverview)
        UIStyle.page([heading, container], in: view)
        range.setAccessibilityLabel("流量图时间范围")
        range.selectedSegment = 1
        let legend = UIStyle.row([UIStyle.label("实时速率", size: 16, weight: .semibold),
                                  key("下载", UIStyle.green), key("上传", UIStyle.blue), NSView(), range], spacing: 19)
        let totals = UIStyle.row([
            metric("累计下载", downloaded), metric("累计上传", uploaded),
            metric("区间下载峰值", peakDown), metric("区间上传峰值", peakUp)
        ], spacing: 12)
        totals.distribution = .fillEqually
        let content = UIStyle.column([UIStyle.line(), UIStyle.padded(metrics, x: 0, y: 4),
                                      UIStyle.line(), legend, chart, UIStyle.line(), totals], spacing: 22)
        content.distribution = .fill
        chart.heightAnchor.constraint(greaterThanOrEqualToConstant: 170).isActive = true
        totals.heightAnchor.constraint(equalToConstant: 64).isActive = true
        UIStyle.pin(content, in: details)
        update()
    }

    private func key(_ label: String, _ color: NSColor) -> NSView {
        let line = Surface(color, radius: 1.5)
        line.widthAnchor.constraint(equalToConstant: 18).isActive = true
        line.heightAnchor.constraint(equalToConstant: 3).isActive = true
        return UIStyle.row([line, UIStyle.caption(label)], spacing: 7)
    }

    private func metric(_ label: String, _ value: NSTextField) -> NSView {
        UIStyle.column([UIStyle.caption(label, size: 13), value], spacing: 8)
    }

    private var reading: Reading? {
        model.snapshot.map { Reading(start: model.connectedSince, snapshot: $0, speed: model.speed, samples: model.samples) }
    }

    @objc func update() {
        guard isViewLoaded else { return }
        if paused?.start != model.connectedSince || model.snapshot == nil { paused = nil }
        details.isHidden = model.snapshot == nil
        pause.isHidden = details.isHidden
        empty.isHidden = !details.isHidden
        guard let data = paused ?? reading else { elapsed.stringValue = ""; return }
        elapsed.stringValue = paused == nil ? "已连接  \(UIStyle.duration(since: data.start, now: data.time))" : "已暂停显示"
        pause.title = paused == nil ? "暂停显示" : "继续显示"
        pause.symbolName = paused == nil ? "pause" : "play.fill"
        let span = ranges[max(0, range.selectedSegment)]
        let newest = data.samples.last?.sampledAt ?? data.time
        let points = data.samples.filter { newest.timeIntervalSince($0.sampledAt) <= span }
        metrics.update(snapshot: data.snapshot, speed: data.speed, samples: points)
        downloaded.stringValue = UIStyle.data(data.snapshot.downloadTotal)
        uploaded.stringValue = UIStyle.data(data.snapshot.uploadTotal)
        peakDown.stringValue = points.map(\.down).max().map { UIStyle.rate($0) } ?? "—"
        peakUp.stringValue = points.map(\.up).max().map { UIStyle.rate($0) } ?? "—"
        chart.present(points, span: span)
    }
}
