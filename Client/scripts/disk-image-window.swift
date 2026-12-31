import AppKit

let arguments = CommandLine.arguments
guard arguments.count == 3 else {
    FileHandle.standardError.write(Data("usage: disk-image-window.swift <mounted volume> <color catalog>\n".utf8))
    exit(2)
}
let volume = URL(filePath: arguments[1], directoryHint: .isDirectory)
let catalog = URL(filePath: arguments[2], directoryHint: .isDirectory)

enum Layout {
    static let content = CGSize(width: 660, height: 400)
    static let titleBar: CGFloat = 32
    static let icon: CGFloat = 128
    static let text: CGFloat = 13
    static let row: CGFloat = 184
    static let app: CGFloat = 140
    static let applications: CGFloat = 520
    static let baseline: CGFloat = 236
    static let lean: CGFloat = 250 / 420
}

struct Palette {
    let catalog: URL

    func color(_ name: String) throws -> CGColor {
        struct Entry: Decodable {
            struct Value: Decodable { let components: [String: String] }
            let color: Value
        }
        struct Contents: Decodable { let colors: [Entry] }
        let file = catalog.appending(path: "\(name).colorset/Contents.json")
        let components = try JSONDecoder().decode(Contents.self, from: Data(contentsOf: file)).colors[0].color.components
        let channels = ["red", "green", "blue"].map { key in
            CGFloat(components[key].flatMap { UInt8($0.dropFirst(2), radix: 16) } ?? 0) / 255
        }
        return CGColor(srgbRed: channels[0], green: channels[1], blue: channels[2], alpha: 1)
    }
}

func slash(x: CGFloat, bottom: CGFloat, width: CGFloat, height: CGFloat) -> CGPath {
    let offset = height * Layout.lean
    let path = CGMutablePath()
    path.addLines(between: [
        CGPoint(x: x, y: bottom), CGPoint(x: x + offset, y: bottom - height),
        CGPoint(x: x + offset + width, y: bottom - height), CGPoint(x: x + width, y: bottom),
    ])
    path.closeSubpath()
    return path
}

func drawBackground(in context: CGContext, palette: Palette) throws {
    let size = Layout.content
    let gradient = CGGradient(
        colorsSpace: CGColorSpace(name: CGColorSpace.sRGB),
        colors: [try palette.color("StageTop"), try palette.color("StageBottom")] as CFArray, locations: [0, 1])!
    context.drawLinearGradient(gradient, start: .zero, end: CGPoint(x: 0, y: size.height), options: [])

    let heights: [CGFloat] = [8, 12, 18, 27, 40, 60, 90, 135, 190, 260]
    for (index, height) in heights.enumerated() {
        let x = 222 + CGFloat(index) * 17
        context.setFillColor(try palette.color(index < 7 ? "StageBar" : "BrandPrimary"))
        context.addPath(slash(x: x, bottom: Layout.baseline, width: 11, height: height))
        context.fillPath()
    }
}

func background(palette: Palette) throws -> Data {
    let representations = try [1, 2].map { scale in
        let bitmap = NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: Int(Layout.content.width) * scale,
            pixelsHigh: Int(Layout.content.height) * scale, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true,
            isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
            .retagging(with: .sRGB)!
        let context = NSGraphicsContext(bitmapImageRep: bitmap)!.cgContext
        context.translateBy(x: 0, y: Layout.content.height * CGFloat(scale))
        context.scaleBy(x: CGFloat(scale), y: -CGFloat(scale))
        try drawBackground(in: context, palette: palette)
        bitmap.size = Layout.content
        return bitmap
    }
    return NSBitmapImageRep.representationOfImageReps(in: representations, using: .tiff, properties: [
        .compressionMethod: NSBitmapImageRep.TIFFCompression.lzw.rawValue
    ])!
}

extension Data {
    mutating func big<T: FixedWidthInteger>(_ value: T) { Swift.withUnsafeBytes(of: value.bigEndian) { append(contentsOf: $0) } }

    mutating func pascal(_ text: String, size: Int) {
        let bytes = Data(text.utf8.prefix(size - 1))
        append(UInt8(bytes.count))
        append(bytes)
        append(Data(count: size - 1 - bytes.count))
    }

    mutating func tagged(_ tag: Int16, _ value: Data) {
        big(tag)
        big(Int16(value.count))
        append(value)
        if value.count % 2 == 1 { append(0) }
    }
}

func unicode(_ text: String) -> Data {
    var data = Data()
    for unit in text.utf16 { data.big(unit) }
    return data
}

func identifier(of url: URL) throws -> UInt32 {
    UInt32(truncatingIfNeeded: try FileManager.default.attributesOfItem(atPath: url.path())[.systemFileNumber] as! Int)
}

func seconds(of url: URL) throws -> UInt32 {
    let date = try FileManager.default.attributesOfItem(atPath: url.path())[.creationDate] as! Date
    return UInt32(date.timeIntervalSince1970 + 2_082_844_800)
}

func alias(volume: URL, folder: String, file: String) throws -> Data {
    let name = "Fastway"
    let parent = volume.appending(path: folder)
    let target = parent.appending(path: file)
    let volumeDate = try seconds(of: volume)
    let fileDate = try seconds(of: target)
    let parentID = try identifier(of: parent)
    var body = Data()
    body.big(Int16(0))
    body.pascal(name, size: 28)
    body.big(volumeDate)
    body.append(Data("H+".utf8))
    body.big(Int16(5))
    body.big(parentID)
    body.pascal(file, size: 64)
    body.big(try identifier(of: target))
    body.big(fileDate)
    body.append(Data(count: 8))
    body.big(Int16(-1))
    body.big(Int16(-1))
    body.big(UInt32(0))
    body.append(Data(count: 12))
    body.tagged(0, Data(folder.utf8))
    for (tag, date) in [(Int16(16), volumeDate), (17, fileDate)] {
        var value = Data()
        value.big(UInt64(date) << 16)
        body.tagged(tag, value)
    }
    var path = Data()
    path.big(parentID)
    body.tagged(1, path)
    body.tagged(2, Data("\(name):\(folder):\(file)".utf8))
    for (tag, text) in [(Int16(14), file), (15, name)] {
        var value = Data()
        value.big(UInt16(text.utf16.count))
        value.append(unicode(text))
        body.tagged(tag, value)
    }
    body.tagged(18, Data("/\(folder)/\(file)".utf8))
    body.tagged(19, Data("/Volumes/\(name)".utf8))
    body.big(Int16(-1))
    body.big(Int16(0))
    var data = Data(count: 4)
    data.big(UInt16(body.count + 8))
    data.big(UInt16(2))
    return data + body
}

struct Record {
    let name: String
    let code: String
    let type: String
    let value: Data

    static func blob(_ name: String, _ code: String, _ content: Data) -> Record {
        var value = Data()
        value.big(UInt32(content.count))
        return Record(name: name, code: code, type: "blob", value: value + content)
    }

    static func plist(_ code: String, _ content: [String: Any]) throws -> Record {
        blob(".", code, try PropertyListSerialization.data(fromPropertyList: content, format: .binary, options: 0))
    }

    static func number(_ code: String, _ number: UInt32) -> Record {
        var value = Data()
        value.big(number)
        return Record(name: ".", code: code, type: "long", value: value)
    }

    static func position(_ name: String, x: CGFloat, y: CGFloat) -> Record {
        var content = Data()
        content.big(UInt32(x))
        content.big(UInt32(y))
        content.append(contentsOf: [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0])
        return blob(name, "Iloc", content)
    }
}

func finderStore(_ records: [Record]) -> Data {
    let page = 4096
    var leaf = Data()
    leaf.big(UInt32(0))
    leaf.big(UInt32(records.count))
    for record in records.sorted(by: { ($0.name.lowercased(), $0.code) < ($1.name.lowercased(), $1.code) }) {
        leaf.big(UInt32(record.name.utf16.count))
        leaf.append(unicode(record.name))
        leaf.append(Data((record.code + record.type).utf8))
        leaf.append(record.value)
    }
    precondition(leaf.count <= page)
    leaf.append(Data(count: page - leaf.count))

    var tree = Data()
    for value in [2, 0, records.count, 1, page] { tree.big(UInt32(value)) }
    tree.append(Data(count: 32 - tree.count))

    var root = Data()
    root.big(UInt32(3))
    root.big(UInt32(0))
    for address in [2048 | 11, 32 | 5, 4096 | 12] { root.big(UInt32(address)) }
    root.append(Data(count: 253 * 4))
    root.big(UInt32(1))
    root.append(4)
    root.append(Data("DSDB".utf8))
    root.big(UInt32(1))
    for width in 0..<32 {
        let isFree = (6...10).contains(width) || (13...30).contains(width)
        root.big(UInt32(isFree ? 1 : 0))
        if isFree { root.big(UInt32(1) << UInt32(width)) }
    }
    root.append(Data(count: 2048 - root.count))

    var store = Data()
    store.big(UInt32(1))
    store.append(Data("Bud1".utf8))
    for value in [2048, 2048, 2048] { store.big(UInt32(value)) }
    store.append(Data(count: 16))
    store.append(tree)
    store.append(Data(count: 2048 - 64))
    return store + root + leaf
}

let folder = ".background"
let file = "background.tiff"
let manager = FileManager.default
try manager.createDirectory(at: volume.appending(path: folder), withIntermediateDirectories: true)
try background(palette: Palette(catalog: catalog)).write(to: volume.appending(path: folder).appending(path: file))

let frame = CGRect(x: 240, y: 180, width: Layout.content.width, height: Layout.content.height + Layout.titleBar)
let records = [
    try Record.plist("bwsp", [
        "ContainerShowSidebar": false, "ShowPathbar": false, "ShowSidebar": false, "ShowStatusBar": false,
        "ShowTabView": false, "ShowToolbar": false, "SidebarWidth": 0,
        "WindowBounds": "{{\(Int(frame.minX)), \(Int(frame.minY))}, {\(Int(frame.width)), \(Int(frame.height))}}",
    ]),
    try Record.plist("icvp", [
        "arrangeBy": "none", "backgroundColorBlue": 1.0, "backgroundColorGreen": 1.0, "backgroundColorRed": 1.0,
        "backgroundImageAlias": try alias(volume: volume, folder: folder, file: file), "backgroundType": 2,
        "gridOffsetX": 0.0, "gridOffsetY": 0.0, "gridSpacing": 100.0, "iconSize": Double(Layout.icon),
        "labelOnBottom": true, "showIconPreview": true, "showItemInfo": false, "textSize": Double(Layout.text),
        "viewOptionsVersion": 1,
    ]),
    .number("vSrn", 1),
    .position("Fastway.app", x: Layout.app, y: Layout.row),
    .position("Applications", x: Layout.applications, y: Layout.row),
]
try finderStore(records).write(to: volume.appending(path: ".DS_Store"))

let icon = volume.appending(path: ".VolumeIcon.icns")
try manager.copyItem(at: volume.appending(path: "Fastway.app/Contents/Resources/Fastway.icns"), to: icon)
var finderInfo = [UInt8](repeating: 0, count: 32)
finderInfo[8] = 0x04
guard setxattr(volume.path(), "com.apple.FinderInfo", &finderInfo, finderInfo.count, 0, 0) == 0 else {
    throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
}
