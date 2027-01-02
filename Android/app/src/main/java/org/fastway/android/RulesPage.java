package org.fastway.android;

import android.app.AlertDialog;
import android.view.View;
import android.widget.Button;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.ArrayList;
import java.util.HashSet;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Set;

final class RulesPage extends TablePage<RulesPage.Rule> {
    record Rule(int number, String raw, String kind, String condition, String policy, boolean noResolve) {
        static Rule parse(int number, String raw) {
            // Logical conditions can contain nested, comma-separated predicates.
            int depth = 0, first = -1, previous = -1, last = -1;
            for (int i = 0; i < raw.length(); i++) {
                char c = raw.charAt(i);
                if (c == '(') depth++;
                if (c == ')') depth--;
                if (c == ',' && depth == 0) {
                    if (first < 0) first = i;
                    previous = last;
                    last = i;
                }
            }
            if (first < 0) return new Rule(number, raw, "", raw, "", false);
            String policy = raw.substring(last + 1).trim();
            boolean noResolve = previous >= 0 && policy.equals("no-resolve");
            if (noResolve) {
                policy = raw.substring(previous + 1, last).trim();
                last = previous;
            }
            String condition = first == last ? "" : raw.substring(first + 1, last).trim();
            return new Rule(number, raw, raw.substring(0, first).trim(), condition, policy, noResolve);
        }
    }

    record Index(List<Rule> rules, List<String> kinds, List<String> policies) {
        static Index read(JSONArray lines) {
            List<Rule> rows = new ArrayList<>(lines.length());
            Set<String> kinds = new LinkedHashSet<>(), policies = new LinkedHashSet<>();
            for (int i = 0; i < lines.length(); i++) {
                Rule rule = Rule.parse(i + 1, lines.optString(i));
                rows.add(rule);
                kinds.add(rule.kind);
                policies.add(rule.policy);
            }
            return new Index(rows, List.copyOf(kinds), List.copyOf(policies));
        }

        Results find(String term, String kind, String policy) {
            if (!kinds.contains(kind)) kind = "";
            if (!policies.contains(policy)) policy = "";
            List<Rule> matches = new ArrayList<>();
            int direct = 0, reject = 0;
            for (Rule rule : rules) {
                if (!kind.isEmpty() && !rule.kind.equals(kind)) continue;
                if (!policy.isEmpty() && !rule.policy.equals(policy)) continue;
                if (!term.isEmpty() && !rule.raw.toLowerCase(Locale.ROOT).contains(term)) continue;
                matches.add(rule);
                switch (rule.policy) {
                    case "DIRECT" -> direct++;
                    case "REJECT", "REJECT-DROP" -> reject++;
                }
            }
            int n = matches.size();
            String caption = rules.isEmpty() ? "暂无规则" : "匹配 " + n + " / " + rules.size() + " 条";
            if (n > 0) caption += "   ·   代理 " + (n - direct - reject) + "   直连 " + direct + "   拒绝 " + reject;
            return new Results(this, kind, policy, matches, caption);
        }
    }

    record Results(Index index, String kind, String policy, List<Rule> matches, String caption) {}

    private final Button kinds = button("全部类型", false, v -> pick(true));
    private final Button policies = button("全部策略", false, v -> pick(false));
    private final Button reset = button("重置筛选", false, v -> reset());
    private final Button refresh = button("更新规则集", false, v -> providers());
    private final Set<Integer> selected = new HashSet<>();
    private JSONArray source;
    private Index index;
    private String kind = "", policy = "";

    RulesPage(MainActivity host) {
        super(host, Navigation.Screen.RULES, "搜索规则文本", "复制结果");
        pair(header, kinds, policies, 0);
        pair(header, reset, refresh, 8);
        add(header, summary, 12);
        add(header, label("按顺序匹配。搜索仅筛选文本，点选后可复制。", 13), 6);
    }

    @Override void update(JSONObject status) {
        if (!available(status, "规则")) {
            source = null;
            index = null;
            selected.clear();
            return;
        }
        boolean hasProviders = array(status, "ruleProviders").length() > 0;
        refresh.setVisibility(hasProviders ? View.VISIBLE : View.GONE);
        enable(refresh, host.live() && !host.busy());
        JSONArray lines = array(status, "rules");
        if (source == lines) return;
        source = lines;
        index = null;
        showRows(List.of(), "正在读取规则…");
        filter();
    }

    @Override void hidden() {
        if (pending) source = null;
        super.hidden();
    }

    @Override void filter() {
        if (source == null) return;
        JSONArray lines = source;
        Index cached = index;
        String type = kind, target = policy, query = term();
        selected.clear();
        enable(action, false);
        compute(() -> (cached == null ? Index.read(lines) : cached).find(query, type, target), results -> {
            index = results.index;
            kind = results.kind;
            policy = results.policy;
            reset.setVisibility(kind.isEmpty() && policy.isEmpty() && query.isEmpty() ? View.GONE : View.VISIBLE);
            display(kinds, kind.isEmpty() ? "全部类型" : kind);
            display(policies, policy.isEmpty() ? "全部策略" : policy);
            enable(kinds, !index.kinds.isEmpty());
            enable(policies, !index.policies.isEmpty());
            showRows(results.matches, results.caption);
            updateCopy();
        });
    }

    private void pick(boolean byKind) {
        if (index == null) return;
        List<String> values = byKind ? index.kinds : index.policies;
        List<String> options = new ArrayList<>(values.size() + 1);
        options.add(byKind ? "全部类型" : "全部策略");
        options.addAll(values);
        int current = values.indexOf(byKind ? kind : policy) + 1;
        show(new AlertDialog.Builder(host).setTitle(byKind ? "规则类型" : "策略")
                .setSingleChoiceItems(options.toArray(new String[0]), current, (d, i) -> {
                    d.dismiss();
                    String choice = i == 0 ? "" : options.get(i);
                    if (byKind) kind = choice;
                    else policy = choice;
                    filterChanged();
                }).setNegativeButton("取消", null));
    }

    private void reset() {
        kind = policy = "";
        if (search.length() == 0) filterChanged();
        else search.setText("");
    }

    private void providers() {
        JSONArray names = array(host.status(), "ruleProviders");
        List<String> choices = new ArrayList<>();
        for (int i = 0; i < names.length(); i++) choices.add(names.optString(i));
        choose("选择要更新的规则集", choices, "", name -> {
            if (host.live() && !host.busy() && contains(array(host.status(), "ruleProviders"), name)) {
                host.run(request("refreshRules", "provider", name), result -> host.message("规则集已更新。"));
            }
        });
    }

    @Override void bind(Cell cell, Rule rule) {
        boolean checked = selected.contains(rule.number);
        String condition = rule.kind.equals("MATCH") ? "其他所有请求" : rule.condition;
        cell.title().setText(checked ? host.getString(R.string.checked_rule, condition) : condition);
        cell.title().setTextColor(host.getColor(checked ? R.color.fw_accent : R.color.fw_text_primary));
        cell.detail().setText(host.getString(R.string.rule_action, rule.number, rule.kind, rule.policy));
        cell.note().setText(rule.noResolve ? "无需解析域名" : "");
    }

    @Override void tapped(Rule rule) {
        if (!selected.add(rule.number)) selected.remove(rule.number);
        refreshRows();
        updateCopy();
    }

    private void updateCopy() {
        action.setText(selected.isEmpty() ? "复制结果" : "复制选中");
        action.setContentDescription(selected.isEmpty()
                ? "复制全部 " + rows.size() + " 条结果" : "复制选中的 " + selected.size() + " 条规则");
        enable(action, !rows.isEmpty());
    }

    @Override void onAction() {
        if (pending || rows.isEmpty() || source != host.status().optJSONArray("rules")) return;
        String value = copyText(rows, selected);
        if (value == null) host.message("复制内容过长，请先缩小筛选范围。");
        else copy((selected.isEmpty() ? rows.size() : selected.size()) + " 条规则", value);
    }

    static String copyText(List<Rule> visible, Set<Integer> selected) {
        StringBuilder text = new StringBuilder();
        for (Rule rule : visible) {
            if (!selected.isEmpty() && !selected.contains(rule.number)) continue;
            // Keep the UTF-16 clipboard parcel well below the Binder transaction limit.
            if (text.length() + rule.raw.length() > 200_000) return null;
            if (text.length() > 0) text.append('\n');
            text.append(rule.raw);
        }
        return text.toString();
    }
}
