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
        let isWide = width >= wideTableWidth
        Group {
            if rows.isEmpty {
                EmptyState(symbol: "clock", title: tr("No Test Results"))
            } else {
                DataList("private.comparison", rows: rows, columns: columns(isWide: isWide), selection: .multiple($selection), order: $order) { row in
                    let name: [DataElement] = row.isSelected
                        ? [.text(row.item.name, .strong), .symbol("checkmark", .accent)] : [.text(row.item.name, .strong)]
                    let states = row.isSelected ? [tr("Used for new connections"), row.activity] : [row.activity]
                    return [DataCell(
                        name, help: ([row.item.name] + states).joined(separator: "\n"),
                        label: ([row.item.name] + states).joined(separator: ", ")
                    )] + measurementCells(row.sample, peak: peak, isHighlighted: row.isSelected, isWide: isWide)
                }
                .facts { protocolFacts($0.item) }
                .typeSelect(\.item.name)
                .onCopy(copyText)
                .menu { rows in
                    let copy = DataAction(tr("Copy")) { Pasteboard.copy(copyText(rows)) }
                    return rows.count == 1 ? [DataAction(tr("Show Test History")) { showHistory(rows[0].id) }, .divider, copy] : [copy]
                }
                .onOpen { showHistory($0.id) }
            }
        }
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
    }

    private func columns(isWide: Bool) -> [DataColumn<ComparisonRow>] {
        var columns: [DataColumn<ComparisonRow>] = [
            DataColumn("protocol", tr("Protocol"), width: .fill(180, min: 130, weight: 2)), DataColumn("result", tr("Result"), width: .sized(108, min: 72)),
            DataColumn("download", tr("Download Mbps"), width: .fill(150, min: 96), alignment: .trailing, sort: KeyPathComparator(\.download, order: .reverse)),
            DataColumn("upload", tr("Upload Mbps"), width: .sized(88, min: 64), alignment: .trailing, sort: KeyPathComparator(\.upload, order: .reverse)),
            DataColumn("firstByte", tr("First Byte ms"), width: .sized(88, min: 64), alignment: .trailing, sort: KeyPathComparator(\.firstByte)),
            DataColumn("success", tr("Success"), width: .sized(64, min: 52), alignment: .trailing, sort: KeyPathComparator(\.success, order: .reverse))
        ]
        if isWide {
            columns.append(DataColumn("jitter", tr("Jitter ms"), width: .sized(72, min: 56), alignment: .trailing, sort: KeyPathComparator(\.jitter)))
            columns.append(DataColumn("reuse", tr("Reuse"), width: .sized(64, min: 52), alignment: .trailing, sort: KeyPathComparator(\.reuse, order: .reverse)))
        }
        return columns
    }
}

struct HistoryTable: View {
    let item: PrivateProtocol?
    @State private var selection: PrivateMeasurement.ID?
    @State private var width: CGFloat = 0

    var body: some View {
        let samples = Array((item?.history ?? []).reversed())
        let peak = max(1, samples.compactMap(\.downloadMbps).max() ?? 1)
        let isWide = width >= wideTableWidth
        Group {
            if samples.isEmpty {
                EmptyState(symbol: "clock", title: tr("No Test Results"))
            } else {
                DataList("private.history", rows: samples, columns: columns(isWide: isWide), selection: .single($selection)) { sample in
                    [DataCell(.text(testedText(sample.date)))]
                        + measurementCells(sample, peak: peak, isHighlighted: sample.id == samples.first?.id, isWide: isWide)
                }
                .facts(measurementFacts)
                .onCopy(copyText)
                .menu { samples in [DataAction(tr("Copy")) { Pasteboard.copy(copyText(samples)) }] }
            }
        }
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
    }

    private func columns(isWide: Bool) -> [DataColumn<PrivateMeasurement>] {
        var columns: [DataColumn<PrivateMeasurement>] = [
            DataColumn("tested", tr("Tested"), width: .fill(180, min: 130, weight: 2)), DataColumn("result", tr("Result"), width: .sized(108, min: 72)),
            DataColumn("download", tr("Download Mbps"), width: .fill(150, min: 96), alignment: .trailing),
            DataColumn("upload", tr("Upload Mbps"), width: .sized(88, min: 64), alignment: .trailing),
            DataColumn("firstByte", tr("First Byte ms"), width: .sized(88, min: 64), alignment: .trailing),
            DataColumn("success", tr("Success"), width: .sized(64, min: 52), alignment: .trailing)
        ]
        if isWide {
            columns.append(DataColumn("jitter", tr("Jitter ms"), width: .sized(72, min: 56), alignment: .trailing))
            columns.append(DataColumn("reuse", tr("Reuse"), width: .sized(64, min: 52), alignment: .trailing))
        }
        return columns
    }
}

private func copyText(_ rows: [ComparisonRow]) -> String {
    rows.map { row in ([row.item.name] + protocolFacts(row.item).map(\.text)).joined(separator: "\n") }.joined(separator: "\n\n")
}

private func copyText(_ samples: [PrivateMeasurement]) -> String {
    samples.map { sample in ([testedText(sample.date)] + measurementFacts(sample).map(\.text)).joined(separator: "\n") }
        .joined(separator: "\n\n")
}

private func protocolFacts(_ item: PrivateProtocol) -> [DataFact] {
    var facts = item.latest.map { sample in
        [DataFact(tr("Tested"), testedText(sample.date))] + measurementFacts(sample)
    } ?? []
    facts.append(DataFact(tr("Successful Connections"), item.attempts > 0 ? "\(item.successes)/\(item.attempts)" : "—"))
    if let failure = item.lastFailure { facts.append(DataFact(tr("Last Failure"), failure.title)) }
    if let port = item.udpPort { facts.append(DataFact(tr("UDP Port"), String(port))) }
    return facts
}

private func measurementFacts(_ sample: PrivateMeasurement) -> [DataFact] {
    var facts = [
        DataFact(tr("Successful Requests"), "\(sample.successes)/\(sample.attempts)"),
        DataFact(tr("Reuse"), percent(sample.reuseRate)),
        DataFact(tr("Jitter ms"), number(sample.jitterMilliseconds, digits: 1)),
        DataFact(tr("First Byte ms"), number(sample.firstByteMilliseconds, digits: 1))
    ]
    if let failure = sample.failure { facts.append(DataFact(tr("Failure"), failure.title)) }
    return facts
}

private func testedText(_ date: Date) -> String {
    date.formatted(.dateTime.month().day().hour().minute().second())
}

private let wideTableWidth: CGFloat = 980

private func measurementCells(_ sample: PrivateMeasurement?, peak: Double, isHighlighted: Bool, isWide: Bool) -> [DataCell] {
    func value(_ text: String) -> DataCell { DataCell(.text(text, .body, text == "—" ? .secondary : .primary)) }
    var cells = [outcomeCell(sample), speedCell(sample?.downloadMbps, peak: peak, isHighlighted: isHighlighted)]
    cells.append(value(number(sample?.uploadMbps, digits: 2)))
    cells.append(value(number(sample?.firstByteMilliseconds, digits: 0)))
    cells.append(value(percent(sample?.successRate)))
    if isWide {
        cells.append(value(number(sample?.jitterMilliseconds, digits: 0)))
        cells.append(value(percent(sample?.reuseRate)))
    }
    return cells
}

private func speedCell(_ value: Double?, peak: Double, isHighlighted: Bool) -> DataCell {
    guard let value else { return DataCell(.text("—", .body, .secondary)) }
    return DataCell(.bar(value / peak, isHighlighted ? .series : .control), .text(number(value, digits: 2), minimum: 56), spacing: 10)
}

private func outcomeCell(_ sample: PrivateMeasurement?) -> DataCell {
    guard let sample else { return DataCell(.text(tr("Not Tested"), .body, .secondary)) }
    if let failure = sample.failure {
        return DataCell(DataElement.status(failure.title, failure == .cancelled ? .inactive : .error))
    }
    return DataCell(sample.isComplete ? DataElement.status(tr("Passed"), .success) : DataElement.status(tr("Incomplete"), .warning))
}
