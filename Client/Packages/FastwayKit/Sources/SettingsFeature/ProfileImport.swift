import AppKit
import Domain
public import Foundation
public import Session
public import SwiftUI
import UniformTypeIdentifiers

extension View {
    public func importsProfile(isPresented: Binding<Bool>, candidate: Binding<URL?>, session: SessionStore) -> some View {
        modifier(ProfileImport(session: session, isPresented: isPresented, candidate: candidate))
    }
}

struct ProfileImport: ViewModifier {
    let session: SessionStore
    @Binding var isPresented: Bool
    @Binding var candidate: URL?
    @State private var host = WindowHost()

    func body(content: Content) -> some View {
        content
            .background { WindowReader(host: host).frame(width: 0, height: 0) }
            .onChange(of: isPresented, initial: true) { _, requested in
                guard requested else { return }
                Task {
                    defer { isPresented = false }
                    await waitForWindow()
                    guard isPresented, session.canEditProfile else { return }
                    await chooseConfiguration()
                }
            }
            .onChange(of: candidate, initial: true) { _, url in
                guard let url else { return }
                candidate = nil
                preview(url, script: nil)
            }
    }

    static func scriptOption() -> NSButton {
        let useScript = NSButton(checkboxWithTitle: tr("Choose a local script for this import"), target: nil, action: nil)
        useScript.state = .off
        useScript.sizeToFit()
        return useScript
    }

    private var window: NSWindow? {
        host.window ?? NSApp.windows.first { $0.isVisible && $0.canBecomeMain }
    }

    private func waitForWindow() async {
        for _ in 0..<20 where host.window == nil { try? await Task.sleep(for: .milliseconds(50)) }
    }

    private func run(_ panel: NSOpenPanel) async -> NSApplication.ModalResponse {
        guard let window else { return await panel.begin() }
        return await panel.beginSheetModal(for: window)
    }

    private func chooseConfiguration() async {
        let panel = NSOpenPanel()
        panel.title = tr("Import Configuration…")
        panel.allowedContentTypes = [UTType.yaml, UTType(filenameExtension: "yml"), UTType.json].compactMap { $0 }
        let useScript = Self.scriptOption()
        panel.accessoryView = useScript
        panel.isAccessoryViewDisclosed = true
        guard await run(panel) == .OK, let url = panel.url else { return }
        guard useScript.state == .on else {
            preview(url, script: nil)
            return
        }

        let picker = NSOpenPanel()
        picker.title = tr("Choose a Trusted JavaScript File")
        picker.allowedContentTypes = [.javaScript]
        picker.message = tr("The script can read passwords and subscription URLs. Run only a trusted local .js file. Only rules and groups can be changed.")
        picker.prompt = tr("Run and Preview")
        guard await run(picker) == .OK, let script = picker.url else { return }
        preview(url, script: script)
    }

    private func preview(_ url: URL, script: URL?) {
        session.importProfile(url, script: script) { result in
            Self.confirmation(result, filename: url.lastPathComponent, scripted: script != nil).runModal() == .alertFirstButtonReturn
        }
    }

    static func confirmation(_ result: ProfileImportPreview, filename: String, scripted: Bool) -> NSAlert {
        let alert = NSAlert()
        let replace = result.replacing != nil
        alert.alertStyle = replace || !result.warnings.isEmpty ? .warning : .informational
        alert.messageText = result.replacing.map { tr("Replace “\($0)”?") } ?? tr("Import “\(filename)”?")
        var lines = [tr("Local nodes \(result.nodes.formatted()) · Groups \(result.groups.formatted()) · Rules \(result.rules.formatted())")]
        if scripted {
            lines.append(tr("Only the script output will be saved. The script won’t run again on connect or refresh."))
        }
        if replace {
            lines.append(tr("“\(filename)” will replace the configuration and saved subscriptions. This can’t be undone."))
        }
        let warnings = result.warnings.map(localizedWarning).joined(separator: "\n\n")
        if result.warnings.count > 3 || warnings.count > 320 {
            let details = NSHostingView(rootView: ScrollView {
                Text(verbatim: warnings).font(.callout).frame(maxWidth: .infinity, alignment: .leading)
            }.frame(width: 390, height: 160))
            details.setFrameSize(details.fittingSize)
            alert.accessoryView = details
        } else if !warnings.isEmpty {
            lines.append(warnings)
        }
        alert.informativeText = lines.joined(separator: "\n\n")
        let save = alert.addButton(withTitle: replace ? tr("Replace") : tr("Import"))
        save.hasDestructiveAction = replace
        alert.addButton(withTitle: tr("Cancel")).keyEquivalent = "\u{1b}"
        if replace || !warnings.isEmpty { save.keyEquivalent = "" }
        return alert
    }

    private nonisolated static func localizedWarning(_ warning: String) -> String {
        switch warning {
        case "脚本修改了规则和策略组。":
            return tr("The script changed rules and groups.")
        case "脚本修改了规则。":
            return tr("The script changed rules.")
        case "脚本修改了策略组。":
            return tr("The script changed groups.")
        case "脚本未修改配置。":
            return tr("The script left the configuration unchanged.")
        case "自动策略组会定时向测速地址发出请求。未指定地址时使用 cp.cloudflare.com。":
            return tr("Automatic groups periodically contact the test URL or cp.cloudflare.com if unspecified.")
        case "忽略 script。不会执行配置内的脚本。扩展规则不会自动生效。":
            return tr("Embedded scripts are ignored. Extended rules won’t apply automatically.")
        case "忽略 dns。Fastway 使用自身的解析与 TUN 虚拟 DNS 设置。":
            return tr("The dns setting is ignored. Fastway handles DNS and TUN resolution.")
        case "忽略 tun。请在应用中选择 TUN，配置里的路由选项不生效。":
            return tr("The tun setting is ignored. Choose TUN in Fastway. The file’s TUN routes won’t apply.")
        case "忽略 allow-lan。本地混合代理始终只监听回环地址。":
            return tr("The allow-lan setting is ignored. The proxy only listens on loopback.")
        case "忽略 external-controller。应用单独管理本机控制接口。":
            return tr("The external-controller setting is ignored. Fastway manages its local control interface.")
        case "忽略 geox-url。不自动下载地理数据库，请核对本地数据。":
            return tr("The geox-url setting is ignored. Check local geodata. Fastway won’t download it automatically.")
        case "忽略 sniffer。不会根据嗅探到的流量内容重写域名。":
            return tr("The sniffer setting is ignored. Traffic inspection won’t rewrite domains.")
        case "订阅只提供节点，保留本地规则和策略组。离线检查不会下载订阅。":
            return tr("Subscriptions supply nodes only. Local rules and groups stay in effect. Preview doesn’t download subscriptions.")
        case "请核对不可用 SSR 节点的加密方式、协议、混淆和对应参数。Fastway 不会自动更换认证或混淆方式。":
            return tr("Check the cipher, protocol and obfuscation settings for unavailable SSR nodes. Fastway won’t change authentication or obfuscation automatically.")
        default: break
        }
        if let match = warning.wholeMatch(of: /导入后有 ([0-9]+) 条规则指向 DIRECT，([0-9]+) 个策略组包含直连选项。请确认符合预期。/) {
            return tr("Direct rules \(String(match.1)) · Groups with a direct option \(String(match.2)). Check these routes before importing.")
        }
        if let match = warning.wholeMatch(of: /含 ([0-9]+) 个远程规则集来源。连接后，内核将通过物理网络获取并定时更新被引用的列表。请确认来源可信。/) {
            return tr("Remote rule sources \(String(match.1)). On connection, the engine fetches and updates referenced lists over the physical network. Check that you trust the sources.")
        }
        if let match = warning.wholeMatch(of: /有 ([0-9]+) 个本地节点不可用。请检查第 ([0-9、]+) 项的协议、传输和证书参数。/) {
            let entries = match.2.split(separator: "、").map(String.init).formatted(.list(type: .and))
            return tr("Unavailable nodes \(String(match.1)). Check the protocol, transport and certificates for entries \(entries).")
        }
        return warning
    }
}

private final class WindowHost {
    weak var view: NSView?
    var window: NSWindow? { view?.window.flatMap { $0.isVisible ? $0 : nil } }
}

private struct WindowReader: NSViewRepresentable {
    let host: WindowHost

    func makeNSView(context: Context) -> NSView {
        let view = NSView()
        host.view = view
        return view
    }

    func updateNSView(_ view: NSView, context: Context) {}
}
