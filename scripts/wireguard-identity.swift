// Run with swift on the Mac that owns the existing H2 identity.
// generate and public print only the Mac public key. Verify the server public
// key over an authenticated channel before pinning. No action replaces a file.
import CryptoKit
import Darwin
import Foundation

typealias Agreement = Curve25519.KeyAgreement

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data("Fastway: \(message)\n".utf8))
    exit(1)
}

func usage() -> Never {
    fail("""
    swift scripts/wireguard-identity.swift generate H2_IDENTITY_DIR
    swift scripts/wireguard-identity.swift public H2_IDENTITY_DIR
    swift scripts/wireguard-identity.swift pin H2_IDENTITY_DIR SERVER_PUBLIC_KEY
    """)
}

func identityDirectory(_ path: String) -> Int32 {
    let parts = path.split(separator: "/")
    guard path.hasPrefix("/"), parts.count >= 3, !parts.contains("."), !parts.contains(".."),
          parts.suffix(3).dropLast() == [".fastway", "identities"] else { usage() }
    let flags = O_RDONLY | O_DIRECTORY | O_NOFOLLOW_ANY | O_CLOEXEC
    var directory = open("/" + parts.dropLast(2).joined(separator: "/"), flags)
    for (index, name) in parts.suffix(3).enumerated() {
        if index > 0 {
            let parent = directory
            directory = openat(parent, String(name), flags)
            close(parent)
        }
        var info = stat()
        let forbidden: mode_t = index == 2 ? 0o077 : 0o022
        guard directory >= 0, fstat(directory, &info) == 0, info.st_uid == geteuid(),
              info.st_mode & forbidden == 0 else { fail("Missing or unsafe H2 identity directory.") }
    }
    return directory
}

func checkFile(_ fd: Int32) throws {
    var info = stat()
    guard fstat(fd, &info) == 0, info.st_mode & S_IFMT == S_IFREG, info.st_uid == geteuid(),
          info.st_nlink == 1, [0o400, 0o600].contains(info.st_mode & 0o7777) else {
        throw CocoaError(.fileReadNoPermission)
    }
}

func create(_ name: String, _ data: Data) throws {
    let fd = openat(directory, name, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0o600)
    guard fd >= 0 else { fail("Cannot create \(name). Existing files are never replaced.") }
    let file = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
    do {
        try checkFile(fd)
        try file.write(contentsOf: data)
        try file.synchronize()
        try file.close()
    } catch {
        unlinkat(directory, name, 0)
        throw error
    }
}

func macKey() throws -> Agreement.PrivateKey {
    let fd = openat(directory, "wireguard.key", O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)
    guard fd >= 0 else { fail("Cannot open the Mac key.") }
    defer { close(fd) }
    try checkFile(fd)
    let file = FileHandle(fileDescriptor: fd, closeOnDealloc: false)
    guard var text = try file.read(upToCount: 46) else { fail("Empty Mac key.") }
    if text.last == 10 { text.removeLast() }
    guard text.count == 44, let bytes = Data(base64Encoded: text), bytes.count == 32 else {
        fail("Invalid Mac key.")
    }
    return try Agreement.PrivateKey(rawRepresentation: bytes)
}

let args = CommandLine.arguments
guard args.count >= 3 else { usage() }
umask(0o077)
let directory = identityDirectory(args[2])
defer { close(directory) }
do {
    switch (args[1], args.count) {
    case ("generate", 3):
        var info = stat()
        guard fstatat(directory, "wireguard.json", &info, AT_SYMLINK_NOFOLLOW) == -1,
              errno == ENOENT else { fail("Check existing WireGuard metadata before generating a key.") }
        let key = Agreement.PrivateKey()
        try create("wireguard.key", key.rawRepresentation.base64EncodedData() + [10])
        print(key.publicKey.rawRepresentation.base64EncodedString())
    case ("public", 3):
        print(try macKey().publicKey.rawRepresentation.base64EncodedString())
    case ("pin", 4):
        let key = try macKey()
        guard let bytes = Data(base64Encoded: args[3]), bytes.count == 32,
              bytes[31] & 0x80 == 0, bytes.base64EncodedString() == args[3],
              bytes != key.publicKey.rawRepresentation else {
            fail("Invalid server public key.")
        }
        let server = try Agreement.PublicKey(rawRepresentation: bytes)
        let secret = try key.sharedSecretFromKeyAgreement(with: server)
        guard secret.withUnsafeBytes({ $0.contains { $0 != 0 } }) else { fail("Invalid server public key.") }
        let peer = ["address": "10.207.72.2", "public-key": args[3]]
        try create("wireguard.json", JSONSerialization.data(withJSONObject: peer, options: .sortedKeys) + [10])
    default:
        usage()
    }
} catch {
    fail("Could not validate the WireGuard keys or save the protected file.")
}
