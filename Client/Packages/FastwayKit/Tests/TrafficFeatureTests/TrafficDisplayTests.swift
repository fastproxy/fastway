import Accessibility
@testable import DesignSystem
import Domain
import Fixtures
import Foundation
import Session
import SwiftUI
import Testing
@testable import TrafficFeature

struct TrafficDisplayTests {
    @Test func overviewSlashesMeetTheBaselineBeforeLiveBarsAppear() {
        let layout = FieldLayout(window: SpeedWindow([]), below: 44, axisHeight: 24, showsGrid: false)
        for size in [CGSize(width: 760, height: 270), CGSize(width: 1304, height: 534)] {
            let field = FieldGeometry(size: size, layout: layout)
            let resting = BarFold(progress: 0)
            let first = resting.bar(at: 0, count: layout.span, size: size, field: field).boundingRect
            let last = resting.bar(at: layout.span - 1, count: layout.span, size: size, field: field).boundingRect
            #expect(abs(first.minX - Theme.Spacing.page) < 0.01)
            #expect(abs(last.maxX - (size.width - Theme.Spacing.page)) < 0.01)
            #expect(resting.liveOpacity == 0)
            #expect(BarFold(progress: 1).liveOpacity == 1)

            for step in 0...20 {
                let fold = BarFold(progress: CGFloat(step) / 20)
                for i in [0, layout.span / 2, layout.span - 1] {
                    let rect = fold.bar(at: i, count: layout.span, size: size, field: field).boundingRect
                    #expect(CGRect(origin: .zero, size: size).contains(rect))
                    if fold.liveOpacity > 0 {
                        let x = field.inset + CGFloat(i) * field.step
                        let tick = field.bar(x: x, top: field.base - 4, bottom: field.base - 1).boundingRect
                        #expect(abs(rect.minX - tick.minX) < 0.01 && abs(rect.maxX - tick.maxX) < 0.01)
                        #expect(abs(rect.minY - tick.minY) < 0.01 && abs(rect.maxY - tick.maxY) < 0.01)
                    }
                }
            }
        }
    }

    @Test func aMenuBarReconnectDiscardsPausedReadingsEvenWithoutAWindow() async throws {
        let session = SessionStore(engine: FixtureEngine(), pollInterval: .seconds(60))
        let display = TrafficDisplay()
        await session.start()
        _ = await session.connect()?.value
        defer { try? session.prepareForQuit() }
        display.togglePause(session: session)
        let old = try #require(display.frozen)
        _ = await session.disconnect()?.value
        _ = await session.connect()?.value
        #expect(!display.isPaused(for: session))
        let live = display.readings(for: session)
        #expect(live.connectedSince != old.connectedSince)
        #expect(live.connectedSince == session.connectedSince)
        #expect(live.counters == session.traffic.counters)
        display.togglePause(session: session)
        #expect(display.isPaused(for: session))
    }

    @Test func pausedReadingsSurviveNavigationAndKeepCountersAndLatencyTogether() async throws {
        let session = SessionStore(engine: FixtureEngine(), pollInterval: .seconds(60))
        let display = TrafficDisplay()
        display.togglePause(session: session)
        #expect(!display.isPaused(for: session))

        await session.start()
        _ = await session.connect()?.value
        session.traffic.recordGap()
        display.range = .fiveMinutes
        display.togglePause(session: session)
        let first = try #require(display.frozen)

        _ = await session.select(node: "🇯🇵 东京 01", in: "AUTO")?.value
        session.traffic.recordGap()
        let afterReturn = display.readings(for: session)
        #expect(display.range == .fiveMinutes)
        #expect(afterReturn.date == first.date)
        #expect(afterReturn.samples == first.samples)
        #expect(afterReturn.counters == first.counters)
        #expect(afterReturn.latency == first.latency)
        #expect(afterReturn.latency != session.currentNode?.milliseconds)
        #expect(afterReturn.counters != session.traffic.counters)
        #expect(display.range.axis(pausedAt: first.date).last == first.date.formatted(date: .omitted, time: .standard))

        display.resume()
        let live = display.readings(for: session)
        #expect(live.samples == session.traffic.samples)
        #expect(live.counters == session.traffic.counters)
        #expect(live.latency == session.currentNode?.milliseconds)
        session.disconnect()
    }

    @Test func fiveSecondAveragesAndOneSecondPeaksUseTheSameTrailingWindow() throws {
        let samples = (0...300).map { index in
            SpeedBar(date: Date(timeIntervalSince1970: Double(index)), download: index == 0 ? 999 : Double(index), upload: 1)
        }
        let window = SpeedWindow(samples, duration: 300, secondsPerBar: 5)
        #expect(window.bars.count == 60)
        #expect(window.bars.first?.download == 3)
        #expect(window.bars.last?.download == 298)
        #expect(window.peakDownload == 300)
        #expect(window.peakUpload == 1)
        #expect(window.bars.suffix(3).map { window.age(of: $0) } == [10, 5, 0])

        let descriptor = SpeedChart(window: window, text: nil).makeChartDescriptor()
        let axis = try #require(descriptor.xAxis as? AXNumericDataAxisDescriptor)
        #expect(axis.range == -300.0...0)
        #expect(descriptor.series.map { $0.dataPoints.count } == [60, 60])
    }

    @Test func missingSecondsDoNotBringOldSamplesIntoTheTimeRange() {
        let dates: [Double] = [10, 70, 72, 90, 100]
        let window = SpeedWindow(
            dates.map { SpeedBar(date: Date(timeIntervalSince1970: $0), download: 1, upload: 1) }, duration: 30
        )
        #expect(window.bars.map { window.age(of: $0) } == [28, 10, 0])
    }

    @Test func uploadDominantSamplesFitAtTheSameScaleAndPointerTracksSlantedBar() {
        let sample = SpeedBar(date: .now, download: 1_000_000, upload: 99_000_000)
        let window = SpeedWindow([sample])
        for (height, below) in [(220.0, 44.0), (430.0, 68.0), (700.0, 68.0)] {
            let layout = FieldLayout(window: window, below: below, axisHeight: 24, showsGrid: true)
            let field = FieldGeometry(size: CGSize(width: 760, height: height), layout: layout)
            let upload = sample.upload / layout.peak * field.plot
            #expect(field.base + 3 + upload < height - 24)
            #expect(field.inset - (upload + 3) * Lean.ratio >= 0)
            let point = CGPoint(x: field.now + field.width / 2 - upload * Lean.ratio, y: field.base + upload)
            #expect(field.slot(at: point) == 0)
        }
    }
}
