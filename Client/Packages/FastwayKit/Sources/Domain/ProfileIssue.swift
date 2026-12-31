import Foundation

public enum ProfileIssue: Equatable, Sendable {
    case unreadableFile, storage, component, verification, timedOut, conversion
    case scriptFileType, scriptTooLarge, scriptEncoding, scriptIsolation, scriptSyntax, scriptMissingMain
    case scriptFailed, scriptResult, scriptMemory, scriptTimedOut, scriptScope
    case invalidLine(Int), invalidRule(Int), missingRuleSet(rule: Int), ruleSetTooLarge(rule: Int), unreadableRuleData(rule: Int)
    case unavailableFirstChoice, unknownTarget, groupType, duplicateName, cyclicGroups, missingNodes
    case privateIdentity, tooManyRuleSets, ruleSetAddress, invalidRuleSet, unknownRuleSet, ruleData, unloadable
    case missingNoResolve(rule: Int), privacyNode, singlePrivateNode, nestedAdaptive
    case adaptiveMembers, mixedAdaptive, adaptiveConflict, auxiliaryTransport
    case other(String)

    public var message: String {
        switch self {
        case .unreadableFile: tr("Couldn’t read the file. Choose a local file you can open.")
        case .storage: tr("Couldn’t save the configuration. Check file permissions and free disk space.")
        case .component: tr("A script component is missing. Reinstall Fastway.")
        case .verification: tr("Couldn’t check the configuration. Check its file format.")
        case .timedOut: tr("Checking the configuration took too long.")
        case .conversion: tr("Couldn’t convert the file. Check its YAML or JSON. Private identities and standby configurations don’t support scripts.")
        case .scriptFileType: tr("Scripts need a local YAML or JSON configuration and a .js file.")
        case .scriptTooLarge: tr("The script exceeds 1 MB.")
        case .scriptEncoding: tr("The script must be UTF-8 text of 1 MB or less.")
        case .scriptIsolation: tr("The script couldn’t be isolated, so it didn’t run.")
        case .scriptSyntax: tr("The script couldn’t load. Check its syntax and top-level code.")
        case .scriptMissingMain: tr("The script must define main(config, profileName).")
        case .scriptFailed: tr("The script’s main function reported an error.")
        case .scriptResult: tr("The script’s main function must return a configuration object.")
        case .scriptMemory: tr("The script used too much memory or produced more than 20 MB.")
        case .scriptTimedOut: tr("The script timed out or quit unexpectedly.")
        case .scriptScope: tr("The script can change only rules and groups.")
        case .invalidLine(let line): tr("Line \(line) has an invalid format or value. Check indentation, quotes, and field types.")
        case .invalidRule(let rule): tr("Rule \(rule) is invalid. Check its type, parameters, and policy.")
        case .missingRuleSet(let rule): tr("Rule \(rule) refers to a missing rule provider.")
        case .ruleSetTooLarge(let rule): tr("Rule \(rule) takes the rule index over 128 MB. Split or shorten its rule set.")
        case .unreadableRuleData(let rule): tr("Couldn’t load data for rule \(rule). Check its GEOIP, GEOSITE, or rule set name and path.")
        case .unavailableFirstChoice: tr("Skipping an unavailable node would switch a group to DIRECT. Fix the node, or put the policy you want first.")
        case .unknownTarget: tr("A rule or group refers to an unknown node or group.")
        case .groupType: tr("Groups support only select, url-test, fallback, and adaptive.")
        case .duplicateName: tr("Nodes and groups must have different names.")
        case .cyclicGroups: tr("Groups refer to each other in a loop or are nested too deeply.")
        case .missingNodes: tr("No usable nodes. Check proxies, proxy-providers, and node settings.")
        case .privateIdentity: tr("The private node address or this Mac’s identity is invalid.")
        case .tooManyRuleSets: tr("More than 64 rule providers. Combine some lists.")
        case .ruleSetAddress: tr("Remote rule sets need an HTTPS address.")
        case .invalidRuleSet: tr("A rule provider is invalid. Check its type, format, and path.")
        case .unknownRuleSet: tr("A rule refers to a missing rule provider.")
        case .ruleData: tr("Couldn’t read rule data. Check the GEOIP, GEOSITE, and rule set files.")
        case .unloadable: tr("Couldn’t load the configuration. Check its files, rules, groups, and nodes.")
        case .missingNoResolve(let rule): tr("Add no-resolve to IP rule \(rule) so privacy mode doesn’t look it up with this Mac’s DNS.")
        case .privacyNode: tr("Privacy modes support only manual select groups. Turn off preconnection and automatic reuse.")
        case .singlePrivateNode: tr("This private transport supports one local node. Remove subscriptions and standby routes.")
        case .nestedAdaptive: tr("An adaptive group can’t be nested or used as another group’s fallback.")
        case .adaptiveMembers: tr("Adaptive groups can contain only nodes and providers. An empty group can fall back only to REJECT.")
        case .mixedAdaptive: tr("Put private gateways and other nodes in separate adaptive groups, then route with rules.")
        case .adaptiveConflict: tr("Adaptive groups don’t work with single-gateway settings. Check privacy mode, private Hysteria 2, standby, and listener ports.")
        case .auxiliaryTransport: tr("Auxiliary transports need a paired private gateway. Set x-fastway-transport-port to a port other than the main one.")
        case .other: tr("Couldn’t import the configuration")
        }
    }

    public var technicalDetail: String? {
        if case .other(let detail) = self, !detail.isEmpty { detail } else { nil }
    }
}
