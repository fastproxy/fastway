import Domain
import FastwayCore
import Foundation

extension ClientError {
    nonisolated init(_ error: any Error, profileFailure: ClientError = .invalidProfile) {
        if let issue = error as? TunnelIssue {
            self = issue == .withdrawalTimeout ? .tunnelWithdrawalTimeout : .tunnelFailed(.init(issue))
            return
        }
        guard let error = error as? FastwayError else {
            let system = error as NSError
            self = .unknown("\(system.domain) \(system.code)")
            return
        }
        self = switch error {
        case .invalidProfile(let reason): profileFailure == .invalidProfile ? Self.rejection(reason) : profileFailure
        case .companyVPN: .companyVPNConfiguration
        case .savedSelectionUnavailable: .savedSelectionUnavailable
        case .savedSelectionLimit: .savedSelectionLimit
        case .missingProfile: .missingProfile
        case .missingEngine: .missingEngine
        case .subscriptionRefresh: .subscriptionRefreshFailed
        case .engineStart: .engineStartFailed
        case .tunnelStart(let detail):
            ["管理员授权已取消。", "已取消安装 TUN 服务。"].contains(detail)
                ? .tunnelAuthorizationCancelled : .tunnelFailed(.init(detail: detail))
        case .controller(let status): .requestFailed(status)
        case .noNetworkService: .noNetworkService
        case .networkPermission: .networkPermissionDenied
        case .networkConfiguration(let code): .networkConfigurationFailed(Int(code))
        case .anotherInstance: .anotherInstanceRunning
        case .proxyUnreachable: .proxyUnreachable
        case .proxyOverridden: .proxyOverridden
        }
    }
}

extension Domain.RoutingMode {
    nonisolated init(_ mode: FastwayCore.RoutingMode) {
        self = switch mode {
        case .rule: .rule
        case .global: .global
        case .direct: .direct
        }
    }
}

extension FastwayCore.RoutingMode {
    nonisolated init(_ mode: Domain.RoutingMode) {
        self = switch mode {
        case .rule: .rule
        case .global: .global
        case .direct: .direct
        }
    }
}

extension Subscription {
    nonisolated init(_ setting: SubscriptionSetting) {
        self.init(
            name: setting.name, address: setting.address, refreshMinutes: setting.refreshMinutes,
            addGroup: setting.addGroup, canRemove: setting.canRemove == true,
            autoPolicy: setting.autoPolicy.map { $0 == .adaptive ? .adaptive : .urlTest }
        )
    }
}

extension Catalog {
    nonisolated init(_ catalog: SubscriptionCatalog) {
        self.init(
            groups: catalog.groups.map(ProxyGroup.init),
            providers: catalog.providers.map(ProviderStatus.init),
            standbyUntil: catalog.standbyUntil.map { Date(timeIntervalSince1970: TimeInterval($0)) }
        )
    }
}

extension ProxyGroup {
    nonisolated init(_ group: FastwayCore.EngineSnapshot.Group) {
        self.init(
            name: group.name, kind: group.kind, current: group.current, pinned: group.fixed, website: group.website,
            bulk: group.bulkCurrent, isMultiplexed: group.multiplexed == true, canRemember: group.fixedIdentity != nil,
            nodes: group.nodes.map(ProxyNode.init)
        )
    }
}

extension ProxyNode {
    nonisolated init(_ node: FastwayCore.EngineSnapshot.Node) {
        let latency: Latency = if let delay = node.delay {
            .measured(Int(clamping: delay))
        } else if !node.available {
            .unsupported
        } else if node.tested {
            .timedOut
        } else {
            node.nodeId == nil ? .notApplicable : .untested
        }
        self.init(
            name: node.name, kind: node.kind, network: node.network, protocolVersion: node.protocolVersion,
            latency: latency, isAvailable: node.available, isBuiltIn: node.kind == "内置", engineID: node.nodeId, supportsUDP: node.udp,
            isExcluded: node.excluded == true
        )
    }
}

extension ProviderStatus {
    nonisolated init(_ provider: FastwayCore.EngineSnapshot.Provider) {
        self.init(
            name: provider.name, nodeCount: provider.nodes, skippedCount: provider.skipped ?? 0,
            usage: provider.usage.map {
                SubscriptionUsage(
                    used: $0.used, total: $0.total,
                    expires: $0.expire > 0 ? Date(timeIntervalSince1970: TimeInterval($0.expire)) : nil
                )
            },
            refreshMinutes: Int(clamping: provider.refreshSeconds / 60)
        )
    }
}

extension Domain.EngineSnapshot {
    nonisolated init(_ snapshot: FastwayCore.EngineSnapshot, catalog: Catalog) {
        self.init(
            mode: .init(snapshot.mode),
            proxyPort: Int(snapshot.proxyPort),
            counters: TrafficCounters(
                uploaded: snapshot.uploadTotal, downloaded: snapshot.downloadTotal,
                activeConnections: snapshot.activeCount
            ),
            catalog: catalog,
            catalogRevision: snapshot.catalogRevision,
            rules: snapshot.rules,
            rulesRevision: snapshot.rulesRevision,
            warning: snapshot.warning.map(EngineWarning.init),
            standby: snapshot.standby.map(StandbyStatus.init),
            quality: snapshot.quality.map(ConnectionQuality.init)
        )
    }
}

extension ConnectionQuality {
    nonisolated init(_ value: FastwayCore.EngineSnapshot.Quality) {
        self.init(
            successes: value.successes, failures: value.failures, standbyRecoveries: value.standbyRecoveries,
            medianMilliseconds: value.medianDialMs.map { Int(clamping: $0) }, preconnectHits: value.preconnectHits,
            tcpFailures: value.tcpFailures, tlsFailures: value.tlsFailures, quicFailures: value.quicFailures,
            connectFailures: value.connectFailures, backoffWaits: value.backoffWaits
        )
    }
}

extension StandbyStatus {
    nonisolated init(_ standby: FastwayCore.EngineSnapshot.Standby) {
        let state: State = switch standby.state {
        case .ready: .ready
        case .active: .active
        case .expired: .expired
        case .unavailable: .unavailable
        }
        self.init(state: state, until: Date(timeIntervalSince1970: TimeInterval(standby.until)), activeCount: standby.activeCount)
    }
}

extension EngineWarning {
    nonisolated init(_ text: String) {
        self = switch text {
        case "原全局策略组已移除，已恢复默认策略组。": .globalGroupRemoved
        case "订阅更新会使固定线路失效，已保留原订阅。请重新选择节点或取消固定后刷新。": .pinnedNodeWouldDisappear
        case "订阅刷新失败，已保留原节点。请检查订阅和网络。": .subscriptionRefreshFailed
        case "规则集更新失败，已保留上次验证通过的分流规则。": .ruleSetRefreshFailed
        default: .other(text)
        }
    }
}

extension PrivateSelectionMode {
    nonisolated init(_ mode: PrivateTransports.Mode) {
        self = switch mode {
        case .default: .standard
        case .manual: .manual
        case .traffic: .traffic
        case .smart: .smart
        case .fastest: .fastest
        case .latency: .latency
        case .stable: .stable
        }
    }
}

extension PrivateTransports.Request {
    nonisolated init(_ request: PrivateServerRequest) {
        self = switch request {
        case .status: .status
        case .select(let policy): .select(.init(policy))
        case .compare(let ids): .compare(ids)
        case .cancel: .cancel
        case .resetHistory: .resetHistory
        }
    }
}

extension PrivateTransports.Policy {
    nonisolated init(_ policy: PrivatePolicy) {
        let mode: PrivateTransports.Mode = switch policy.mode {
        case .standard: .default
        case .manual: .manual
        case .traffic: .traffic
        case .smart: .smart
        case .fastest: .fastest
        case .latency: .latency
        case .stable: .stable
        }
        self.init(mode: mode, transport: policy.protocolID ?? "")
    }
}

extension PrivateServerStatus {
    nonisolated init(_ transports: PrivateTransports) {
        self.init(
            configuredID: transports.configured, selectedID: transports.selected, negotiatedID: transports.negotiated,
            mode: .init(transports.mode), isRunning: transports.running, completed: transports.completed,
            total: transports.total, protocols: transports.rows.map(PrivateProtocol.init), trafficClass: transports.trafficClass
        )
    }
}

extension PrivateProtocol {
    nonisolated init(_ row: PrivateTransports.Row) {
        self.init(
            id: row.id, name: row.label, isMultiplexed: row.multiplexed, attempts: row.attempts,
            successes: row.successes, reused: row.reused, lastFailure: row.lastFailure.map(PrivateFailure.init(code:)),
            history: row.history.map(PrivateMeasurement.init), udpPort: row.udpPort
        )
    }
}

extension PrivateMeasurement {
    nonisolated init(_ sample: PrivateTransports.Sample) {
        self.init(
            date: Date(timeIntervalSince1970: sample.at), attempts: sample.attempts, successes: sample.successes,
            reused: sample.reused, firstByteMilliseconds: sample.ttfbMs, jitterMilliseconds: sample.jitterMs,
            downloadMbps: sample.downloadMbps, uploadMbps: sample.uploadMbps,
            failure: sample.failure.map(PrivateFailure.init(code:))
        )
    }
}
