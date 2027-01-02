import AppKit
import Domain
@testable import SettingsFeature
import Testing

struct ImportPromptsTests {
    @Test func localScriptOptInIsSpecificToOneImport() {
        _ = NSApplication.shared
        let option = ProfileImport.scriptOption()
        #expect(option.state == .off)
        option.performClick(nil)
        #expect(option.state == .on)
        #expect(ProfileImport.scriptOption().state == .off)
    }

    @Test func replacementAndWarningsRequireExplicitConfirmation() {
        _ = NSApplication.shared
        let data = ProfileImportPreview(replacing: "old.yaml", nodes: 3, groups: 2, rules: 1, warnings: ["skipped"])
        let prompt = ProfileImport.confirmation(data, filename: "new.yaml", scripted: true)
        #expect(prompt.messageText.contains("old.yaml"))
        #expect(prompt.informativeText.contains("skipped"))
        #expect(prompt.informativeText.contains("new.yaml"))
        #expect(prompt.informativeText.contains("3"))
        #expect(prompt.buttons.count == 2)
        #expect(prompt.buttons.first?.hasDestructiveAction == true)
        #expect(prompt.buttons.first?.keyEquivalent == "")
        #expect(prompt.buttons.last?.keyEquivalent == "\u{1b}")
        let plain = ProfileImport.confirmation(data, filename: "new.yaml", scripted: false)
        #expect(prompt.informativeText != plain.informativeText)
    }
}
