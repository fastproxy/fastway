// swift-tools-version: 6.4
import PackageDescription

let strict: [SwiftSetting] = [
    .enableUpcomingFeature("ExistentialAny"),
    .enableUpcomingFeature("MemberImportVisibility"),
    .enableUpcomingFeature("NonisolatedNonsendingByDefault")
]
let interface = strict + [.defaultIsolation(MainActor.self)]

let rules: Target.Dependency = .product(name: "FastwayRules", package: "Fastway")

func feature(_ name: String, adding: [Target.Dependency] = []) -> Target {
    .target(
        name: name,
        dependencies: ["Domain", "Session", "DesignSystem"] + adding,
        resources: [.process("Resources")],
        swiftSettings: interface
    )
}

let package = Package(
    name: "FastwayKit",
    defaultLocalization: "en",
    platforms: [.macOS("26.0")],
    products: [
        .library(name: "FastwayKit", targets: [
            "Domain", "Engine", "Updates", "Session", "DesignSystem", "OverviewFeature", "TrafficFeature", "NodesFeature",
            "RulesFeature", "PrivateServerFeature", "CompanyVPNFeature", "SettingsFeature", "MenuBarFeature", "Automation", "ControlState"
        ]),
        .library(name: "ControlState", targets: ["ControlState"])
    ],
    dependencies: [.package(name: "Fastway", path: "../../..")],
    targets: [
        .target(
            name: "Domain",
            dependencies: [rules],
            resources: [.process("Resources")],
            swiftSettings: strict
        ),
        .target(
            name: "Engine",
            dependencies: ["Domain", .product(name: "FastwayCore", package: "Fastway")],
            swiftSettings: interface
        ),
        .target(name: "Updates", dependencies: ["Domain"], swiftSettings: strict),
        .target(name: "Session", dependencies: ["Domain"], swiftSettings: interface),
        .target(name: "Automation", dependencies: ["Domain", "Session"], swiftSettings: interface),
        .target(name: "ControlState", swiftSettings: strict),
        .target(name: "DesignSystem", resources: [.process("Resources")], swiftSettings: interface),
        feature("OverviewFeature"),
        feature("TrafficFeature"),
        feature("NodesFeature"),
        feature("RulesFeature", adding: [rules]),
        feature("PrivateServerFeature"),
        feature("CompanyVPNFeature"),
        feature("SettingsFeature"),
        feature("MenuBarFeature"),
        .target(name: "Fixtures", dependencies: ["Domain"], path: "Tests/Fixtures", swiftSettings: interface),
        .testTarget(name: "MenuBarFeatureTests", dependencies: ["MenuBarFeature", "Session", "Domain", "Fixtures"], swiftSettings: interface),
        .testTarget(
            name: "DesktopFeatureTests",
            dependencies: [
                "Domain", "Fixtures", "Session", "DesignSystem", "OverviewFeature", "NodesFeature", "TrafficFeature",
                "PrivateServerFeature", "CompanyVPNFeature", "RulesFeature", "SettingsFeature"
            ],
            swiftSettings: interface
        ),
        .testTarget(name: "DesignSystemTests", dependencies: ["DesignSystem"], swiftSettings: interface),
        .testTarget(name: "SessionTests", dependencies: ["Session", "Domain", "Fixtures", rules], swiftSettings: interface),
        .testTarget(name: "NodesFeatureTests", dependencies: ["NodesFeature", "Domain", "DesignSystem"], swiftSettings: interface),
        .testTarget(name: "RulesFeatureTests", dependencies: ["RulesFeature", "Domain", rules], swiftSettings: interface),
        .testTarget(
            name: "TrafficFeatureTests", dependencies: ["TrafficFeature", "Session", "Domain", "DesignSystem", "Fixtures"],
            swiftSettings: interface
        ),
        .testTarget(
            name: "AutomationTests", dependencies: ["Automation", "Session", "Domain", "Fixtures"], swiftSettings: interface
        ),
        .testTarget(
            name: "EngineTests",
            dependencies: ["Engine", "Domain", "Session", .product(name: "FastwayCore", package: "Fastway")],
            swiftSettings: interface
        )
    ],
    swiftLanguageModes: [.v6]
)
