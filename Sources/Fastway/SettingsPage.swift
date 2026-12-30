import AppKit
import FastwayCore

enum Defaults {
    static let showMenuSpeed = "showMenuSpeed"
    static let automaticallyRecoverTunnel = "Fastway.AutomaticallyRecoverTUN"
    static let appearance = "appearance"
}

@MainActor
enum Theme: String, CaseIterable {
    case system, light, dark

    static var current: Self {
        Self(rawValue: UserDefaults.standard.string(forKey: Defaults.appearance) ?? "") ?? .system
    }

    func apply() {
        NSApp.appearance = switch self {
        case .system: nil
        case .light: NSAppearance(named: .aqua)
        case .dark: NSAppearance(named: .darkAqua)
        }
    }
}

@MainActor
final class SettingsPage: NSViewController, NSTextFieldDelegate {
    private let model: AppModel
    private let address = NSTextField()
    private let hiddenAddress = UIStyle.label(size: 13, color: UIStyle.muted)
    private let reveal = ActionButton("", symbol: "eye", style: .quiet)
    private let interval = NSTextField()
    private let save = ActionButton("保存", symbol: "checkmark", style: .primary)
    private let profile = UIStyle.label(size: 15, weight: .semibold)
    private let profileHint = UIStyle.caption()
    private let providerDetails = UIStyle.caption()
    private let issue = UIStyle.caption()
    private let importer = ActionButton("导入配置…", symbol: "square.and.arrow.down")
    private let subscriptions = NSPopUpButton()
    private let sourceName = UIStyle.label(weight: .medium)
    private let intervalValue = UIStyle.label(monospaced: true)
    private let minutesLabel = UIStyle.caption("分钟", size: 13)
    private let refresh = ActionButton("立即刷新", symbol: "arrow.clockwise")
    private let speed = NSSwitch()
    private lazy var appearance = UIStyle.segmented(["跟随系统", "浅色", "深色"], width: 78,
                                                     target: self, action: #selector(changeAppearance))
    private var savedSubscription: SubscriptionSetting?
    private var savedInterval = 60
    private var editingSave = false
    private var loadedVersion = 0
    private var validation: String?
    private var revealed = false
    private var usesStandby: Bool { model.catalog?.standbyUntil != nil }
    var onImport: (() -> Void)?
    var onSpeedChange: ((Bool) -> Void)?

    init(model: AppModel) { self.model = model; super.init(nibName: nil, bundle: nil) }
    required init?(coder: NSCoder) { nil }

    override func loadView() {
        let canvas = PageCanvas()
        view = canvas
        let info = Bundle.main.infoDictionary
        let version = info?["CFBundleShortVersionString"] as? String
        let build = info?["CFBundleVersion"] as? String
        let about = UIStyle.caption("Fastway" + (version.map { "  \($0)" } ?? "") + (build.map { "  (\($0))" } ?? ""))
        canvas.add(UIStyle.header("设置", actions: [about]))
        canvas.add(UIStyle.line())
        importer.pressed = { [weak self] in self?.onImport?() }
        let file = UIStyle.row([UIStyle.icon("doc.text", size: 25),
                                UIStyle.column([profile, profileHint], spacing: 5), importer], spacing: 16)
        canvas.add(UIStyle.padded(file, x: 0, y: 4))
        canvas.add(UIStyle.line())
        canvas.add(subscriptionSection())
        canvas.add(UIStyle.line())

        appearance.setAccessibilityLabel("界面外观")
        appearance.selectedSegment = Theme.allCases.firstIndex(of: Theme.current) ?? 0
        speed.setContentHuggingPriority(.required, for: .horizontal)
        appearance.setContentHuggingPriority(.required, for: .horizontal)
        speed.target = self
        speed.action = #selector(toggleSpeed)
        speed.setAccessibilityLabel("在菜单栏显示实时速率")
        let general = UIStyle.column([
            UIStyle.section("外观与菜单栏"),
            preference("circle.lefthalf.filled", title: "界面外观", hint: "跟随系统时，外观会随 macOS 自动切换。", control: appearance),
            preference("speedometer", title: "显示实时速率", hint: "在菜单栏图标旁显示当前下载速率。", control: speed)
        ], spacing: 22)
        canvas.add(general)
        update()
    }

    private func preference(_ icon: String, title: String, hint: String, control: NSView) -> NSView {
        let body = UIStyle.column([UIStyle.label(title, size: 14, weight: .medium), UIStyle.caption(hint)], spacing: 5)
        let image = UIStyle.icon(icon, size: 17, color: UIStyle.muted)
        image.widthAnchor.constraint(equalToConstant: 25).isActive = true
        return UIStyle.row([image, body, control], spacing: 14)
    }

    private func subscriptionSection() -> NSView {
        savedInterval = model.session.store.refreshMinutes
        address.placeholderString = "粘贴订阅地址，自动识别格式"
        address.setAccessibilityLabel("订阅地址")
        interval.stringValue = String(savedInterval)
        interval.alignment = .center
        interval.setAccessibilityLabel("刷新间隔（分钟）")
        interval.widthAnchor.constraint(equalToConstant: 76).isActive = true
        for field in [address, interval] {
            field.delegate = self
            field.isBezeled = true
            field.bezelStyle = .roundedBezel
            field.controlSize = .large
            field.font = .systemFont(ofSize: 13)
            field.usesSingleLineMode = true
            field.target = self
            field.action = #selector(saveSubscription)
        }
        address.setContentHuggingPriority(.defaultLow, for: .horizontal)
        address.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        address.nextKeyView = interval
        interval.nextKeyView = save
        save.pressed = { [weak self] in self?.saveSubscription() }
        refresh.pressed = { [weak self] in
            guard let self, let name = subscriptions.titleOfSelectedItem else { return }
            model.refresh(provider: name)
        }
        reveal.pressed = { [weak self] in
            self?.revealed.toggle()
            self?.updateVisibility()
        }
        UIStyle.popup(subscriptions, label: "订阅源", target: self, action: #selector(updateProvider))
        subscriptions.widthAnchor.constraint(equalToConstant: 210).isActive = true

        sourceName.widthAnchor.constraint(lessThanOrEqualToConstant: 176).isActive = true
        sourceName.setContentCompressionResistancePriority(.init(490), for: .horizontal)
        let source = UIStyle.row([label("订阅源"), subscriptions, sourceName, providerDetails, NSView(), refresh], spacing: 12)
        let location = UIStyle.row([label("订阅地址"), address, hiddenAddress, reveal], spacing: 12)
        let timing = UIStyle.row([label("自动刷新"), interval, minutesLabel, intervalValue,
                                  NSView(), issue, save], spacing: 12)
        source.heightAnchor.constraint(equalToConstant: 36).isActive = true
        location.heightAnchor.constraint(equalToConstant: 36).isActive = true
        timing.heightAnchor.constraint(greaterThanOrEqualToConstant: 36).isActive = true
        issue.isSelectable = true
        issue.maximumNumberOfLines = 2
        issue.lineBreakMode = .byWordWrapping
        issue.preferredMaxLayoutWidth = 402
        issue.alignment = .right
        return UIStyle.column([UIStyle.section("订阅管理"), source, location, timing], spacing: 15)
    }

    private func label(_ text: String) -> NSTextField {
        let field = UIStyle.label(text, size: 13, weight: .medium)
        field.widthAnchor.constraint(equalToConstant: 80).isActive = true
        return field
    }

    func concealSubscription() {
        guard isViewLoaded, revealed else { return }
        if address.currentEditor() != nil { view.window?.makeFirstResponder(nil) }
        revealed = false
        updateVisibility()
    }

    func focusSubscription() {
        _ = view
        if address.isEditable { view.window?.makeFirstResponder(address) }
    }

    func update() {
        guard isViewLoaded else { return }
        let configured = model.subscriptionSettings.map(\.name)
        let active = model.snapshot?.providers.map(\.name) ?? []
        let names = configured + active.filter { !configured.contains($0) }
        let options = names.isEmpty ? ["新订阅"] : names
        if subscriptions.itemTitles != options {
            let selected = subscriptions.titleOfSelectedItem
            subscriptions.removeAllItems()
            subscriptions.addItems(withTitles: options)
            if let selected, names.contains(selected) { subscriptions.selectItem(withTitle: selected) }
        }
        subscriptions.isHidden = names.count <= 1
        subscriptions.isEnabled = !model.profileBusy
        sourceName.isHidden = !subscriptions.isHidden
        sourceName.stringValue = usesStandby ? "备用线路" : names.first ?? "新订阅"
        sourceName.toolTip = names.first
        profile.stringValue = model.profileName ?? "尚未导入配置"
        profile.toolTip = model.profileName
        if usesStandby {
            profileHint.stringValue = model.connection == .disconnected
                ? "此配置使用本机缓存。要更换订阅，请导入其他配置。"
                : "此配置使用本机缓存。断开连接后可导入其他配置。"
        } else if model.connection == .disconnected {
            profileHint.stringValue = model.session.requiresCleanup ? "请先恢复系统代理设置。" : "可导入 YAML 或 JSON 配置文件，或在下方填写订阅。"
        } else {
            profileHint.stringValue = "正在使用此配置。断开连接后可更换配置或编辑订阅。"
        }
        importer.title = model.importing ? "取消导入" : "导入配置…"
        importer.isEnabled = model.canChangeProfile || model.importing
        speed.state = UserDefaults.standard.bool(forKey: Defaults.showMenuSpeed) ? .on : .off
        if editingSave && !model.profileBusy { editingSave = false }
        address.isEditable = model.canChangeProfile && !usesStandby
        address.isSelectable = true
        interval.isEditable = model.canChangeProfile && !usesStandby
        interval.isSelectable = true
        updateProvider()
    }

    private func updateVisibility() {
        let locked = model.connection != .disconnected || usesStandby
        if !locked { revealed = false }
        save.isHidden = locked
        interval.isHidden = locked
        minutesLabel.isHidden = locked
        intervalValue.isHidden = !locked
        let canReveal = locked && savedSubscription != nil
        reveal.isHidden = !canReveal
        reveal.symbolName = revealed ? "eye.slash" : "eye"
        reveal.toolTip = revealed ? "隐藏订阅地址" : "显示订阅地址"
        reveal.setAccessibilityLabel(reveal.toolTip)
        let masked = locked && (!revealed || !canReveal)
        address.isHidden = masked
        hiddenAddress.isHidden = !masked
        if let url = savedSubscription.flatMap({ URL(string: $0.address) }), let host = url.host {
            hiddenAddress.stringValue = "\(host)    /    ••••••••"
        } else {
            hiddenAddress.stringValue = "该配置未提供可编辑的订阅地址"
        }
    }

    @objc private func changeAppearance() {
        guard Theme.allCases.indices.contains(appearance.selectedSegment) else { return }
        let theme = Theme.allCases[appearance.selectedSegment]
        UserDefaults.standard.set(theme.rawValue, forKey: Defaults.appearance)
        theme.apply()
    }

    @objc private func toggleSpeed() { onSpeedChange?(speed.state == .on) }

    func controlTextDidChange(_ notification: Notification) {
        validation = nil
        updateSave()
    }

    @objc private func saveSubscription() {
        view.window?.makeFirstResponder(nil)
        guard save.isEnabled else { return }
        let url = address.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let minutes = Int(interval.stringValue), (1...1440).contains(minutes) else {
            validation = "刷新间隔请输入 1 到 1440 分钟。"
            updateSave()
            return
        }
        if !url.isEmpty {
            guard let parts = URLComponents(string: url), let scheme = parts.scheme?.lowercased(),
                  ["http", "https"].contains(scheme), parts.host != nil else {
                validation = "请输入完整的 HTTP 或 HTTPS 订阅地址。"
                updateSave()
                return
            }
        } else {
            validation = "请先粘贴订阅地址。"
            updateSave()
            return
        }
        validation = nil
        editingSave = true
        model.setSubscription(address: url == savedSubscription?.address ? nil : url,
                              minutes: minutes, provider: savedSubscription?.name)
    }

    private func updateSave() {
        let url = address.currentEditor()?.string ?? address.stringValue
        let minutes = interval.currentEditor()?.string ?? interval.stringValue
        let changed = url.trimmingCharacters(in: .whitespacesAndNewlines) != (savedSubscription?.address ?? "")
            || Int(minutes) != savedInterval
        let empty = url.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        let problem = empty && savedSubscription != nil ? "订阅地址不能为空，原订阅仍保留。" : validation
        save.isEnabled = model.canChangeProfile && !usesStandby && changed && !empty
        save.title = editingSave && model.profileBusy ? "保存中…" : "保存"
        let unsaved = model.connection == .disconnected && changed
        refresh.isEnabled = !unsaved && model.canRefresh(provider: subscriptions.titleOfSelectedItem)
        refresh.toolTip = unsaved ? "请先保存订阅更改" : "刷新当前订阅"
        issue.stringValue = problem ?? model.message ?? ""
        if problem != nil { issue.textColor = UIStyle.danger }
        else if model.isSuccessMessage { issue.textColor = UIStyle.green }
        else { issue.textColor = UIStyle.warning }
        issue.toolTip = issue.stringValue
        issue.isHidden = issue.stringValue.isEmpty
    }

    private func updateProviderFields() {
        let name = subscriptions.titleOfSelectedItem
        let selected = model.subscriptionSettings.first { $0.name == name }
        guard selected != savedSubscription || loadedVersion != model.profileVersion else { return }
        loadedVersion = model.profileVersion
        revealed = false
        savedSubscription = selected
        address.stringValue = selected?.address ?? ""
        savedInterval = selected?.refreshMinutes ?? model.session.store.refreshMinutes
        interval.stringValue = String(savedInterval)
        validation = nil
    }

    @objc private func updateProvider() {
        let name = subscriptions.titleOfSelectedItem
        subscriptions.toolTip = name
        updateProviderFields()
        updateVisibility()
        updateSave()
        let busy = name.map(model.refreshingProviders.contains) ?? false
        let provider = model.catalog?.providers.first { $0.name == name }
        intervalValue.stringValue = provider.map { "每 \($0.refreshSeconds / 60) 分钟" } ?? "—"
        refresh.title = busy ? "刷新中…" : "立即刷新"
        refresh.symbolName = busy ? "hourglass" : "arrow.clockwise"
        refresh.isHidden = usesStandby
        if let until = model.catalog?.standbyUntil {
            let date = Date(timeIntervalSince1970: Double(until))
            providerDetails.stringValue = "截止 " + date.formatted(date: .numeric, time: .shortened)
            providerDetails.toolTip = date.formatted(date: .long, time: .standard)
            intervalValue.stringValue = "已关闭"
            return
        }
        guard let provider, provider.nodes > 0 else {
            providerDetails.stringValue = savedSubscription == nil ? "没有可刷新的订阅源" : "刷新后显示订阅信息"
            providerDetails.toolTip = nil
            return
        }
        var details = ["\(provider.nodes) 个节点"]
        if let skipped = provider.skipped, skipped > 0 {
            details.append("跳过 \(skipped) 条")
        }
        if let usage = provider.usage {
            if usage.total > 0 {
                details.append("已用 \(UIStyle.data(usage.used)) / \(UIStyle.data(usage.total))")
            } else if usage.used > 0 {
                details.append("已用 \(UIStyle.data(usage.used))")
            }
            if usage.expire > 0 {
                let date = Date(timeIntervalSince1970: TimeInterval(usage.expire))
                details.append("\(date.formatted(date: .numeric, time: .omitted)) 到期")
            }
        }
        providerDetails.stringValue = details.joined(separator: "  ·  ")
        providerDetails.toolTip = providerDetails.stringValue
    }
}
