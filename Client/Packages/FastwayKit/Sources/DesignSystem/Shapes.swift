public import SwiftUI

public nonisolated enum Lean {
    public static let ratio: CGFloat = 250.0 / 420.0
}

public nonisolated struct Slash: Shape {
    public init() {}

    public func path(in rect: CGRect) -> Path {
        let offset = min(rect.height * 250 / 420, rect.width)
        return Path { path in
            path.move(to: CGPoint(x: rect.minX + offset, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.maxX, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.maxX - offset, y: rect.maxY))
            path.addLine(to: CGPoint(x: rect.minX, y: rect.maxY))
            path.closeSubpath()
        }
    }
}

nonisolated struct StageBand: Shape {
    let start: CGFloat
    let end: CGFloat

    func path(in rect: CGRect) -> Path {
        let offset = rect.height * 250 / 420
        return Path { path in
            path.move(to: CGPoint(x: rect.minX + rect.width * start + offset, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.minX + rect.width * end + offset, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.minX + rect.width * end, y: rect.maxY))
            path.addLine(to: CGPoint(x: rect.minX + rect.width * start, y: rect.maxY))
            path.closeSubpath()
        }
    }
}
