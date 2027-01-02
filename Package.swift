// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "Fastway",
    platforms: [.macOS("26.0")],
    products: [
        .library(name: "FastwayCore", targets: ["FastwayCore"]),
        .library(name: "FastwayRules", targets: ["FastwayRules"])
    ],
    targets: [
        .target(name: "FastwayCore"),
        .target(name: "FastwayRules"),
        .executableTarget(name: "FastwayRecovery", dependencies: ["FastwayCore"]),
        .executableTarget(name: "FastwayScript", linkerSettings: [.linkedFramework("JavaScriptCore")]),
        .testTarget(name: "FastwayTests", dependencies: ["FastwayCore", "FastwayRules"])
    ]
)
