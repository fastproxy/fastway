import AppIntents
import Automation
import Domain
import Session

struct ProxyGroupEntity: AppEntity {
    static let typeDisplayRepresentation: TypeDisplayRepresentation = "Group"
    static let defaultQuery = ProxyGroupQuery()

    let id: String
    @Property(title: "Name") var name: String
    @Property(title: "Current Node") var currentNode: String?

    init(_ group: ProxyGroup) {
        id = group.name
        name = group.name
        currentNode = group.currentNode?.label.name
    }

    var displayRepresentation: DisplayRepresentation {
        guard let currentNode else { return DisplayRepresentation(title: "\(name)") }
        return DisplayRepresentation(title: "\(name)", subtitle: "\(currentNode)")
    }
}

struct ProxyGroupQuery: EntityStringQuery {
    @Dependency private var automation: ConnectionAutomation

    func entities(for identifiers: [String]) async throws -> [ProxyGroupEntity] {
        await groups().filter { identifiers.contains($0.name) }.map(ProxyGroupEntity.init)
    }

    func entities(matching string: String) async throws -> [ProxyGroupEntity] {
        await groups().filter { $0.name.localizedCaseInsensitiveContains(string) }.map(ProxyGroupEntity.init)
    }

    func suggestedEntities() async throws -> [ProxyGroupEntity] { await groups().map(ProxyGroupEntity.init) }

    func defaultResult() async -> ProxyGroupEntity? {
        await automation.currentSession().catalog.defaultGroup.map(ProxyGroupEntity.init)
    }

    private func groups() async -> [ProxyGroup] { await automation.currentSession().catalog.groups }
}

struct ProxyNodeEntity: AppEntity {
    static let typeDisplayRepresentation: TypeDisplayRepresentation = "Node"
    static let defaultQuery = ProxyNodeQuery()

    let id: String
    @Property(title: "Name") var name: String
    @Property(title: "Protocol") var protocolName: String
    @Property(title: "Latency in Milliseconds") var latency: Int?

    init(_ node: ProxyNode) {
        id = node.name
        name = node.label.name
        protocolName = node.protocolName
        latency = node.milliseconds
    }

    var displayRepresentation: DisplayRepresentation {
        guard let latency else { return DisplayRepresentation(title: "\(name)", subtitle: "\(protocolName)") }
        return DisplayRepresentation(title: "\(name)", subtitle: "\(protocolName), \(latency) ms")
    }
}

struct ProxyNodeQuery: EntityStringQuery {
    @Dependency private var automation: ConnectionAutomation
    @IntentParameterDependency<SelectNodeIntent>(\.$group) private var selection
    @IntentParameterDependency<TestLatencyIntent>(\.$group) private var measurement

    func entities(for identifiers: [String]) async throws -> [ProxyNodeEntity] {
        let wanted = Set(identifiers)
        return await nodes(in: nil).filter { wanted.contains($0.name) }.map(ProxyNodeEntity.init)
    }

    func entities(matching string: String) async throws -> [ProxyNodeEntity] {
        let query = string
        return await nodes(in: group).filter { $0.matches(query) }.map(ProxyNodeEntity.init)
    }

    func suggestedEntities() async throws -> [ProxyNodeEntity] {
        await nodes(in: group).sorted { $0.latencyOrder < $1.latencyOrder }.map(ProxyNodeEntity.init)
    }

    private var group: String? { selection?.group.id ?? measurement?.group.id }

    private func nodes(in group: String?) async -> [ProxyNode] {
        let catalog = await automation.currentSession().catalog
        let groups = group.flatMap(catalog.group(named:)).map { [$0] } ?? catalog.groups
        var seen: Set<String> = []
        return groups.flatMap(\.nodes).filter { $0.isAvailable && seen.insert($0.name).inserted }
    }
}

struct ConnectionStatusEntity: TransientAppEntity {
    static let typeDisplayRepresentation: TypeDisplayRepresentation = "Connection Status"

    @Property(title: "Connected") var isConnected: Bool
    @Property(title: "Connection Method") var method: ConnectionMethodOption
    @Property(title: "Routing Mode") var mode: RoutingModeOption?
    @Property(title: "Node") var node: String?
    @Property(title: "Latency in Milliseconds") var latency: Int?

    init() {
        isConnected = false
        method = .systemProxy
    }

    var displayRepresentation: DisplayRepresentation {
        isConnected ? DisplayRepresentation(title: "Connected") : DisplayRepresentation(title: "Not Connected")
    }
}
