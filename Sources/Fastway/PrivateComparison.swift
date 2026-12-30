import AppKit
import FastwayCore

struct PrivateComparison: Equatable {
    let id: String
    let label: String
    let selected: Bool
    let sample: PrivateTransports.Sample?

    enum Order: Int, CaseIterable {
        case original, download, upload, firstByte, jitter, success

        var title: String {
            switch self {
            case .original: "默认排序"
            case .download: "下载最快"
            case .upload: "上传最快"
            case .firstByte: "首字节最快"
            case .jitter: "波动最小"
            case .success: "成功率最高"
            }
        }

        func value(_ sample: PrivateTransports.Sample?) -> Double {
            guard let sample else { return -.infinity }
            switch self {
            case .original: return 0
            case .download: return sample.downloadMbps ?? -.infinity
            case .upload: return sample.uploadMbps ?? -.infinity
            case .firstByte: return -(sample.ttfbMs ?? .infinity)
            case .jitter: return -(sample.jitterMs ?? .infinity)
            case .success: return sample.attempts > 0 ? Double(sample.successes) / Double(sample.attempts) : -.infinity
            }
        }
    }

    static func rows(_ snapshot: PrivateTransports, order: Order, history: PrivateTransports.Row?) -> [Self] {
        if let history {
            return history.history.reversed().map { sample in
                let date = Date(timeIntervalSince1970: sample.at).formatted(.dateTime.month().day().hour().minute().second())
                return Self(id: history.id, label: date, selected: false, sample: sample)
            }
        }
        let active = snapshot.activeIDs
        let rows = snapshot.rows.map {
            Self(id: $0.id, label: $0.label, selected: active.contains($0.id), sample: $0.history.last)
        }
        return order == .original ? rows : rows.sorted { order.value($0.sample) > order.value($1.sample) }
    }

    static func percentage(_ value: Int, of total: Int) -> String {
        guard total > 0 else { return "—" }
        return String(format: "%.0f%%", Double(value) * 100 / Double(total))
    }

    static func failure(_ code: String) -> String {
        switch code {
        case "tcp": "TCP 失败"
        case "tls": "TLS 失败"
        case "quic": "QUIC 失败"
        case "connect": "目标连接失败"
        case "unavailable": "不可用"
        case "timeout": "超时"
        case "dns": "解析失败"
        case "https": "HTTPS 失败"
        case "response": "响应异常"
        case "transfer": "传输失败"
        case "cancelled": "已取消"
        default: "未成功"
        }
    }
}

@MainActor
final class ComparisonCell: ListCell {
    private static let widths: [CGFloat?] = [nil, 72, 72, 67, 59, 52, 52, 84]
    private let marker = UIStyle.icon("checkmark.circle.fill", size: 14)
    private let name = UIStyle.label(weight: .medium)
    private let values = (0..<6).map { _ in UIStyle.label(monospaced: true) }
    private let outcome = UIStyle.caption()

    static func heading(first: NSTextField) -> NSStackView {
        let titles = ["下载 Mbps", "上传 Mbps", "首字节 ms", "波动 ms", "成功率", "复用率", "结果"]
        let labels = titles.map { UIStyle.label($0, size: 12, weight: .medium, color: UIStyle.muted) }
        for label in labels { label.alignment = .right }
        labels[5].toolTip = "本轮测速中复用已认证连接的次数，占成功连接的比例"
        return ListPane.columns([first] + labels, widths: widths, spacing: 12)
    }

    override init(frame: NSRect) {
        super.init(frame: frame)
        for field in values + [outcome] { field.alignment = .right }
        let title = UIStyle.row([marker, name], spacing: 7)
        setContents(ListPane.columns([title] + values + [outcome], widths: Self.widths, spacing: 12))
    }

    required init?(coder: NSCoder) { nil }

    func update(_ row: PrivateComparison) {
        let sample = row.sample
        marker.isHidden = !row.selected
        name.textColor = row.selected ? UIStyle.green : UIStyle.ink
        name.stringValue = row.label
        name.toolTip = row.selected ? "\(row.label) · 当前策略使用此协议" : row.label
        name.setAccessibilityLabel(name.toolTip)
        for (index, value) in [sample?.downloadMbps, sample?.uploadMbps, sample?.ttfbMs, sample?.jitterMs].enumerated() {
            values[index].stringValue = value.map { String(format: index < 2 ? "%.2f" : "%.0f", $0) } ?? "—"
            values[index].toolTip = values[index].stringValue
        }
        values[4].stringValue = sample.map { PrivateComparison.percentage($0.successes, of: $0.attempts) } ?? "—"
        values[5].stringValue = sample.map { PrivateComparison.percentage($0.reused, of: $0.successes) } ?? "—"
        values[4].toolTip = sample.map { "成功 \($0.successes) / \($0.attempts)" }
        values[5].toolTip = sample.map { "复用 \($0.reused) / \($0.successes)" }
        outcome.textColor = sample?.failure == nil ? UIStyle.muted : UIStyle.warning
        outcome.stringValue = sample.map { measurement in
            if let error = measurement.failure { return PrivateComparison.failure(error) }
            return measurement.successes == measurement.attempts && measurement.attempts > 0 ? "成功" : "未完成"
        } ?? "未测速"
        outcome.toolTip = sample.map { Date(timeIntervalSince1970: $0.at).formatted(date: .abbreviated, time: .standard) }
    }
}
