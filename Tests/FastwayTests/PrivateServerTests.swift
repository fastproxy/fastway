import Foundation
import Testing
@testable import FastwayCore

@MainActor
struct PrivateServerTests {
    private static let sample = """
    {"at":1700000000,"attempts":5,"successes":4,"ttfbMs":240.3,"jitterMs":18.2,
     "downloadMbps":21.57,"uploadMbps":5.30,"reused":3,"failure":"timeout"}
    """

    private func snapshot(mode: String = "default", selected: String = "h2",
                          negotiated: String? = "h2", running: Bool = false,
                          wireGuard: Bool = false, trafficClass: String? = nil) throws -> PrivateTransports {
        let extra = wireGuard ? """
          {"id":"wireguard","label":"WireGuard","udpPort":51111,"multiplexed":true,"attempts":2,"successes":2,
           "reused":1,"history":[\(Self.sample)]},
        """ : ""
        let data = Data("""
        {"mode":"\(mode)","configured":"h2","selected":"\(selected)",
         "negotiated":\(negotiated.map { "\"\($0)\"" } ?? "null"),"running":\(running),
         \(trafficClass.map { "\"trafficClass\":\"\($0)\"," } ?? "")
         "completed":1,"total":3,"rows":[
          {"id":"h2","label":"HTTP/2 CONNECT","multiplexed":true,"attempts":12,"successes":10,
           "reused":9,"history":[\(Self.sample),\(Self.sample)]},
          \(extra)
          {"id":"hysteria2","label":"Hysteria 2","udpPort":9444,"multiplexed":true,"attempts":1,"successes":0,
           "reused":0,"lastFailure":"quic","history":[{"at":1700000001,"attempts":1,"successes":0,"reused":0,"failure":"quic"}]},
          {"id":"http1","label":"HTTP/1.1 CONNECT","multiplexed":false,"attempts":0,"successes":0,"reused":0,"history":[]},
          {"id":"socks4","label":"SOCKS4 (IPv4)","multiplexed":false,"attempts":0,"successes":0,"reused":0,"history":[]}
        ]}
        """.utf8)
        return try JSONDecoder().decode(PrivateTransports.self, from: data)
    }

    @Test
    func policyAndHistoryKeepRealMeasurementsAndMissingObservationsSeparate() throws {
        let view = try snapshot(mode: "manual", selected: "hysteria2", negotiated: nil)
        #expect(view.policy == .init(mode: .manual, transport: "hysteria2"))
        #expect(view.negotiated == nil)
        #expect(view.selectedName == "Hysteria 2")
        #expect(view.selectedRow?.udpPort == 9444)
        #expect(view.rows[0].udpPort == nil)
        #expect(view.rows[0].history.last?.downloadMbps == 21.57)
        #expect(view.rows[1].history.last?.downloadMbps == nil)
        #expect(view.rows[1].lastFailure == "quic")
        #expect(view.rows[2].history.isEmpty)
        let legacy = try snapshot(negotiated: "http1")
        #expect(legacy.selectedName == "HTTP/2 CONNECT")
        #expect(legacy.negotiatedName == "HTTP/1.1 CONNECT")
        #expect(try snapshot(mode: "smart", selected: "hysteria2").policy ==
                snapshot(mode: "smart", selected: "h2").policy)
    }

    @Test func trafficStatusReportsTheNegotiatedTransportIndependentlyOfThePolicy() throws {
        let waiting = try snapshot(mode: "traffic", negotiated: nil, wireGuard: true)
        #expect(waiting.policy.protocol == nil)
        #expect(waiting.negotiated == nil)
        for (id, reason) in [("h2", "general"), ("h2", "ai"), ("wireguard", "video"),
                             ("wireguard", "download"), ("wireguard", "learned")] {
            let status = try snapshot(mode: "traffic", negotiated: id, wireGuard: true, trafficClass: reason)
            #expect(status.policy == waiting.policy)
            #expect(status.negotiated == id)
            #expect(status.trafficClass == reason)
        }
    }

    @Test
    func protectedRequestsUseSessionAPIAndNeverPutIDsInThePath() async throws {
        let origin = Process()
        let output = Pipe()
        origin.executableURL = URL(fileURLWithPath: "/usr/bin/python3")
        let token = UUID().uuidString
        origin.environment = ["CONTROL_TEST": token]
        origin.arguments = ["-IBu", "-c", """
        import http.server, os, json
        base = '/private/transports'
        seq = [('GET',base,None), ('PUT',base,{'mode':'manual','protocol':'hysteria2'})]
        seq += [('PUT',base,{'mode':mode}) for mode in ('default','traffic','smart','fastest','latency','stable')]
        seq += [('POST',base+'/compare',{'protocols':['h2','hysteria2']}),
                ('POST',base+'/compare',{}), ('DELETE',base+'/compare',None), ('DELETE',base+'/history',None)]
        class Handler(http.server.BaseHTTPRequestHandler):
            def receive(self):
                if self.headers.get('Authorization') != 'Bearer ' + os.environ['CONTROL_TEST']:
                    self.send_error(401)
                    return
                size = int(self.headers.get('Content-Length', 0))
                data = json.loads(self.rfile.read(size)) if size else None
                if data is not None and self.headers.get_content_type() != 'application/json':
                    self.send_error(415)
                    return
                if not seq:
                    self.send_error(404)
                    return
                if (self.command,self.path,data) != seq.pop(0):
                    self.send_error(400)
                    return
                self.send_response(200)
                self.end_headers()
                self.wfile.write(b'{"configured":"h2","selected":"h2","mode":"default","running":false,"total":0,"completed":0,"rows":[]}')
            do_GET = do_POST = do_PUT = do_DELETE = receive
        server = http.server.HTTPServer(('127.0.0.1', 0), Handler)
        print(server.server_port, flush=True)
        server.serve_forever()
        """]
        origin.standardOutput = output
        origin.standardError = FileHandle.nullDevice
        try origin.run()
        defer { origin.terminate(); origin.waitUntilExit() }
        let data = output.fileHandleForReading.availableData
        let port = try #require(UInt16(String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)))
        let client = EngineClient(port: port, secret: token)
        defer { client.close() }
        let wrong = EngineClient(port: port, secret: UUID().uuidString)
        defer { wrong.close() }
        do {
            _ = try await wrong.privateTransports(.status)
            Issue.record("Missing session authorization")
        } catch FastwayError.controller(401) { }
        _ = try await client.privateTransports(.status)
        for mode in [PrivateTransports.Mode.manual, .default, .traffic, .smart, .fastest, .latency, .stable] {
            _ = try await client.privateTransports(.select(.init(mode: mode, transport: "hysteria2")))
        }
        _ = try await client.privateTransports(.compare(["h2", "hysteria2"]))
        _ = try await client.privateTransports(.compare(nil))
        _ = try await client.privateTransports(.cancel)
        _ = try await client.privateTransports(.resetHistory)
        do {
            _ = try await client.privateTransports(.status)
            Issue.record("Unsupported private API must stay unavailable")
        } catch FastwayError.controller(404) { }
    }
}
