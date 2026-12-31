package org.fastway.android;

import android.app.AlertDialog;
import android.view.View;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;

import org.fastway.android.NodeCatalog.Group;
import org.fastway.android.NodeCatalog.Node;
import org.fastway.android.NodeCatalog.Order;
import org.json.JSONArray;
import org.json.JSONObject;

import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

final class NodesPage extends TablePage<Node> {
    private final Button picker = button("策略组", false, v -> pickGroup());
    private final Button sort = button(Order.LATENCY.title, false, v -> pickOrder());
    private final Button automatic = button("恢复自动选择", false, v -> restore(this.group));
    private final TextView route = label("", 15);
    private final TextView progress = title("", 14);
    private final List<String> names = new ArrayList<>();
    private final Map<Long, Double> downloads = new LinkedHashMap<>();
    private String selected = "AUTO";
    private Order order = Order.LATENCY;
    private JSONArray groups;
    private Group group;
    private boolean remembered;
    private boolean live;
    private long session;
    private boolean testable;
    private Job job;
    private boolean polling;

    NodesPage(MainActivity host) {
        super(host, "名称、协议或传输方式", "全组测试");
        automatic.setVisibility(View.GONE);
        add(header, picker, 0);
        add(header, route, 10);
        add(header, automatic, 8);
        add(header, progress, 8);
        pair(header, sort, button("清空搜索", false, v -> search.setText("")), 8);
        add(header, summary, 10);
    }

    @Override void update(JSONObject status) {
        if (live != host.live() || session != host.history.session()) {
            session = host.history.session();
            live = host.live();
            hidden();
            clearGroup();
            groups = null;
            downloads.clear();
            job = null;
        }
        if (!available(status, "节点")) {
            groups = null;
            group = null;
            names.clear();
            return;
        }
        JSONArray next = array(status, "groups");
        if (groups != next) {
            if (next.length() == 0) hidden();
            groups = next;
            names.clear();
            for (int i = 0; i < next.length(); i++) {
                names.add(text(next.optJSONObject(i), "name"));
            }
            if (!names.isEmpty() && !names.contains(selected)) {
                selected = names.contains("AUTO") ? "AUTO" : names.get(0);
            }
            group = null;
            filter();
        }
        boolean saved = contains(array(status, "remembered"), selected);
        if (remembered != saved) {
            remembered = saved;
            if (group != null) refreshRows();
        }
        controls();
        poll();
    }

    @Override void hidden() {
        if (pending) groups = null;
        polling = false;
        super.hidden();
    }

    void focusGroup(String name) {
        if (!names.contains(name)) return;
        selected = name;
        remembered = contains(array(host.status(), "remembered"), selected);
        clearGroup();
        filterChanged();
        controls();
    }

    private void clearGroup() {
        group = null;
        route.setText("");
        automatic.setVisibility(View.GONE);
        showRows(List.of(), "正在读取节点…");
    }

    private void pickGroup() {
        choose("策略组", List.copyOf(names), selected, this::focusGroup);
    }

    private void pickOrder() {
        List<String> options = new ArrayList<>();
        for (Order item : Order.values()) options.add(item.title);
        choose("节点排序", options, order.title, value -> {
            order = Order.values()[options.indexOf(value)];
            sort.setText(order.title);
            filterChanged();
        });
    }

    @Override void filter() {
        int i = names.indexOf(selected);
        if (groups == null || i < 0) {
            showRows(List.of(), "暂无策略组");
            return;
        }
        JSONObject source = groups.optJSONObject(i);
        Group cached = group;
        Order ordering = order;
        String query = term();
        Map<Long, Double> rates = Map.copyOf(downloads);
        compute(() -> (cached == null ? Group.read(source) : cached).find(query, ordering, rates), result -> {
            group = result.group();
            testable = result.testable();
            showRows(result.matches(), result.caption());
            controls();
        });
    }

    private void controls() {
        boolean ready = host.live() && !host.busy();
        display(picker, names.isEmpty() ? "暂无策略组" : "策略组   " + selected + (names.size() > 1 ? "   ▾" : ""));
        picker.setEnabled(names.size() > 1);
        if (group != null || !pending) {
            display(route, group == null ? "" : group.description(live, remembered));
            boolean fixed = live && group != null && !group.fixed().isEmpty();
            automatic.setVisibility(fixed ? View.VISIBLE : View.GONE);
        }
        enable(automatic, ready && group != null);
        progress.setVisibility(job == null ? View.GONE : View.VISIBLE);
        if (job != null) display(progress, job.group + "   ·   已测试 " + job.completed + " / " + job.total);
        display(action, job == null ? "全组测试" : "停止测试");
        enable(action, ready && (job != null || (group != null && testable)));
    }

    private record Job(String group, long id, int completed, int total) {}

    @Override void onAction() {
        if (!host.live() || host.busy()) return;
        if (job != null) {
            Job active = job;
            host.run(request("probeStatus", "id", active.id, "cancel", true), response -> {
                if (job != null && job.id == active.id) progress(active.group, response);
            });
        } else if (group != null) {
            String name = group.name();
            host.run(request("startProbe", "group", name), response -> progress(name, response));
        }
    }

    private void poll() {
        if (job == null || polling || !host.visible(this) || host.busy()) return;
        Job active = job;
        polling = true;
        host.query(request("probeStatus", "id", active.id), response -> {
            polling = false;
            if (job == active && host.visible(this)) progress(active.group, response);
        });
    }

    private void progress(String name, JSONObject result) {
        if (result.has("error") || result.optBoolean("cancelled") || result.optBoolean("done")) {
            job = null;
            if (result.has("error")) host.message(text(result, "error"));
            else host.message(result.optBoolean("cancelled") ? "已停止延迟测试。" : "全组延迟测试完成。");
        } else {
            job = new Job(name, result.optLong("id"), result.optInt("completed"), result.optInt("total"));
        }
        controls();
    }

    @Override void bind(Cell cell, Node node) {
        cell.title().setText(node.name());
        cell.detail().setText(node.details(downloads.get(node.id())));
        cell.note().setText(group == null ? "" : group.usage(node, live, remembered));
        cell.note().setTextColor(host.getColor(node.excluded() ? R.color.fw_status_processing : R.color.fw_accent));
    }

    @Override void tapped(Node node) {
        Group opened = group;
        if (opened == null) return;
        LinearLayout body = column();
        int pad = dp(20);
        body.setPadding(pad, pad, pad, 0);
        add(body, title(node.name(), 20), 0);
        add(body, label(opened.name() + "   " + opened.usage(node, live, remembered), 14), 6);
        add(body, title(node.details(downloads.get(node.id())), 16), 12);
        if (!node.available()) add(body, label("此节点不可用。", 14), 6);
        else if (node.id() != 0) add(body, label(node.udp() ? "支持 UDP" : "未启用 UDP", 14), 6);
        if (live && node.excluded()) add(body, label("近期连接失败，延迟测试成功后可恢复。", 14), 6);
        AlertDialog.Builder builder = new AlertDialog.Builder(host).setView(scroll(body))
                .setNegativeButton("关闭", null)
                .setNeutralButton("复制名称", (d, i) -> copy("节点名称", node.name()));
        AlertDialog details = builder.create();
        if (live && node.available() && !host.busy()) {
            boolean pinned = node.name().equals(opened.fixed());
            if (!pinned) {
                String title = opened.kind().equals("select") ? "使用此节点" : "固定此节点";
                option(details, body, title, true, () -> select(opened, node, false));
            }
            if (node.id() != 0) {
                if (!node.kind().equals("fastway-mtls") && !opened.name().equals("GLOBAL")) {
                    boolean remember = !pinned || !remembered;
                    String title = !remember ? "取消记忆" : pinned ? "重连时记住" : "选择并记住";
                    option(details, body, title, pinned, () -> select(opened, node, remember));
                }
                option(details, body, "测试延迟", false, () -> probe(opened, node));
                if (!node.kind().equals("fastway-mtls")) {
                    option(details, body, "测试下载速度…", false, () -> download(opened, node));
                }
            }
            if (pinned) option(details, body, "恢复自动选择", false, () -> {
                if (current(opened, node)) restore(opened);
            });
        }
        show(details);
    }

    private void option(AlertDialog details, LinearLayout body, String title, boolean primary, Runnable action) {
        add(body, button(title, primary, v -> {
            details.dismiss();
            action.run();
        }), 8);
    }

    private boolean current(Group opened, Node node) {
        if (!host.visible(this) || !host.live() || host.busy() || session != host.history.session()) return false;
        if (group != null && opened.name().equals(group.name()) && group.includes(node)
                && opened.fixed().equals(group.fixed()) && groups == host.status().optJSONArray("groups")) return true;
        host.message("节点已变化，请重新选择。");
        return false;
    }

    private void restore(Group opened) {
        if (!host.live() || host.busy() || group == null || opened == null
                || !opened.name().equals(group.name()) || !opened.fixed().equals(group.fixed())) return;
        host.run(request("select", "group", opened.name()), response -> host.message("已恢复自动选择。"));
    }

    private void select(Group opened, Node node, boolean remember) {
        if (!current(opened, node)) return;
        JSONObject command = request("select", "group", opened.name(), "name", node.name(),
                "nodeId", node.id() == 0 ? JSONObject.NULL : node.id(), "remember", remember);
        host.run(command, response -> host.message(remember ? "已选择，重连时会记住此节点。" : "已为本次连接选择节点。"));
    }

    private void probe(Group opened, Node node) {
        if (!current(opened, node)) return;
        host.run(request("probe", "group", opened.name(), "name", node.name(), "nodeId", node.id()),
                response -> host.message(response.isNull("delay") ? "延迟测试失败，请检查节点或测试地址。"
                        : "延迟 " + response.optLong("delay") + " ms"));
    }

    private void download(Group opened, Node node) {
        host.confirm("测试下载速度", "仅通过「" + node.name() + "」从 speed.cloudflare.com 下载 1 MiB，"
                + "会消耗流量。当前节点和路由保持不变。", "开始测试", () -> {
            if (!current(opened, node)) return;
            host.run(request("download", "group", opened.name(), "name", node.name(), "nodeId", node.id()), result -> {
                double mbps = result.optDouble("mbps");
                if (!Double.isFinite(mbps) || !host.live()) return;
                downloads.put(node.id(), mbps);
                if (downloads.size() > 128) downloads.remove(downloads.keySet().iterator().next());
                host.message(String.format(Locale.ROOT, "下载速度 %.2f Mbps", mbps));
                if (host.visible(this)) filter();
                else groups = null;
            });
        });
    }
}
