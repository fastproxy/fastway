import Foundation

func tr(_ key: String.LocalizationValue) -> String {
    String(localized: key, bundle: .module)
}
