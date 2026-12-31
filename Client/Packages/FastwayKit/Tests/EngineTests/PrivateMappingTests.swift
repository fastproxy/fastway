import Domain
@testable import Engine
import FastwayCore
import Foundation
import Testing

struct PrivateMappingTests {
    @Test func trafficModeUsesBothPairedTransportsAndSendsNoManualOverride() throws {
        let json = """
        {"mode":"traffic","configured":"h2","selected":"h2","negotiated":"wireguard","trafficClass":"video",
         "running":false,"completed":0,"total":0,"rows":[
          {"id":"h2","label":"HTTP/2 CONNECT","multiplexed":true,"attempts":0,"successes":0,"reused":0,"history":[]},
          {"id":"wireguard","label":"WireGuard","udpPort":51111,"multiplexed":true,
           "attempts":1,"successes":1,"reused":0,"history":[]}]}
        """
        let snapshot = try JSONDecoder().decode(PrivateTransports.self, from: Data(json.utf8))
        let status = PrivateServerStatus(snapshot)
        #expect(status.availableModes.contains(.traffic))
        #expect(status.mode == .traffic)
        #expect(status.usesProtocol("h2"))
        #expect(status.usesProtocol("wireguard"))
        #expect(!status.usesProtocol("h3"))
        #expect(status.protocols.last?.udpPort == 51111)
        #expect(status.trafficClass == "video")
        #expect(status.lastTrafficLabel != nil)
        let policy = PrivateTransports.Policy(status.policy)
        #expect(policy.mode == .traffic)
        #expect(policy.protocol == nil)
    }

    @Test func unpairedConfigurationKeepsTheRegularSelectionModes() throws {
        let json = """
        {"mode":"manual","configured":"h2","selected":"h2","running":false,"completed":0,"total":0,
         "rows":[{"id":"h2","label":"HTTP/2 CONNECT","multiplexed":true,
                  "attempts":0,"successes":0,"reused":0,"history":[]}]}
        """
        let snapshot = try JSONDecoder().decode(PrivateTransports.self, from: Data(json.utf8))
        let status = PrivateServerStatus(snapshot)
        #expect(!status.availableModes.contains(.traffic))
        #expect(status.availableModes.contains(.manual))
        #expect(status.lastTrafficLabel == nil)
        #expect(status.selected?.udpPort == nil)
        #expect(PrivateTransports.Policy(status.policy).protocol == "h2")
    }
}
