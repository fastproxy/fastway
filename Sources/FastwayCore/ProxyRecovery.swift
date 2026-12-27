import Darwin
import Foundation
import Security

/// Outlives the GUI on a crash and restores only the journal belonging to that session.
public enum ProxyRecovery {
    public static func run(arguments: [String]) throws {
        guard arguments.count == 2, UUID(uuidString: arguments[1]) != nil else {
            throw FastwayError.invalidProfile("无效的恢复会话。")
        }
        let directory = URL(fileURLWithPath: arguments[0], isDirectory: true)
        let owner = arguments[1]
        // Transfer the session's authorization through the private inherited pipe,
        // never through arguments, environment variables or the on-disk journal.
        var bytes = Data()
        while bytes.count < MemoryLayout<AuthorizationExternalForm>.size {
            guard let chunk = try FileHandle.standardInput.read(upToCount: MemoryLayout<AuthorizationExternalForm>.size - bytes.count),
                  !chunk.isEmpty else { throw FastwayError.networkPermission }
            bytes.append(chunk)
        }
        var form = AuthorizationExternalForm()
        _ = withUnsafeMutableBytes(of: &form) { bytes.copyBytes(to: $0) }
        var authorization: AuthorizationRef?
        guard AuthorizationCreateFromExternalForm(&form, &authorization) == errAuthorizationSuccess, let authorization else {
            throw FastwayError.networkPermission
        }
        let proxy = SystemProxy(directory: directory, authorization: authorization)
        try FileHandle.standardOutput.write(contentsOf: Data("ready\n".utf8))
        var command = Data()
        while let bytes = try FileHandle.standardInput.read(upToCount: 32), !bytes.isEmpty {
            command.append(bytes)
            if command == Data("disarm\n".utf8) { return }
            guard command.count <= 32 else { throw FastwayError.networkConfiguration(-1) }
        }
        let fd = open(directory.appendingPathComponent("session.lock").path, O_CREAT | O_RDWR | O_CLOEXEC, S_IRUSR | S_IWUSR)
        guard fd >= 0 else { throw POSIXError(.EACCES) }
        defer { close(fd) }
        guard flock(fd, LOCK_EX) == 0 else { throw POSIXError(.EACCES) }
        defer { flock(fd, LOCK_UN) }
        try proxy.restore(owner: owner)
    }
}
