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

    static let defaultPrompt = "安装 Fastway TUN 服务，今后可直接开启或关闭 TUN。"

    static func isInstalled(program: URL) throws -> Bool {
        let expected = try SHA256.hash(data: Data(contentsOf: program))
        guard let expectedConfig = try PropertyListSerialization.propertyList(from: configuration(), format: nil) as? NSDictionary,
              let bytes = try? Data(contentsOf: URL(fileURLWithPath: installed)), SHA256.hash(data: bytes) == expected,
              let stored = try? Data(contentsOf: URL(fileURLWithPath: plist)),
              let dictionary = (try? PropertyListSerialization.propertyList(from: stored, format: nil)) as? NSDictionary
        else { return false }
        return dictionary.isEqual(expectedConfig) && FileManager.default.fileExists(atPath: socket)
    }

    static func ensureInstalled(program: URL, allowInstallation: Bool = true) async throws {
        guard allowInstallation else {
            guard try isInstalled(program: program) else { throw TunnelIssue.serviceUnavailable }
            do { return try await waitUntilReady(program: program, limit: .seconds(5)) }
            catch TunnelIssue.serviceUnavailable { throw TunnelIssue.helperExited }
        }
        if try isInstalled(program: program) { return try await waitUntilReady(program: program, limit: .seconds(20)) }
        try await install(program: program, prompt: defaultPrompt)
        try await waitUntilReady(program: program, limit: .seconds(20))
    }

    static func installOrRepair(program: URL, prompt: String) async throws {
        if try isInstalled(program: program) {
            do { return try await waitUntilReady(program: program, limit: .seconds(5)) }
            catch TunnelIssue.serviceUnavailable {}
        }
        try await install(program: program, prompt: prompt)
        try await waitUntilReady(program: program, limit: .seconds(20))
    }

    static func waitUntilReady(program: URL, limit: Duration) async throws {
        let deadline = ContinuousClock.now + limit
        while ContinuousClock.now < deadline {
            if try await responds(program: program, until: deadline) { return }
            try await Task.sleep(for: .milliseconds(150))
        }
        throw TunnelIssue.serviceUnavailable
    }

    private static func responds(program: URL, until deadline: ContinuousClock.Instant) async throws -> Bool {
        let process = Process()
        process.executableURL = program
        process.arguments = ["--check-service"]
        process.standardInput = FileHandle.nullDevice
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        try process.run()
        defer { if process.isRunning { process.terminate() } }
        while process.isRunning {
            guard ContinuousClock.now < deadline else { return false }
            try await Task.sleep(for: .milliseconds(30))
        }
        return process.terminationStatus == 0
    }

    private static func install(program: URL, prompt: String) async throws {
        let config = try configuration()
        let expected = try SHA256.hash(data: Data(contentsOf: program))
        let digest = expected.map { String(format: "%02x", $0) }.joined()
        let source = "'" + program.path.replacingOccurrences(of: "'", with: "'\\''") + "'"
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
        let installation = Task.detached(priority: .userInitiated) {
            let process = Process()
            process.executableURL = URL(fileURLWithPath: "/usr/bin/osascript")
            process.arguments = ["-e", "on run argv\n do shell script (item 1 of argv) with prompt (item 2 of argv) with administrator privileges\nend run", script, prompt]
            let errors = Pipe()
            process.standardError = errors
            process.standardOutput = FileHandle.nullDevice
            try process.run()
            defer { if process.isRunning { process.terminate() } }
            let deadline = ContinuousClock.now + .seconds(180)
            while process.isRunning {
                guard ContinuousClock.now < deadline else {
                    throw FastwayError.tunnelStart("等待首次安装授权超时。")
                }
                try await Task.sleep(for: .milliseconds(150))
            }
            let data = errors.fileHandleForReading.readDataToEndOfFile()
            if process.terminationStatus != 0 {
                let reason = String(decoding: data.prefix(900), as: UTF8.self)
                throw FastwayError.tunnelStart(reason.contains("(-128)") ? "已取消安装 TUN 服务。" : "无法安装 TUN 服务。\(reason)")
            }
        }
        try await withTaskCancellationHandler { try await installation.value } onCancel: { installation.cancel() }
    }
}
