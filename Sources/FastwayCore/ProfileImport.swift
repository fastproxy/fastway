import Darwin
import Foundation

public struct ImportPreview: Decodable, Sendable {
    public let warnings: [String]
    public let proxies: Int
    public let groups: Int
    public let rules: Int
}

enum ProfileImport {
    private static let profileLimit = 20 * 1024 * 1024
    private static let scriptLimit = 1024 * 1024
    private static let failed = FastwayError.invalidProfile("无法验证配置，请检查文件格式和内核版本。")

    static func prepare(_ url: URL, script: URL?, program: URL, directory: URL) async throws -> (Data, ImportPreview) {
        try Task.checkCancellation()
        var bytes = try readFile(url, limit: profileLimit, local: script != nil)
        let original = directory.appendingPathComponent("import-\(UUID()).yaml")
        let candidate = script == nil ? original : directory.appendingPathComponent("import-\(UUID()).yaml")
        defer {
            try? FileManager.default.removeItem(at: original)
            if candidate != original { try? FileManager.default.removeItem(at: candidate) }
        }
        try writePrivate(bytes, to: original)
        var arguments = ["--config", candidate.path, "--asset-dir", url.deletingLastPathComponent().path, "--check-import"]
        if let script {
            guard ["yaml", "yml", "json"].contains(url.pathExtension.lowercased()),
                  script.pathExtension.lowercased() == "js" else {
                throw FastwayError.invalidProfile("请选择本地 YAML 或 JSON 配置和 .js 脚本。")
            }
            let source = try readFile(script, limit: scriptLimit, local: true)
            let conversion = try await run(program, ["--config", original.path, "--profile-json"], limit: profileLimit)
            guard conversion.status == 0 else {
                throw FastwayError.invalidProfile("无法转换配置。请检查 YAML 或 JSON 格式。私人身份和备用配置不支持脚本。")
            }
            bytes = try await transform(conversion.output, name: url.lastPathComponent, source: source)
            try writePrivate(bytes, to: candidate)
            arguments += ["--scripted", original.path]
        }
        let check = try await run(program, arguments, limit: 8192)
        struct Diagnostics: Decodable { let error: String? }
        guard let report = try? JSONDecoder().decode(Diagnostics.self, from: check.output) else { throw failed }
        if let error = report.error { throw FastwayError.invalidProfile(error) }
        guard check.status == 0, let preview = try? JSONDecoder().decode(ImportPreview.self, from: check.output)
        else { throw failed }
        return (bytes, preview)
    }

    private static func readFile(_ url: URL, limit: Int, local: Bool) throws -> Data {
        let unreadable = FastwayError.invalidProfile("请选择可读取的本地文件。")
        guard url.isFileURL, url.host?.isEmpty != false else { throw unreadable }
        let fd = open(url.path, O_RDONLY | O_CLOEXEC | O_NONBLOCK | (local ? O_NOFOLLOW : 0))
        guard fd >= 0 else { throw unreadable }
        let file = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
        defer { try? file.close() }
        var info = stat()
        var volume = statfs()
        guard fstat(fd, &info) == 0, info.st_mode & S_IFMT == S_IFREG,
              !local || (fstatfs(fd, &volume) == 0 && volume.f_flags & UInt32(MNT_LOCAL) != 0)
        else { throw unreadable }
        guard info.st_size <= limit else {
            throw FastwayError.invalidProfile(limit == scriptLimit ? "脚本超过 1 MB。" : "配置文件超过 20 MB。")
        }
        guard let data = try file.read(upToCount: limit + 1), data.count == info.st_size else { throw unreadable }
        return data
    }

    static func transform(_ json: Data, name: String, source: Data) async throws -> Data {
        guard source.count <= scriptLimit, !source.contains(0), String(data: source, encoding: .utf8) != nil else {
            throw FastwayError.invalidProfile("请选择不超过 1 MB 的 UTF-8 脚本。")
        }
        let bundle = Bundle(for: EngineSession.self)
        let directory = bundle.bundleURL.pathExtension == "xctest"
            ? bundle.bundleURL.deletingLastPathComponent() : bundle.executableURL?.deletingLastPathComponent()
        guard let helper = directory?.appendingPathComponent("FastwayScript"),
              FileManager.default.isExecutableFile(atPath: helper.path) else {
            throw FastwayError.invalidProfile("缺少脚本组件，请重新安装应用。")
        }
        var request = Data(name.utf8)
        request.append(0)
        request.append(source)
        request.append(0)
        request.append(json)
        let result = try await run(helper, [], input: request, limit: profileLimit)
        switch result.status {
        case 0: return result.output
        case 1: throw FastwayError.invalidProfile("无法隔离脚本，已中止。")
        case 2: throw FastwayError.invalidProfile("脚本加载失败，请检查语法和顶层代码。")
        case 3: throw FastwayError.invalidProfile("脚本需要定义 main(config, profileName) 函数。")
        case 4: throw FastwayError.invalidProfile("脚本执行出错，请检查 main 函数。")
        case 5: throw FastwayError.invalidProfile("main 必须返回可序列化的配置对象。")
        case 6: throw FastwayError.invalidProfile("脚本超出内存限制或生成的配置超过 20 MB。")
        default: throw FastwayError.invalidProfile("脚本超时或意外退出。")
        }
    }

    private static func run(_ program: URL, _ arguments: [String], input: Data? = nil,
                            limit: Int) async throws -> (status: Int32, output: Data) {
        try Task.checkCancellation()
        let process = Process()
        let output = Pipe()
        let reader = output.fileHandleForReading.fileDescriptor
        guard fcntl(reader, F_SETFL, O_NONBLOCK) == 0 else { throw failed }
        let pipe = input.map { _ in Pipe() }
        if let pipe, fcntl(pipe.fileHandleForWriting.fileDescriptor, F_SETNOSIGPIPE, 1) != 0 { throw failed }
        process.executableURL = program
        process.arguments = arguments
        process.environment = input == nil ? [:] : ["JSC_useJIT": "false", "JSC_useWasm": "false"]
        process.standardOutput = output
        process.standardError = FileHandle.nullDevice
        process.standardInput = pipe ?? FileHandle.nullDevice
        try process.run()
        defer { if process.isRunning { process.terminate() } }
        if let writer = pipe?.fileHandleForWriting, let input {
            DispatchQueue.global(qos: .userInitiated).async {
                try? writer.write(contentsOf: input)
                try? writer.close()
            }
        }
        let deadline = ContinuousClock.now + .seconds(12)
        var buffer = [UInt8](repeating: 0, count: 64 * 1024)
        var data = Data()
        while ContinuousClock.now < deadline {
            try Task.checkCancellation()
            let count = read(reader, &buffer, buffer.count)
            if count > 0 {
                guard data.count + count <= limit else { throw failed }
                data.append(contentsOf: buffer.prefix(count))
            } else if count == 0, !process.isRunning {
                return (process.terminationReason == .exit ? process.terminationStatus : -1, data)
            } else if count < 0, errno != EAGAIN, errno != EINTR {
                throw failed
            } else {
                try await Task.sleep(for: .milliseconds(1))
            }
        }
        throw FastwayError.invalidProfile("配置验证超时。")
    }
}
