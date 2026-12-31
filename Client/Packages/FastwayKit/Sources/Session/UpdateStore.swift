public import Domain
public import Foundation
public import Observation

@Observable
public final class UpdateStore {
    public enum Status: Equatable, Sendable {
        case idle, checking, current, available(AppRelease), failed(UpdateError)
    }

    public private(set) var status = Status.idle
    public private(set) var lastChecked: Date?
    private var mutedUntil: Date?
    public var checksAutomatically: Bool {
        didSet {
            defaults.set(checksAutomatically, forKey: Key.automatic)
            if checksAutomatically { checkIfDue() }
        }
    }

    public let version: AppVersion?

    @ObservationIgnored private let service: any UpdateService
    @ObservationIgnored private let defaults: UserDefaults
    @ObservationIgnored private var timer: Task<Void, Never>?
    @ObservationIgnored private var request: Task<Void, Never>?
    @ObservationIgnored private var isManual = false

    private static let interval: TimeInterval = 24 * 60 * 60

    private enum Key {
        static let automatic = "checksForUpdates"
        static let lastChecked = "lastUpdateCheck"
        static let release = "availableRelease"
        static let mutedUntil = "updateReminderMutedUntil"
    }

    public init(service: any UpdateService, version: AppVersion?, defaults: UserDefaults = .standard) {
        defaults.register(defaults: [Key.automatic: true])
        self.service = service
        self.version = version
        self.defaults = defaults
        checksAutomatically = defaults.bool(forKey: Key.automatic)
        lastChecked = defaults.object(forKey: Key.lastChecked) as? Date
        mutedUntil = defaults.object(forKey: Key.mutedUntil) as? Date
        endMuteIfDue(at: .now)
        if let data = defaults.data(forKey: Key.release), let release = try? JSONDecoder().decode(AppRelease.self, from: data),
           isNewer(release) {
            status = .available(release)
        }
    }

    public var available: AppRelease? {
        if case .available(let release) = status { release } else { nil }
    }

    public var reminder: AppRelease? { mutedUntil == nil ? available : nil }

    public func muteForToday(_ now: Date = .now, calendar: Calendar = .current) {
        mutedUntil = calendar.dateInterval(of: .day, for: now)?.end
        defaults.set(mutedUntil, forKey: Key.mutedUntil)
    }

    public func endMuteIfDue(at now: Date) {
        guard let mutedUntil, now >= mutedUntil else { return }
        self.mutedUntil = nil
        defaults.removeObject(forKey: Key.mutedUntil)
    }

    public func start() {
        guard version != nil, timer == nil else { return }
        timer = Task { [weak self] in
            while !Task.isCancelled {
                self?.endMuteIfDue(at: .now)
                self?.checkIfDue()
                try? await Task.sleep(for: .seconds(3600))
            }
        }
    }

    @discardableResult
    public func check() -> Task<Void, Never> {
        isManual = true
        status = .checking
        return request ?? makeRequest()
    }

    private func checkIfDue() {
        guard version != nil, checksAutomatically else { return }
        if let lastChecked, (0..<Self.interval).contains(Date.now.timeIntervalSince(lastChecked)) { return }
        if request == nil { _ = makeRequest() }
    }

    private func makeRequest() -> Task<Void, Never> {
        let task = Task {
            do throws(UpdateError) {
                finish(try await service.latestRelease())
            } catch {
                if isManual { status = .failed(error) }
            }
            request = nil
            isManual = false
        }
        request = task
        return task
    }

    private func finish(_ release: AppRelease) {
        let isNewer = isNewer(release)
        lastChecked = .now
        defaults.set(lastChecked, forKey: Key.lastChecked)
        defaults.set(isNewer ? try? JSONEncoder().encode(release) : nil, forKey: Key.release)
        status = isNewer ? .available(release) : .current
    }

    private func isNewer(_ release: AppRelease) -> Bool { version.map { release.version > $0 } ?? true }
}
