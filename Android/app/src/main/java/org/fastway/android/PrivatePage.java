package org.fastway.android;

import android.app.AlertDialog;
import android.view.Gravity;
import android.view.View;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;

import org.fastway.android.PrivateProtocol.Order;
import org.fastway.android.PrivateProtocol.Sample;
import org.json.JSONArray;
import org.json.JSONObject;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.Comparator;
import java.util.List;
import java.util.Locale;
import java.util.function.IntConsumer;

import static org.fastway.android.FastwayVpnService.Route;

final class PrivatePage extends Page {
    static final String LIMITS = "私人网关仅转发公网 IPv4 和 IPv6 的 TCP 80、443。普通 DNS 查询在本机映射，由网关解析域名。"
            + "SOCKS4 仅接受 IPv4 地址。其他端口、应用 UDP 和内网地址均阻止。网关不可用时不会改走直连。";
    private static final String LOCAL_DNS = "仅 SOCKS4 测速会使用本机 DNS 解析该域名。";

    private enum Mode {
        DEFAULT("default", "默认 H2", "优先使用 HTTP/2，与网关协商传输协议。"),
        MANUAL("manual", "手动指定", "仅使用所选协议。"),
        SMART("smart", "智能选择", "综合吞吐量、延迟和稳定性。"),
        FASTEST("fastest", "极速优先", "优先选择实测吞吐量高的协议。"),
        LATENCY("latency", "低延迟优先", "优先选择首字节响应快的协议。"),
        STABLE("stable", "稳定优先", "优先选择成功率高、延迟波动小的协议。");

        final String id, title, hint;

        Mode(String id, String title, String hint) {
            this.id = id;
            this.title = title;
            this.hint = hint;
        }

        String explain(String protocol) {
            if (this == MANUAL && protocol.equals("socks4")) return "SOCKS4 仅支持 IPv4 地址，域名连接会失败。";
            if (this == DEFAULT || this == MANUAL) return hint;
            return hint + "依据 30 分钟内包含 H2 的完整测速结果选择，缺少结果时从 H2 开始。";
        }
    }

    private final View root;
    private final TextView address = title("", 22);
    private final TextView result = label("", 14);
    private final Button pair = button("", false, v -> host.pair());
    private final Button select = button("", true, v -> {
        if (host.privateMode()) host.overview();
        else host.chooseRoute(Route.PRIVATE);
    });
    private final TextView notice = label("", 14);
    private final LinearLayout dashboard = column(), results = column();
    private final TextView selection = label("", 14), protocol = title("", 19);
    private final TextView detail = label("", 14), hint = label("", 14);
    private final Button change = button("切换协议", false, v -> pickMode());
    private final Button compare = button("测速所选", false, v -> pickTargets());
    private final Button all = button("全部测速", true, v -> testAllOrCancel());
    private final Button sort = button(Order.ORIGINAL.title, false, v -> pickOrder());
    private final Button reset = button("清除记录", false, v -> clear());
    private final TextView progress = title("", 14), disclosure = label("", 14);

    private AlertDialog dialog;
    private long session = -1;
    private List<PrivateProtocol> rows = List.of();
    private List<String> targets = List.of();
    private Order order = Order.ORIGINAL;
    private List<Reading> displayed = List.of();

    PrivatePage(MainActivity host) {
        super(host);
        LinearLayout content = column();
        int pad = dp(20);
        content.setPadding(pad, dp(8), pad, pad);
        root = scroll(content);

        LinearLayout endpoint = tile("Fastway  ·  双向 TLS 1.3");
        add(endpoint, address, 8);
        add(endpoint, result, 8);
        add(endpoint, select, 16);
        add(endpoint, pair, 10);
        add(content, endpoint, 6);

        LinearLayout policy = tile(null);
        add(policy, selection, 0);
        protocol.setTextColor(host.getColor(R.color.fw_status_success));
        add(policy, protocol, 6);
        add(policy, detail, 8);
        add(policy, hint, 8);
        add(policy, change, 12);
        add(dashboard, policy, 14);

        LinearLayout tests = tile(null);
        add(tests, title("性能对比", 18), 0);
        add(tests, disclosure, 8);
        progress.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        add(tests, progress, 8);
        buttons(tests, compare, all);
        buttons(tests, sort, reset);
        add(tests, label("点按协议查看实际连接及最近 8 次测速记录。", 14), 12);
        add(tests, results, 4);
        add(dashboard, tests, 14);
        add(content, dashboard, 0);

        LinearLayout device = tile("设备证书");
        add(device, label("通过证书请求配对，私钥留在本机。配置和订阅不能使用此身份。", 14), 6);
        add(content, device, 14);

        LinearLayout network = tile("转发范围");
        add(network, label(LIMITS, 14), 6);
        add(content, network, 14);
        notice.setGravity(Gravity.CENTER);
        add(content, notice, 16);
    }

    private void buttons(LinearLayout parent, Button left, Button right) {
        LinearLayout line = row();
        var first = flexible();
        first.setMarginEnd(dp(8));
        line.addView(left, first);
        line.addView(right, flexible());
        add(parent, line, 10);
    }

    @Override View view() { return root; }

    @Override void hidden() {
        if (dialog != null) dialog.dismiss();
        dialog = null;
    }

    @Override void dispose() { hidden(); }

    @Override void update(JSONObject status) {
        Gateway gateway = host.gateway();
        boolean ready = gateway != null;
        boolean active = ready && host.connected() && host.privateMode();
        display(address, ready ? gateway.endpoints() : "未配对");
        if (active) lastResult(host, result);
        else if (ready) result.setText("已配对  ·  连接后可切换传输协议");
        else result.setText("配对后可在概览中选择私人网关。");
        if (pair.getTag() == null || !pair.getTag().equals(ready)) {
            pair.setTag(ready);
            pair.setText(ready ? "编辑配对" : "配对私人网关");
            style(pair, !ready);
        }
        pair.setVisibility(active ? View.GONE : View.VISIBLE);
        select.setVisibility(ready ? View.VISIBLE : View.GONE);
        display(select, host.privateMode() ? "返回概览" : "使用此网关");
        enable(select, host.privateMode() || host.editable());
        enable(pair, host.editable());
        display(notice, host.editable() ? host.appSummary() : "断开 VPN 后可编辑配对或切换线路。");

        JSONObject snapshot = active ? status.optJSONObject("private") : null;
        if (session != host.history.session() || snapshot == null) {
            hidden();
            session = host.history.session();
            order = Order.ORIGINAL;
            targets = List.of();
            rows = List.of();
            displayed = List.of();
            if (results.getChildCount() != 0) results.removeAllViews();
        }
        if (snapshot != null) rows = PrivateProtocol.read(snapshot);
        dashboard.setVisibility(rows.isEmpty() ? View.GONE : View.VISIBLE);
        if (rows.isEmpty()) {
            if (active) result.setText(snapshot == null ? "正在读取协议…" : "当前网关不支持协议切换。");
            return;
        }
        String id = text(snapshot, "selected");
        PrivateProtocol current = find(id);
        Mode mode = selectedMode(snapshot);
        display(selection, host.getString(R.string.transport_selection, mode == null ? text(snapshot, "mode") : mode.title));
        display(protocol, current == null ? id : current.label());
        PrivateProtocol negotiated = find(text(snapshot, "negotiated"));
        String transport = current == null ? "" : current.description(gateway) + "\n";
        display(detail, host.getString(R.string.transport_negotiated, transport, negotiated == null ? "等待新连接" : negotiated.label()));
        display(hint, host.getString(R.string.transport_effect, mode == null ? "" : mode.explain(id)));
        enable(change, !host.busy());
        boolean running = snapshot.optBoolean("running");
        int total = snapshot.optInt("total"), done = snapshot.optInt("completed");
        progress.setVisibility(total > 0 ? View.VISIBLE : View.GONE);
        String state = running ? "已完成" : done < total ? "已停止" : "测速完成";
        String counts = state + "   " + done + " / " + total;
        display(progress, counts);
        display(disclosure, host.getString(R.string.transport_test, find("socks4") == null ? "" : LOCAL_DNS));
        display(all, running ? "停止测速" : "全部测速");
        compare.setVisibility(running ? View.GONE : View.VISIBLE);
        enable(all, !host.busy());
        enable(compare, !host.busy() && !running);
        enable(reset, !host.busy() && !running && (total > 0
                || rows.stream().anyMatch(row -> row.attempts() > 0 || row.latest() != null)));
        showResults(id);
    }

    private PrivateProtocol find(String id) {
        for (PrivateProtocol row : rows) if (row.id().equals(id)) return row;
        return null;
    }

    private Mode selectedMode(JSONObject snapshot) {
        for (Mode mode : Mode.values()) if (mode.id.equals(text(snapshot, "mode"))) return mode;
        return null;
    }

    private JSONObject live() {
        if (!host.visible(this) || !host.connected() || !host.privateMode()
                || session != host.history.session() || host.busy()) return null;
        return host.status().optJSONObject("private");
    }

    private void show(AlertDialog.Builder builder) {
        hidden();
        dialog = builder.show();
        dialog.setOnDismissListener(closed -> {
            if (closed == dialog) dialog = null;
        });
    }

    private void choose(String title, String[] names, int checked, IntConsumer action) {
        show(new AlertDialog.Builder(host).setTitle(title)
                .setSingleChoiceItems(names, checked, (d, i) -> {
                    if (dialog != d || live() == null) return;
                    d.dismiss();
                    action.accept(i);
                }).setNegativeButton("取消", null));
    }

    private void confirm(String title, String message, String action, JSONObject command) {
        show(new AlertDialog.Builder(host).setTitle(title).setMessage(message)
                .setNegativeButton("取消", null).setPositiveButton(action, (d, i) -> {
                    JSONObject snapshot = live();
                    if (dialog != d || snapshot == null) return;
                    if (snapshot.optBoolean("running") && !"privateSelect".equals(text(command, "op"))) return;
                    host.run(command, result -> {});
                }));
    }

    private void pickMode() {
        JSONObject snapshot = live();
        if (snapshot == null) return;
        Mode current = selectedMode(snapshot);
        String[] modes = Arrays.stream(Mode.values()).map(m -> m.title).toArray(String[]::new);
        choose("协议选择方式", modes, current == null ? -1 : current.ordinal(), i -> {
            Mode mode = Mode.values()[i];
            if (mode == Mode.MANUAL) {
                List<PrivateProtocol> options = rows;
                String[] names = rows.stream().map(PrivateProtocol::label).toArray(String[]::new);
                PrivateProtocol selected = find(text(snapshot, "selected"));
                choose("手动指定协议", names, selected == null ? -1 : options.indexOf(selected),
                        index -> apply(mode, options.get(index)));
            } else if (mode != current) apply(mode, null);
        });
    }

    private void apply(Mode mode, PrivateProtocol row) {
        String id = row == null ? "" : row.id();
        String title = row == null ? mode.title : mode.title + " · " + row.label();
        JSONObject command = row == null ? request("privateSelect", "mode", mode.id)
                : request("privateSelect", "mode", mode.id, "protocol", id);
        confirm(title, mode.explain(id) + "仅对本次会话的新连接生效，已有连接继续使用原协议。"
                + "连接失败时不会切换到其他线路。", "应用设置", command);
    }

    private void pickTargets() {
        JSONObject snapshot = live();
        if (snapshot == null || snapshot.optBoolean("running")) return;
        List<PrivateProtocol> options = rows;
        String[] names = options.stream().map(PrivateProtocol::label).toArray(String[]::new);
        boolean[] checked = new boolean[options.size()];
        List<String> selected = targets.isEmpty() ? List.of(text(snapshot, "selected")) : targets;
        for (int i = 0; i < checked.length; i++) checked[i] = selected.contains(options.get(i).id());
        show(new AlertDialog.Builder(host).setTitle("选择测速协议")
                .setMultiChoiceItems(names, checked, (d, i, value) -> {
                    checked[i] = value;
                    boolean any = false;
                    for (boolean target : checked) any |= target;
                    ((AlertDialog) d).getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(any);
                }).setNegativeButton("取消", null).setPositiveButton("下一步", (d, i) -> {
                    if (dialog != d || live() == null) return;
                    List<String> ids = new ArrayList<>();
                    for (int j = 0; j < checked.length; j++) if (checked[j]) ids.add(options.get(j).id());
                    if (ids.isEmpty()) return;
                    targets = ids;
                    test(ids);
                }));
    }

    private void testAllOrCancel() {
        JSONObject snapshot = live();
        if (snapshot == null) return;
        if (snapshot.optBoolean("running")) {
            host.run(request("privateCancel"), result -> {});
        } else {
            List<String> ids = new ArrayList<>();
            for (PrivateProtocol row : rows) ids.add(row.id());
            test(ids);
        }
    }

    private void test(List<String> ids) {
        String amount = String.format(Locale.ROOT, "%.2f", 1.25 * ids.size());
        String message = host.getString(R.string.transport_test, ids.contains("socks4") ? LOCAL_DNS : "")
                + "\n\n预计共使用约 " + amount + " MiB 流量。自动选择模式可能根据结果更改新连接的协议。";
        confirm("测速 " + ids.size() + " 项协议", message, "开始测速",
                request("privateCompare", "protocols", new JSONArray(ids)));
    }

    private void clear() {
        confirm("清除本次会话的记录？", "将清除测速历史和实际连接统计。自动选择模式会从 H2 重新开始。"
                + "已有连接不受影响。", "清除记录", request("privateReset"));
    }

    private void pickOrder() {
        String[] names = Arrays.stream(Order.values()).map(item -> item.title).toArray(String[]::new);
        choose("协议排序", names, order.ordinal(), i -> {
            order = Order.values()[i];
            showResults(text(live(), "selected"));
        });
    }

    private record Reading(String id, String label, Sample latest, boolean selected) {}

    private void showResults(String selected) {
        display(sort, host.getString(R.string.sort_by, order.title));
        List<PrivateProtocol> sorted = new ArrayList<>(rows);
        if (order != Order.ORIGINAL) sorted.sort(Comparator.comparingDouble(order::score).reversed());
        List<Reading> readings = new ArrayList<>();
        for (PrivateProtocol row : sorted) {
            readings.add(new Reading(row.id(), row.label(), row.latest(), row.id().equals(selected)));
        }
        if (readings.equals(displayed)) return;
        displayed = readings;
        results.removeAllViews();
        for (Reading item : readings) {
            LinearLayout cell = column();
            cell.setBackground(box(item.selected() ? R.color.fw_selection : R.color.fw_stage_tile, 12));
            cell.setForeground(feedback(12));
            cell.setSelected(item.selected());
            cell.setPadding(dp(10), dp(10), dp(10), dp(10));
            cell.setMinimumHeight(dp(48));
            String name = item.label() + (item.selected() ? "   ·   新连接" : "");
            TextView title = title(name, 16);
            if (item.selected()) title.setTextColor(host.getColor(R.color.fw_accent));
            add(cell, title, 0);
            if (item.latest() == null) add(cell, label("未测速", 14), 4);
            else sample(cell, item.latest(), 4);
            cell.setFocusable(true);
            cell.setOnClickListener(v -> history(item.id()));
            add(results, cell, 4);
        }
    }

    private void sample(LinearLayout parent, Sample sample, int top) {
        TextView heading = label(sample.heading(), 14);
        if (!sample.failure().isEmpty()) heading.setTextColor(host.getColor(R.color.fw_status_error));
        add(parent, heading, top);
        add(parent, title(sample.metrics(), 14), 4);
    }

    private void history(String id) {
        JSONObject snapshot = live();
        PrivateProtocol row = find(id);
        if (snapshot == null || row == null) return;
        LinearLayout content = column();
        content.setPadding(dp(22), dp(12), dp(22), dp(12));
        add(content, label(row.description(host.gateway()), 14), 0);
        add(content, title(row.activity(), 15), 6);
        add(content, title(row.history().isEmpty() ? "暂无测速记录" : "测速历史", 17), 18);
        for (Sample sample : row.history()) sample(content, sample, 14);
        AlertDialog.Builder builder = new AlertDialog.Builder(host).setTitle(row.label())
                .setView(scroll(content)).setNegativeButton("关闭", null);
        if (!snapshot.optBoolean("running")) builder.setPositiveButton("仅测此项", (d, i) -> {
            if (dialog == d && live() != null) test(List.of(id));
        });
        show(builder);
    }

    static void lastResult(MainActivity host, TextView view) {
        int last = host.connected() && host.privateMode() ? Native.lastConnect() : 0;
        view.setTextColor(host.getColor(last < 0 ? R.color.fw_status_error : R.color.fw_text_secondary));
        if (host.connected() && host.privateMode()) {
            view.setText(last < 0 ? R.string.last_failed : last > 0 ? R.string.last_success : R.string.awaiting_traffic);
        } else view.setText(R.string.mutual_tls);
    }
}
