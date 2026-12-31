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
    private let add = ActionButton("新增订阅", symbol: "plus")
    private let remove = ActionButton("移除订阅…", symbol: "trash", style: .quiet)
    private let cancel = ActionButton("取消", style: .quiet)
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
    private lazy var policy = UIStyle.segmented(["测速优选", "自适应"], width: 82, target: self,
                                                action: #selector(changePolicy))
    private lazy var policyRow = UIStyle.row([
        label("选路策略"), policy, UIStyle.caption("自适应只拨一条线路，自动跳过故障节点。测速优选最多并发尝试 3 个节点。")
    ], spacing: 12)
    private let speed = NSSwitch()
    private lazy var appearance = UIStyle.segmented(["跟随系统", "浅色", "深色"], width: 78,
                                                     target: self, action: #selector(changeAppearance))
    private var savedSubscription: SubscriptionSetting?
    private var savedInterval = 60
    private var adding = false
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
        add.pressed = { [weak self] in
            guard let self else { return }
            adding = true
            update()
            focusSubscription()
        }
        remove.pressed = { [weak self] in self?.confirmRemoval() }
        cancel.pressed = { [weak self] in
            guard let self else { return }
            view.window?.makeFirstResponder(nil)
            adding = false
            loadedVersion = -1
            update()
        }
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
        policy.setAccessibilityLabel("选路策略")
        policy.setContentHuggingPriority(.required, for: .horizontal)
        policy.toolTip = "对全部订阅生效。自适应根据探测、建连耗时和下载速度选择新连接。全部故障时等待探测恢复。"

        sourceName.widthAnchor.constraint(lessThanOrEqualToConstant: 176).isActive = true
        sourceName.setContentCompressionResistancePriority(.init(490), for: .horizontal)
        let source = UIStyle.row([label("订阅源"), subscriptions, sourceName, providerDetails, NSView(), refresh], spacing: 12)
        let location = UIStyle.row([label("订阅地址"), address, hiddenAddress, reveal], spacing: 12)
        let timing = UIStyle.row([label("自动刷新"), interval, minutesLabel, intervalValue,
                                  NSView(), issue, cancel, save], spacing: 12)
        source.heightAnchor.constraint(equalToConstant: 36).isActive = true
        location.heightAnchor.constraint(equalToConstant: 36).isActive = true
        timing.heightAnchor.constraint(greaterThanOrEqualToConstant: 36).isActive = true
        issue.isSelectable = true
        issue.maximumNumberOfLines = 2
        issue.lineBreakMode = .byWordWrapping
        issue.preferredMaxLayoutWidth = 402
        issue.alignment = .right
        return UIStyle.column([UIStyle.section("订阅管理", actions: [remove, add]), source, location, timing, policyRow], spacing: 15)
    }

    @objc private func changePolicy() {
        guard policy.isEnabled, let current = savedSubscription?.autoPolicy else { return }
        let next: AutoPolicy = policy.selectedSegment == 1 ? .adaptive : .urlTest
        if next != current { model.setAutoPolicy(next) }
    }

    private func confirmRemoval() {
        guard let source = savedSubscription, model.canChangeProfile else { return }
        guard confirm("移除「\(source.name)」？", action: "移除订阅",
                      detail: "此配置将停止刷新该订阅，也不再使用它的节点。其他订阅保持不变。") else { return }
        model.removeSubscription(provider: source.name)
    }

    private func confirm(_ message: String, action: String, detail: String) -> Bool {
        let version = model.profileVersion
        let alert = NSAlert()
        alert.messageText = message
        alert.informativeText = detail
        alert.addButton(withTitle: "取消")
        alert.addButton(withTitle: action).hasDestructiveAction = true
        return alert.runModal() == .alertSecondButtonReturn && version == model.profileVersion && model.canChangeProfile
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
        guard address.isEditable else { return }
        revealed = true
        updateVisibility()
        view.window?.makeFirstResponder(address)
    }

    func update() {
        guard isViewLoaded else { return }
        let configured = model.subscriptionSettings.map(\.name)
        let active = model.snapshot?.providers.map(\.name) ?? []
        let names = configured + active.filter { !configured.contains($0) }
        let options = names.isEmpty ? ["新订阅"] : names
        if subscriptions.itemTitles != options {
            let previous = Set(subscriptions.itemTitles)
            let newSource = adding && editingSave ? configured.first { !previous.contains($0) } : nil
            let selected = newSource ?? subscriptions.titleOfSelectedItem
            subscriptions.removeAllItems()
            subscriptions.addItems(withTitles: options)
            if let selected, names.contains(selected) { subscriptions.selectItem(withTitle: selected) }
        }
        if model.connection != .disconnected || loadedVersion != model.profileVersion { adding = false }
        if model.connection.changing { revealed = false }
        subscriptions.isHidden = adding || names.count <= 1
        sourceName.isHidden = !subscriptions.isHidden
        let placeholder = model.profileName == nil ? "新订阅" : "未配置"
        sourceName.stringValue = usesStandby ? "备用线路" : (adding ? "新订阅" : names.first ?? placeholder)
        sourceName.toolTip = sourceName.stringValue
        profile.stringValue = model.profileName ?? "尚未导入配置"
        profile.toolTip = model.profileName
        if usesStandby {
            profileHint.stringValue = model.connection == .disconnected
                ? "此配置使用本机缓存。要更换订阅，请导入其他配置。"
                : "此配置使用本机缓存。断开连接后可导入其他配置。"
        } else if model.connection == .disconnected {
            if model.session.requiresCleanup {
                profileHint.stringValue = "请先恢复系统代理设置。"
            } else if model.profileName != nil && model.subscriptionSettings.first?.addGroup == nil {
                profileHint.stringValue = "此配置需通过 YAML 指定新增订阅所属的策略组。"
            } else {
                profileHint.stringValue = "可导入 YAML 或 JSON 配置文件，或在下方填写订阅。"
            }
        } else {
            profileHint.stringValue = "正在使用此配置。断开连接后可更换配置或编辑订阅。"
        }
        importer.title = model.importing ? "取消导入" : "导入配置…"
        importer.isEnabled = model.canChangeProfile || model.importing
        speed.state = UserDefaults.standard.bool(forKey: Defaults.showMenuSpeed) ? .on : .off
        if editingSave && !model.profileBusy { editingSave = false }
        let editable = model.canChangeProfile && !usesStandby && (!configured.isEmpty || model.profileName == nil)
        address.isEditable = editable
        address.isSelectable = true
        interval.isEditable = editable
        interval.isSelectable = true
        updateProvider()
    }

    private func updateVisibility() {
        let locked = model.connection != .disconnected || usesStandby
            || (model.profileName != nil && savedSubscription == nil && !adding)
        add.isHidden = locked || adding || model.subscriptionSettings.first?.addGroup == nil
        remove.isHidden = locked || adding || savedSubscription?.canRemove != true
        save.isHidden = locked
        interval.isHidden = locked
        minutesLabel.isHidden = locked
        intervalValue.isHidden = !locked
        let canReveal = savedSubscription != nil || !address.stringValue.isEmpty
        reveal.isHidden = !canReveal
        reveal.symbolName = revealed ? "eye.slash" : "eye"
        reveal.toolTip = revealed ? "隐藏订阅地址" : "显示订阅地址"
        reveal.setAccessibilityLabel(reveal.toolTip)
        let masked = canReveal ? !revealed : locked
        address.isHidden = masked
        hiddenAddress.isHidden = !masked
        if canReveal {
            let host = URL(string: address.stringValue)?.host ?? ""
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
        if notification.object as? NSTextField === address { revealed = true }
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
        guard !model.subscriptionSettings.contains(where: { $0.name != savedSubscription?.name && $0.address == url }) else {
            validation = "该订阅地址已存在。"
            updateSave()
            return
        }
        if let source = savedSubscription, source.address != url, model.session.hasRememberedSelections {
            guard confirm("更换「\(source.name)」的订阅地址？", action: "更换地址",
                          detail: "更换地址会清除所有策略组的固定记录。新增订阅可以保留这些记录。") else { return }
        }
        validation = nil
        editingSave = true
        if let source = savedSubscription {
            model.setSubscription(address: url == source.address ? nil : url, minutes: minutes, provider: source.name)
        } else {
            model.addSubscription(address: url, minutes: minutes)
        }
    }

    private func updateSave() {
        let url = address.currentEditor()?.string ?? address.stringValue
        let minutes = interval.currentEditor()?.string ?? interval.stringValue
        let changed = url.trimmingCharacters(in: .whitespacesAndNewlines) != (savedSubscription?.address ?? "")
            || Int(minutes) != savedInterval
        let empty = url.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        let problem = empty && savedSubscription != nil ? "订阅地址不能为空，原订阅仍保留。" : validation
        save.isEnabled = address.isEditable && changed && !empty
        save.title = editingSave && model.profileBusy ? "保存中…" : (adding ? "添加" : "保存")
        let unsaved = model.connection == .disconnected && (adding || changed)
        policyRow.isHidden = savedSubscription?.autoPolicy == nil || usesStandby
        policy.isEnabled = model.canChangeProfile && !unsaved
        if !model.profileBusy { policy.selectedSegment = savedSubscription?.autoPolicy == .adaptive ? 1 : 0 }
        subscriptions.isEnabled = !model.profileBusy && !unsaved
        add.isEnabled = model.canChangeProfile && !unsaved
        remove.isEnabled = model.canChangeProfile && !unsaved && !model.session.hasRememberedSelections
        remove.toolTip = model.session.hasRememberedSelections ? "请先在节点页清除固定记录" : "移除当前订阅"
        cancel.isHidden = !unsaved
        cancel.isEnabled = model.canChangeProfile
        refresh.isEnabled = !unsaved && model.canRefresh(provider: subscriptions.titleOfSelectedItem)
        refresh.toolTip = unsaved ? "请先保存订阅更改" : "刷新当前订阅"
        issue.stringValue = problem ?? (unsaved && model.isSuccessMessage ? "" : model.message ?? "")
        if problem != nil { issue.textColor = UIStyle.danger }
        else if model.isSuccessMessage { issue.textColor = UIStyle.green }
        else { issue.textColor = UIStyle.warning }
        issue.toolTip = issue.stringValue
        issue.isHidden = issue.stringValue.isEmpty
    }

    private func updateProviderFields() {
        let name = subscriptions.titleOfSelectedItem
        let selected = adding ? nil : model.subscriptionSettings.first { $0.name == name }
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
        refresh.isHidden = usesStandby || adding
        if adding, let group = model.subscriptionSettings.first?.addGroup {
            providerDetails.stringValue = "将加入策略组「\(group)」，保留原有订阅"
            providerDetails.toolTip = providerDetails.stringValue
            return
        }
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
