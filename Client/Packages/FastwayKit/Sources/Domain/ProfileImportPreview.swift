import Foundation

public struct ProfileImportPreview: Equatable, Sendable {
    public static var unnamed: String { tr("Custom Configuration") }

    public let replacing: String?
    public let nodes: Int
    public let groups: Int
    public let rules: Int
    public let warnings: [String]

    public init(replacing: String?, nodes: Int, groups: Int, rules: Int, warnings: [String]) {
        self.replacing = replacing
        self.nodes = nodes
        self.groups = groups
        self.rules = rules
        self.warnings = warnings
    }
}
