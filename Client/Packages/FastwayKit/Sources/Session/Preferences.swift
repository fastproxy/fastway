public import Foundation
public import Observation

public enum AppearancePreference: String, CaseIterable, Sendable {
    case system, light, dark
}

@Observable
public final class Preferences {
    public var appearance: AppearancePreference {
        didSet { defaults.set(appearance.rawValue, forKey: Key.appearance) }
    }

    public var showsMenuBarItem: Bool {
        didSet { defaults.set(showsMenuBarItem, forKey: Key.menuBarItem) }
    }

    public var showsMenuBarRate: Bool {
        didSet { defaults.set(showsMenuBarRate, forKey: Key.menuBarRate) }
    }

    public var notifiesOnDisconnect: Bool {
        didSet { defaults.set(notifiesOnDisconnect, forKey: Key.notifications) }
    }

    @ObservationIgnored private let defaults: UserDefaults

    private enum Key {
        static let appearance = "appearance"
        static let menuBarItem = "showsMenuBarItem"
        static let menuBarRate = "showsMenuBarRate"
        static let notifications = "notifiesOnDisconnect"
    }

    public init(defaults: UserDefaults = .standard) {
        defaults.register(defaults: [Key.menuBarItem: true, Key.menuBarRate: true])
        self.defaults = defaults
        appearance = AppearancePreference(rawValue: defaults.string(forKey: Key.appearance) ?? "") ?? .system
        showsMenuBarItem = defaults.bool(forKey: Key.menuBarItem)
        showsMenuBarRate = defaults.bool(forKey: Key.menuBarRate)
        notifiesOnDisconnect = defaults.bool(forKey: Key.notifications)
    }
}
