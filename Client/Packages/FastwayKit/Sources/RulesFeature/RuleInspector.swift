import DesignSystem
import Domain
import FastwayRules
import Session
import SwiftUI

struct RuleInspector: View {
    let session: SessionStore
    let results: RuleResults
    let selection: RuleSelection

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                if let position = selection.position(in: results) {
                    RuleDetail(session: session, rule: results.rows[position])
                } else {
                    Text(selection.ids.isEmpty ? tr("No Rule Selected") : tr("\(selection.ids.count) rules selected"))
                        .foregroundStyle(Theme.Text.secondary)
                }
            }
            .padding(Theme.Spacing.page)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .background { SidebarBackground().ignoresSafeArea() }
    }
}

private struct RuleDetail: View {
    let session: SessionStore
    let rule: RoutingRule

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(rule.isFinal ? tr("All other requests") : rule.condition)
                .font(.title2)
                .fontWeight(.medium)
                .textSelection(.enabled)
            Text(rule.kind).font(.callout.monospaced()).foregroundStyle(Theme.Text.secondary)
        }
        VStack(alignment: .leading, spacing: 10) {
            FactRow(tr("Order"), value: rule.number.formatted(.number.grouping(.never)))
            Hairline()
            RuleFact(title: tr("Policy")) {
                SlashKey(rule.target, color: rule.outcome.color, lineLimit: nil)
                    .foregroundStyle(rule.outcome == .reject ? Theme.Status.error : Theme.Text.primary)
            }
            RuleNode(session: session, target: rule.target)
            if rule.skipsResolution {
                Hairline()
                FactRow(tr("Domain Resolution"), value: tr("Skipped"))
            }
            Hairline()
            RuleFact(title: tr("Rule text")) {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(rule.raw)
                        .font(.callout.monospaced())
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    CopyButton(tr("Copy"), text: rule.raw)
                }
            }
        }
    }
}

private struct RuleNode: View {
    let session: SessionStore
    let target: String

    var body: some View {
        if let node = session.catalog.group(named: target)?.current {
            Hairline()
            RuleFact(title: tr("Current Node")) { Text(NodeLabel(node).name).textSelection(.enabled) }
        }
    }
}

private struct RuleFact<Content: View>: View {
    let title: String
    @ViewBuilder let content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title).font(.callout).foregroundStyle(Theme.Text.secondary)
            content
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .contain)
    }
}
