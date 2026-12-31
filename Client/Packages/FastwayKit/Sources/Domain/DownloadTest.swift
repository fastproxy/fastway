public enum DownloadTest: Hashable, Sendable {
    case testing, failed, measured(bytesPerSecond: Double)
}
