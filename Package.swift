// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "Fastway",
    platforms: [.macOS(.v15)],
    products: [.executable(name: "Fastway", targets: ["Fastway"])],
    targets: [
        .target(name: "FastwayCore"),
        .executableTarget(name: "Fastway", dependencies: ["FastwayCore"]),
        .executableTarget(name: "FastwayRecovery", dependencies: ["FastwayCore"]),
        .testTarget(name: "FastwayTests", dependencies: ["Fastway", "FastwayCore"])
    ]
)
