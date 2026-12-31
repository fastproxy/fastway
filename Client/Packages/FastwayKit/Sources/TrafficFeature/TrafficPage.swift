import DesignSystem
import Domain
import Foundation
public import Session
public import SwiftUI

enum TrafficRange: Int, CaseIterable {
    case halfMinute = 30, minute = 60, fiveMinutes = 300

    var secondsPerBar: Int { self == .fiveMinutes ? 5 : 1 }
    var aggregation: String { self == .fiveMinutes ? tr("5-second averages") : tr("1-second samples") }

    var title: String {
        switch self {
        case .halfMinute: tr("30 s")
        case .minute: tr("1 min")
        case .fiveMinutes: tr("5 min")
        }
    }

    func axis(pausedAt date: Date?) -> [String] {
        if let date {
            return [rawValue, rawValue / 2, 0].map {
                date.addingTimeInterval(-Double($0)).formatted(date: .omitted, time: .standard)
            }
        }
        return switch self {
        case .halfMinute: [tr("30 s ago"), tr("15 s ago"), tr("Now")]
        case .minute: [tr("60 s ago"), tr("30 s ago"), tr("Now")]
        case .fiveMinutes: [tr("5 min ago"), tr("2.5 min ago"), tr("Now")]
        }
    }
}

public struct TrafficPage: View {
    private let session: SessionStore
    @Bindable private var display: TrafficDisplay

    public init(session: SessionStore, display: TrafficDisplay) {
        self.session = session
        self.display = display
    }

    public var body: some View {
        TrafficContent(session: session, display: display)
            .navigationTitle(tr("Traffic"))
            .toolbar {
                ToolbarItem {
                    Picker(tr("Time Range"), selection: $display.range) {
                        ForEach(TrafficRange.allCases, id: \.self) { Text($0.title).tag($0) }
                    }
                    .toolbarSegments(isEnabled: session.phase.isOnline)
                    .help(tr("Time Range"))
                }
                ToolbarSpacer(.fixed)
                ToolbarItem {
                    Button(
                        display.isPaused ? tr("Resume Display") : tr("Pause Display"),
                        systemImage: display.isPaused ? "play" : "pause"
                    ) { display.togglePause(session: session) }
                        .help(display.isPaused ? tr("Resume Display") : tr("Pause Display"))
                        .disabled(!session.phase.isOnline)
                }
            }
    }
}

private struct TrafficContent: View {
    let session: SessionStore
    let display: TrafficDisplay

    var body: some View {
        let range = display.range
        let readings = display.readings(for: session)
        let window = SpeedWindow(
            readings.samples.map { SpeedBar(date: $0.date, download: $0.download, upload: $0.upload) },
            duration: range.rawValue, secondsPerBar: range.secondsPerBar
        )
        return VStack(spacing: 0) {
            headline(readings)
            SpeedField(phase: .live, window: window, below: 68, showsGrid: true, text: text(readings, range: range))
                .padding(.top, 10)
            HStack(spacing: 20) {
                total(tr("Total Downloaded"), .bytes(readings.counters.downloaded))
                total(tr("Total Uploaded"), .bytes(readings.counters.uploaded))
                total(tr("Peak Download (1 s)"), .rate(window.peakDownload))
                total(tr("Peak Upload (1 s)"), .rate(window.peakUpload))
            }
            .padding(.horizontal, Theme.Spacing.page)
            .padding(.vertical, Theme.Spacing.page)
        }
        .padding(.top, 8)
    }

    private func headline(_ readings: TrafficReadings) -> some View {
        let sample = readings.samples.last
        return HStack(alignment: .lastTextBaseline, spacing: 36) {
            reading(tr("Download"), symbol: "arrow.down", color: Theme.data) {
                RateNumber(sample?.download ?? 0, size: 64, unitSize: 14, spacing: 8)
            }
            reading(tr("Upload"), symbol: "arrow.up", color: Theme.Text.tertiary) {
                RateNumber(sample?.upload ?? 0, size: 34, unitSize: 14, spacing: 8)
            }
            if let latency = readings.latency {
                reading(tr("Route Latency"), symbol: "timer", color: Theme.Text.tertiary) {
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        DisplayNumber(String(latency), size: 34)
                        Text(verbatim: "ms").font(.display(14)).foregroundStyle(Theme.Text.secondary)
                    }
                }
            }
            Spacer(minLength: 0)
        }
        .padding(.horizontal, Theme.Spacing.page)
    }

    private func reading(_ title: String, symbol: String, color: Color, @ViewBuilder value: () -> some View) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            Label {
                Text(title).foregroundStyle(Theme.Text.secondary)
            } icon: {
                Image(systemName: symbol).foregroundStyle(color)
            }
            .labelStyle(.titleAndIcon)
            value()
        }
        .fixedSize()
        .accessibilityElement(children: .combine)
    }

    private func total(_ title: String, _ quantity: ScaledQuantity) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title).font(.callout).foregroundStyle(Theme.Text.secondary)
            HStack(alignment: .firstTextBaseline, spacing: 5) {
                Text(quantity.value).font(.display(22)).monospacedDigit()
                Text(quantity.unit).foregroundStyle(Theme.Text.secondary)
            }
        }
        .lineLimit(1)
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .combine)
    }

    private func text(_ readings: TrafficReadings, range: TrafficRange) -> SpeedFieldText {
        let download = ScaledQuantity.rate(readings.samples.last?.download ?? 0).text
        let upload = ScaledQuantity.rate(readings.samples.last?.upload ?? 0).text
        let pausedAt = display.frozen?.date
        var caption = range.aggregation
        if let pausedAt {
            let time = pausedAt.formatted(date: .omitted, time: .standard)
            caption = tr("Paused at \(time)") + "  ·  " + caption
        }
        return SpeedFieldText(
            title: tr("Traffic over time"), download: tr("Download"), upload: tr("Upload"), seconds: tr("Seconds"),
            summary: tr("Download \(download), upload \(upload)"), axis: range.axis(pausedAt: pausedAt), caption: caption,
            hint: tr("Hover or use the left and right arrows to inspect samples.")
        )
    }
}
