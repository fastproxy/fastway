import CryptoKit
import Darwin
import Foundation

enum TunnelService {
    static let label = "com.aiomni.fastway.tun"
    static let installed = "/Library/PrivilegedHelperTools/" + label
    static let plist = "/Library/LaunchDaemons/" + label + ".plist"
    static let socket = "/var/run/" + label + ".sock"

    private static func configuration() throws -> Data {
        try PropertyListSerialization.data(fromPropertyList: [
            "Label": label,
            "ProgramArguments": [installed, "--service", String(getuid())],
            "Sockets": ["Listener": ["SockPathName": socket, "SockPathMode": 0o600, "SockPathOwner": Int(getuid())]],
        ], format: .xml, options: 0)
    }

    static func ensureInstalled(program: URL, allowInstallation: Bool = true) async throws {
        let config = try configuration()
        let expected = try SHA256.hash(data: Data(contentsOf: program))
        // Compare plist properties, independent of XML serialization/key order.
        let expectedConfig = try PropertyListSerialization.propertyList(from: config, format: nil) as? NSDictionary
        if let bytes = try? Data(contentsOf: URL(fileURLWithPath: installed)),
           SHA256.hash(data: bytes) == expected,
           let stored = try? Data(contentsOf: URL(fileURLWithPath: plist)),
           let dictionary = (try? PropertyListSerialization.propertyList(from: stored, format: nil)) as? NSDictionary,
           let expectedConfig, dictionary.isEqual(expectedConfig),
           FileManager.default.fileExists(atPath: socket) { return }

        guard allowInstallation else { throw TunnelIssue.serviceUnavailable }
        let digest = expected.map { String(format: "%02x", $0) }.joined()
        let source = "'" + program.path.replacingOccurrences(of: "'", with: "'\\''") + "'"
        // Only root-owned copies are registered with launchd. Verify the staged
        // executable before replacing anything in the service's installation.
        let script = """
        set -eu
        umask 077
        cd /
        /bin/mkdir -p /Library/PrivilegedHelperTools
        dir=$(/usr/bin/mktemp -d /Library/PrivilegedHelperTools/.fastway.XXXXXXXX)
        trap '/bin/rm -rf "$dir"' EXIT
        /bin/cp \(source) "$dir/helper"
        hash=$(/usr/bin/shasum -a 256 "$dir/helper")
        [ "${hash%% *}" = "\(digest)" ]
        /usr/bin/printf '%s' '\(config.base64EncodedString())' | /usr/bin/base64 -D > "$dir/service.plist"
        /usr/bin/plutil -lint "$dir/service.plist" >/dev/null
        /usr/sbin/chown root:wheel "$dir/helper" "$dir/service.plist"
        /bin/chmod -N "$dir/helper" "$dir/service.plist"
        /bin/chmod 0755 "$dir/helper"
        /bin/chmod 0644 "$dir/service.plist"
        if /bin/launchctl print system/\(label) >/dev/null 2>&1; then
            /bin/launchctl bootout system/\(label)
        fi
        /bin/mv -f "$dir/helper" \(installed)
        /bin/mv -f "$dir/service.plist" \(plist)
        /bin/launchctl bootstrap system \(plist)
        """
        try await Task.detached(priority: .userInitiated) {
            let process = Process()
            process.executableURL = URL(fileURLWithPath: "/usr/bin/osascript")
            process.arguments = ["-e", "on run argv\n do shell script (item 1 of argv) with prompt \"安装 Fastway TUN 服务，今后可直接开启或关闭 TUN。\" with administrator privileges\nend run", script]
            let errors = Pipe()
            process.standardError = errors
            process.standardOutput = FileHandle.nullDevice
            try process.run()
            let deadline = ContinuousClock.now + .seconds(180)
            while process.isRunning {
                guard ContinuousClock.now < deadline else {
                    process.terminate()
                    throw FastwayError.tunnelStart("等待首次安装授权超时。")
                }
                try await Task.sleep(for: .milliseconds(150))
            }
            let data = errors.fileHandleForReading.readDataToEndOfFile()
            if process.terminationStatus != 0 {
                let reason = String(decoding: data.prefix(900), as: UTF8.self)
                throw FastwayError.tunnelStart(reason.contains("(-128)") ? "已取消安装 TUN 服务。" : "无法安装 TUN 服务。\(reason)")
            }
        }.value
    }
}
