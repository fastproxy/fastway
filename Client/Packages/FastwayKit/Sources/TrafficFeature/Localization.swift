import Foundation

nonisolated func tr(_ key: String.LocalizationValue) -> String {
    String(localized: key, bundle: .module)
}
