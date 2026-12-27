import Foundation

@main
struct SnapshotBenchmark {
    static func main() throws {
        let dir = URL(fileURLWithPath: CommandLine.arguments[1])
        let full = try Data(contentsOf: dir.appendingPathComponent("full.json"))
        let delta = try Data(contentsOf: dir.appendingPathComponent("delta.json"))
        let base = try EngineSnapshot.decode(full, since: nil)
        for (data, previous) in [(full, nil), (delta, Optional(base))] {
            var times: [Double] = []
            for round in 0..<25 {
                let elapsed = try ContinuousClock().measure {
                    let status = try EngineSnapshot.decode(data, since: previous)
                    precondition(status.rules.count == 20_001 && status.groups.count == 6)
                    precondition(status.groups.allSatisfy { $0.nodes.count == 200 })
                }
                if round >= 4 {
                    let d = elapsed.components
                    times.append(Double(d.seconds) * 1000 + Double(d.attoseconds) / 1e15)
                }
            }
            let p50 = String(format: "%.4f", times.sorted()[times.count / 2])
            print(previous == nil ? "Full" : "Incremental", "Swift decode p50", p50, "ms")
        }
    }
}
