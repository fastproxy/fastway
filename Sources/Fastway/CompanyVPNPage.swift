import AppKit
import FastwayCore
import UniformTypeIdentifiers

extension CompanyVPNStatus {
    var displayTitle: String {
        switch self {
        case .disconnected: "公司 VPN 未连接"
        case .connecting: "正在连接公司 VPN…"
        case .connected: "公司 VPN 已连接"
        case .connectedNoDNS: "公司 VPN 已连接，域名不可用"
        case .stopping: "正在断开公司 VPN…"
        case .networkChanged: "网络已更换，请重新登录公司 VPN"
        case .missing, .invalid, .failed, .timeout: "公司 VPN 连接失败"
        }
    }
}

@MainActor
final class CompanyVPNPage: NSViewController, NSTextFieldDelegate {
    private let model: AppModel
    private let gateway = NSTextField()
    private let username = NSTextField()
    private let group = NSTextField()
    private let ca = NSTextField()
    private let certificate = NSTextField()
    private let routes = NSTextField()
    private let keyPassword = NSSecureTextField()
    private let password = NSSecureTextField()
    private let status = UIStyle.label(size: 14, weight: .medium)
    private let transport = UIStyle.caption()
    private let hint = UIStyle.caption()
    private let feedback = UIStyle.caption()
    private let action = ActionButton("连接公司 VPN", symbol: "power", style: .primary)
    private let chooseCA = ActionButton("选择…", symbol: "folder")
    private let chooseCertificate = ActionButton("选择…", symbol: "folder")
    private let remove = ActionButton("移除配置…", symbol: "trash", style: .quiet)
    private let save = ActionButton("保存配置", symbol: "checkmark")
    private var saved: CompanyVPNConfiguration?
    private var unreadable = false
    private var edited = false
    private var loadedGeneration: Int?

    init(model: AppModel) { self.model = model; super.init(nibName: nil, bundle: nil) }
    required init?(coder: NSCoder) { nil }

    override func loadView() {
        let canvas = PageCanvas()
        view = canvas
        canvas.add(UIStyle.header("公司 VPN", detail: UIStyle.caption("OpenConnect · Cisco AnyConnect SSL VPN"),
                                  actions: [transport]))
        canvas.add(UIStyle.line())
        let login = UIStyle.row([
            label("证书密码", keyPassword, "仅本次使用"), keyPassword,
            label("账号密码", password, "可选，仅本次使用"), password
        ])
        password.widthAnchor.constraint(equalTo: keyPassword.widthAnchor).isActive = true
        let session = UIStyle.row([UIStyle.icon("lock.shield", size: 22),
                                   UIStyle.column([status, hint], spacing: 5), action], spacing: 14)
        canvas.add(UIStyle.column([session, login], spacing: 16))
        canvas.add(UIStyle.line())
        let account = UIStyle.row([
            label("用户名", username, "可选"), username,
            label("认证组", group, "可选"), group
        ])
        group.widthAnchor.constraint(equalTo: username.widthAnchor).isActive = true
        chooseCA.setAccessibilityLabel("选择 CA 证书")
        chooseCertificate.setAccessibilityLabel("选择客户端证书")
        canvas.add(UIStyle.column([
            UIStyle.section("本机配置", actions: [remove, save]),
            UIStyle.row([label("VPN 网关", gateway, "https://vpn.example.com"), gateway]),
            account,
            UIStyle.row([label("CA 证书", ca, "PEM 格式的 CA 证书"), ca, chooseCA]),
            UIStyle.row([label("客户端证书", certificate, "P12 或 PFX 文件"), certificate, chooseCertificate]),
            UIStyle.row([label("公司目标", routes, "corp.example.com, 10.42.0.0/16"), routes]),
            UIStyle.caption("用逗号分隔域名后缀或 IPv4 网段。只处理发往 Fastway 的请求，公司 VPN 未连接时会阻止匹配的请求。"),
            UIStyle.caption("仅在 Fastway 断开时可编辑。证书保留在原位置，密码不会保存。"),
            feedback
        ], spacing: 13))

        chooseCA.pressed = { [weak self] in self?.choose(caFile: true) }
        chooseCertificate.pressed = { [weak self] in self?.choose(caFile: false) }
        action.pressed = { [weak self] in self?.toggle() }
        save.pressed = { [weak self] in self?.saveConfiguration() }
        remove.pressed = { [weak self] in self?.confirmRemoval() }
        update()
    }

    private func label(_ title: String, _ field: NSTextField, _ placeholder: String) -> NSTextField {
        let label = UIStyle.label(title, weight: .medium)
        label.widthAnchor.constraint(equalToConstant: 80).isActive = true
        field.isBezeled = true
        field.bezelStyle = .roundedBezel
        field.controlSize = .large
        field.font = .systemFont(ofSize: 13)
        field.usesSingleLineMode = true
        field.placeholderString = placeholder
        field.setAccessibilityLabel(title)
        field.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        field.setContentHuggingPriority(.defaultLow, for: .horizontal)
        if !(field is NSSecureTextField) { field.delegate = self }
        return label
    }

    func clearPasswords() {
        guard isViewLoaded else { return }
        if keyPassword.currentEditor() != nil || password.currentEditor() != nil {
            view.window?.makeFirstResponder(nil)
        }
        keyPassword.stringValue = ""
        password.stringValue = ""
    }

    private func choose(caFile: Bool) {
        let panel = NSOpenPanel()
        let extensions = caFile ? ["pem", "crt", "cer"] : ["p12", "pfx"]
        panel.allowedContentTypes = extensions.compactMap { UTType(filenameExtension: $0) }
        guard panel.runModal() == .OK, let url = panel.url, model.canChangeProfile else { return }
        (caFile ? ca : certificate).stringValue = url.path
        markEdited()
    }

    func controlTextDidChange(_ notification: Notification) { markEdited() }

    private func markEdited() {
        edited = true
        feedback.stringValue = "尚未保存"
        feedback.textColor = UIStyle.warning
        update()
    }

    private func show(_ configuration: CompanyVPNConfiguration?) {
        saved = configuration
        gateway.stringValue = configuration?.gateway ?? ""
        username.stringValue = configuration?.username ?? ""
        group.stringValue = configuration?.group ?? ""
        ca.stringValue = configuration?.ca ?? ""
        certificate.stringValue = configuration?.certificate ?? ""
        routes.stringValue = configuration?.routes.joined(separator: ", ") ?? ""
        unreadable = false
        edited = false
        feedback.stringValue = ""
    }

    private func saveConfiguration() {
        let targets = routes.stringValue.components(separatedBy: CharacterSet(charactersIn: ",，"))
            .map { $0.trimmingCharacters(in: .whitespaces) }
        persist(CompanyVPNConfiguration(gateway: gateway.stringValue, username: username.stringValue,
                                        group: group.stringValue, ca: ca.stringValue,
                                        certificate: certificate.stringValue, routes: targets))
    }

    private func confirmRemoval() {
        let alert = NSAlert()
        alert.messageText = "移除公司 VPN 配置？"
        alert.informativeText = "公司目标将恢复使用普通分流规则。证书文件会保留。"
        alert.addButton(withTitle: "取消")
        alert.addButton(withTitle: "移除配置").hasDestructiveAction = true
        if alert.runModal() == .alertSecondButtonReturn { persist(nil) }
    }

    private func persist(_ configuration: CompanyVPNConfiguration?) {
        guard model.canChangeProfile else { return }
        do {
            try model.session.store.saveCompanyVPN(configuration)
            show(configuration)
            feedback.stringValue = configuration == nil ? "已移除" : "已保存"
            feedback.textColor = UIStyle.green
        } catch {
            showError(error)
        }
        update()
    }

    private func showError(_ error: Error) {
        feedback.stringValue = error is FastwayError ? error.localizedDescription : "无法修改公司 VPN 配置，请检查文件权限。"
        feedback.textColor = UIStyle.warning
    }

    private func toggle() {
        guard action.isEnabled else { return }
        feedback.stringValue = ""
        if model.connection == .disconnected {
            model.toggleConnection()
            return
        }
        defer { clearPasswords() }
        do {
            try model.toggleCompanyVPN(keyPassword: keyPassword.stringValue, password: password.stringValue)
        } catch {
            showError(error)
        }
        update()
    }

    func update() {
        guard isViewLoaded else { return }
        let vpn = model.session.companyVPN
        let connected = model.connection == .connected
        if loadedGeneration == nil || (!model.connection.changing && model.generation != loadedGeneration) {
            do {
                if connected { show(vpn?.configuration) }
                else { show(try model.session.store.companyVPN()) }
            } catch {
                unreadable = true
                showError(error)
            }
            if !model.connection.changing { loadedGeneration = model.generation }
        }
        let editable = model.canChangeProfile
        for field in [gateway, username, group, ca, certificate, routes] {
            field.isEditable = editable
            field.isSelectable = true
            field.textColor = editable ? UIStyle.ink : UIStyle.muted
        }
        for button in [chooseCA, chooseCertificate, save] { button.isEnabled = editable }
        remove.isEnabled = editable && (saved != nil || unreadable)
        feedback.toolTip = feedback.stringValue

        let state = vpn?.status ?? .disconnected
        let canLogin = connected && model.session.canConnectCompanyVPN
        transport.stringValue = model.connection.changing ? "" :
            (connected ? "当前连接 · " : "已选方式 · ") + model.transportTitle
        if !canLogin { clearPasswords() }
        keyPassword.isEnabled = canLogin
        password.isEnabled = canLogin
        action.isEnabled = false
        action.title = "连接公司 VPN"
        status.textColor = UIStyle.ink
        if model.connection.changing {
            status.stringValue = "Fastway · \(model.connection.title)"
            hint.stringValue = "请等待 Fastway 完成操作。"
        } else if saved == nil || edited {
            status.stringValue = edited ? "配置尚未保存" : "尚未配置"
            hint.stringValue = connected ? "请先断开 Fastway，再保存公司 VPN 配置。" : "填写网关、证书和公司目标后保存。"
        } else if !connected {
            status.stringValue = "Fastway 未连接"
            hint.stringValue = model.message ?? (model.profileName == nil ? "请先在设置中导入代理配置。" :
                "连接 Fastway 后再手动登录。可在「连接」页（⌘1）选择 TUN 代理或系统代理。")
            action.title = model.usesTunnel ? "连接 TUN 代理" : "连接系统代理"
            action.isEnabled = model.canToggleConnection && editable
        } else if !state.active && !canLogin {
            status.stringValue = "\(model.transportTitle)暂不可用"
            status.textColor = UIStyle.warning
            hint.stringValue = "请等待 Fastway 恢复连接，或前往「连接」页检查连接状态。"
        } else {
            action.isEnabled = state != .stopping
            status.stringValue = state.displayTitle
            switch state {
            case .disconnected:
                hint.stringValue = "输入本次连接所需的密码。"
            case .connecting:
                hint.stringValue = "正在等待网关认证。"
                action.title = "取消连接"
            case .connected:
                status.textColor = UIStyle.green
                hint.stringValue = "断开公司 VPN 后，\(model.transportTitle)将保持连接。切换连接方式前请先断开公司 VPN。"
                action.title = "断开公司 VPN"
            case .connectedNoDNS:
                status.textColor = UIStyle.warning
                hint.stringValue = "网关未提供 IPv4 DNS，只能访问公司目标中指定的 IP。"
                action.title = "断开公司 VPN"
            case .stopping:
                hint.stringValue = "\(model.transportTitle)将保持连接。"
                action.title = "正在断开…"
            case .networkChanged:
                status.textColor = UIStyle.warning
                hint.stringValue = "原会话已断开。请重新输入密码并手动连接公司 VPN。"
            case .missing, .invalid, .failed, .timeout:
                status.textColor = UIStyle.warning
                hint.stringValue = switch state {
                case .missing: "未找到 OpenConnect，请在终端运行 brew install openconnect。"
                case .invalid: "请检查证书文件、网关地址和登录信息。"
                case .timeout: "连接超时，请检查网络和网关后重试。"
                default: "认证或握手失败，或网关已断开。请检查账号和证书。"
                }
            }
        }
        hint.toolTip = hint.stringValue
    }
}
