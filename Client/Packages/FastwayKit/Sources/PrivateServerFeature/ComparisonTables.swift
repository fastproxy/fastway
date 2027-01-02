import DesignSystem
import Domain
import Foundation
import SwiftUI

nonisolated struct ComparisonRow: Identifiable {
    let item: PrivateProtocol
    let isSelected: Bool

    var id: String { item.id }
    var sample: PrivateMeasurement? { item.latest }
    var download: Double { sample?.downloadMbps ?? -1 }
    var upload: Double { sample?.uploadMbps ?? -1 }
    var firstByte: Double { sample?.firstByteMilliseconds ?? .infinity }
    var jitter: Double { sample?.jitterMilliseconds ?? .infinity }
    var success: Double { sample?.successRate ?? -1 }
    var reuse: Double { sample?.reuseRate ?? -1 }

    var activity: String {
        guard let port = item.udpPort else { return connections }
        return "UDP \(port)\n" + connections
    }

    private var connections: String {
        guard item.attempts > 0 else { return tr("No connections") }
        let reuse = item.successes > 0 ? percent(Double(item.reused) / Double(item.successes)) : "—"
        let counts = tr("Successful connections: \(item.successes)/\(item.attempts)") + " · " + tr("Reuse") + " " + reuse
        guard let failure = item.lastFailure else { return counts }
        return counts + "\n" + tr("Last failure: \(failure.title)")
    }
}

struct ComparisonTable: View {
    let status: PrivateServerStatus
    @Binding var selection: Set<PrivateProtocol.ID>
    let showHistory: (PrivateProtocol.ID) -> Void
    @Binding var order: [KeyPathComparator<ComparisonRow>]
    @State private var width: CGFloat = 0

    var body: some View {
        let rows = status.protocols.map {
            ComparisonRow(item: $0, isSelected: status.usesProtocol($0.id))
        }.sorted(using: order)
        let peak = max(1, rows.map(\.download).max() ?? 1)
        let isWide = width >= MeasurementCells.wideWidth
        Group {
            if rows.isEmpty {
                EmptyState(symbol: "clock", title: tr("No Test Results"))
            } else {
                DataList(rows, columns: columns(isWide: isWide), selection: .multiple($selection), order: $order) { row in
                    HStack(spacing: 6) {
                        Text(row.item.name)
                            .fontWeight(.medium)
                            .foregroundColor(Theme.Text.primary)
                            .help(row.item.name + "\n" + row.activity)
                            .accessibilityValue(row.activity)
                        if row.isSelected { CellSymbol("checkmark").accessibilityLabel(tr("Used for new connections")) }
                    }
                    .lineLimit(1)
                    MeasurementCells(sample: row.sample, peak: peak, isHighlighted: row.isSelected, isWide: isWide)
                }
                .typeSelect(\.item.name)
                .menu { rows in rows.count == 1 ? [DataAction(tr("Show Test History")) { showHistory(rows[0].id) }] : [] }
                .onOpen { showHistory($0.id) }
            }
        }
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
    }

    private func columns(isWide: Bool) -> [DataColumn<ComparisonRow>] {
        var columns: [DataColumn<ComparisonRow>] = [
            DataColumn(tr("Protocol")), DataColumn(tr("Result"), width: 104),
            DataColumn(tr("Download Mbps"), width: 156, alignment: .trailing, sort: KeyPathComparator(\.download, order: .reverse)),
            DataColumn(tr("Upload Mbps"), width: 88, alignment: .trailing, sort: KeyPathComparator(\.upload, order: .reverse)),
            DataColumn(tr("First Byte ms"), width: 88, alignment: .trailing, sort: KeyPathComparator(\.firstByte)),
            DataColumn(tr("Success"), width: 62, alignment: .trailing, sort: KeyPathComparator(\.success, order: .reverse))
        ]
        if isWide {
            columns.append(DataColumn(tr("Jitter ms"), width: 70, alignment: .trailing, sort: KeyPathComparator(\.jitter)))
            columns.append(DataColumn(tr("Reuse"), width: 60, alignment: .trailing, sort: KeyPathComparator(\.reuse, order: .reverse)))
        }
        return columns
    }
}

struct HistoryTable: View {
    let item: PrivateProtocol?
    @State private var width: CGFloat = 0

    var body: some View {
        let samples = Array((item?.history ?? []).reversed())
        let peak = max(1, samples.compactMap(\.downloadMbps).max() ?? 1)
        let isWide = width >= MeasurementCells.wideWidth
        Group {
            if samples.isEmpty {
                EmptyState(symbol: "clock", title: tr("No Test Results"))
            } else {
                DataList(samples, columns: columns(isWide: isWide)) { sample in
                    Text(tested(sample.date))
                        .font(.body.monospacedDigit())
                        .foregroundColor(Theme.Text.primary)
                        .lineLimit(1)
                    MeasurementCells(sample: sample, peak: peak, isHighlighted: sample.id == samples.first?.id, isWide: isWide)
                }
            }
        }
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
    }

    private func tested(_ date: Date) -> String {
        date.formatted(.dateTime.month().day().hour().minute().second())
    }

    private func columns(isWide: Bool) -> [DataColumn<PrivateMeasurement>] {
        var columns: [DataColumn<PrivateMeasurement>] = [
            DataColumn(tr("Tested")), DataColumn(tr("Result"), width: 104),
            DataColumn(tr("Download Mbps"), width: 156, alignment: .trailing),
            DataColumn(tr("Upload Mbps"), width: 88, alignment: .trailing),
            DataColumn(tr("First Byte ms"), width: 88, alignment: .trailing),
            DataColumn(tr("Success"), width: 62, alignment: .trailing)
        ]
        if isWide {
            columns.append(DataColumn(tr("Jitter ms"), width: 70, alignment: .trailing))
            columns.append(DataColumn(tr("Reuse"), width: 60, alignment: .trailing))
        }
        return columns
    }
}

private struct MeasurementCells: View {
    static let wideWidth: CGFloat = 980
    let sample: PrivateMeasurement?
    let peak: Double
    let isHighlighted: Bool
    let isWide: Bool

    var body: some View {
        OutcomeCell(sample: sample)
        SpeedCell(value: sample?.downloadMbps, peak: peak, isSelected: isHighlighted)
        value(number(sample?.uploadMbps, digits: 2))
        value(number(sample?.firstByteMilliseconds, digits: 0))
        value(percent(sample?.successRate))
        if isWide {
            value(number(sample?.jitterMilliseconds, digits: 0))
            value(percent(sample?.reuseRate))
        }
    }

    private func value(_ text: String) -> some View {
        CellText(text, isMuted: text == "—")
    }
}

private struct SpeedCell: View {
    let value: Double?
    let peak: Double
    let isSelected: Bool
    @Environment(\.backgroundProminence) private var prominence

    var body: some View {
        HStack(spacing: 10) {
            GeometryReader { geometry in
                if let value {
                    Slash()
                        .fill(prominence == .increased ? Theme.Text.onAccent : isSelected ? Theme.data : Theme.control)
                        .frame(width: max(12, geometry.size.width * value / peak), height: 10)
                        .frame(maxHeight: .infinity)
                }
            }
            .accessibilityHidden(true)
            CellText(number(value, digits: 2), isMuted: value == nil).frame(width: 56, alignment: .trailing)
        }
    }
}

private struct OutcomeCell: View {
    let sample: PrivateMeasurement?

    var body: some View {
        if let sample {
            if let failure = sample.failure {
                StatusLabel(failure.title, tone: failure == .cancelled ? .inactive : .error).lineLimit(1)
            } else if sample.isComplete {
                StatusLabel(tr("Passed"), tone: .success).lineLimit(1)
            } else {
                StatusLabel(tr("Incomplete"), tone: .warning).lineLimit(1)
            }
        } else {
            CellText(tr("Not Tested"), isMuted: true)
        }
    }
}
