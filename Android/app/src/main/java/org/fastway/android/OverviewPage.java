package org.fastway.android;

import android.os.SystemClock;
import android.text.SpannableString;
import android.text.TextUtils;
import android.text.style.ForegroundColorSpan;
import android.text.style.RelativeSizeSpan;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.widget.Button;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.LinearLayout.LayoutParams;
import android.widget.ProgressBar;
import android.widget.ScrollView;
import android.widget.TextView;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.Locale;

import static android.view.View.GONE;
import static android.view.View.VISIBLE;
import static android.view.ViewGroup.LayoutParams.MATCH_PARENT;
import static android.view.ViewGroup.LayoutParams.WRAP_CONTENT;
import static org.fastway.android.FastwayVpnService.Route;
import static org.fastway.android.FastwayVpnService.State;

final class OverviewPage extends Page {
    private enum Mode {
        RULE("规则", "rule"), GLOBAL("全局", "global"), DIRECT("直连", "direct");
        final String label, value;
        Mode(String label, String value) { this.label = label; this.value = value; }
    }

    private final LinearLayout page = column();
    private final ScrollView root = scroll(page);
    private final LinearLayout welcome = column(), dashboard = column(), controls = row();
    private final LinearLayout rail = row(), highlights = column();
    private final Button addSource = button("添加订阅", true, v -> host.addSubscription());
    private final Button chooseFile = button("导入配置", false, v -> host.pickProfile());
    private final Button pair = button("配对私人网关", false, v -> host.pair());
    private final Button connect = button("连接", true, v -> host.toggle());
    private final Button switcher = button("", false, v ->
            host.chooseRoute(host.privateMode() ? Route.PROFILE : Route.PRIVATE));
    private final Button[] modeButtons = new Button[Mode.values().length];
    private final TextView source = title("", 18), status = label("", 13);
    private final TextView domestic = label("国内 IP 和部分微信域名通过本机网络直连", 13);
    private final TextView headline = title("", 54), detail = label("", 14), warning = label("", 14);
    private final SpeedField field = new SpeedField(host);
    private final TextView privateResult = label("", 14);
    private final TextView quality = label("", 14);
    private final LinearLayout privateTile = tile("私人网关");
    private final TextView endpoint = title("", 20);
    private final TextView limits = label(PrivatePage.LIMITS, 13);
    private final TextView coverage = label("", 13);
    private JSONArray groups, providers;
    private State phase;
    private String railNode;
    private boolean direct, privateRoute;
    private final View[] links = new View[3];

    OverviewPage(MainActivity host) {
        super(host);
        int pad = dp(20);
        page.setPadding(pad, dp(4), pad, pad);
        welcome.setGravity(Gravity.CENTER);
        welcome.addView(icon(R.drawable.fastway), dp(124), dp(124));
        add(welcome, title("Fastway", 40), 10, WRAP_CONTENT);
        int width = dp(230);
        add(welcome, addSource, 30, width);
        add(welcome, chooseFile, 10, width);
        pair.setBackground(null);
        pair.setTextColor(host.getColor(R.color.fw_text_secondary));
        pair.setTextSize(14);
        add(welcome, pair, 8, width);
        page.addView(welcome, new LayoutParams(MATCH_PARENT, 0, 1));
        add(page, dashboard, 0);

        LinearLayout top = row(), text = column();
        add(text, source, 0);
        add(text, status, 4);
        top.addView(text, flexible());
        connect.setMinWidth(dp(94));
        top.addView(connect);
        add(dashboard, top, 0);
        controls.setBackground(box(R.color.fw_separator, 14));
        controls.setPadding(dp(3), dp(3), dp(3), dp(3));
        for (Mode mode : Mode.values()) {
            Button item = button(mode.label, false, v -> changeMode(mode));
            item.setTextSize(15);
            modeButtons[mode.ordinal()] = item;
            controls.addView(item, flexible());
        }
        add(dashboard, controls, 16);
        domestic.setGravity(Gravity.CENTER);
        add(dashboard, domestic, 8);
        headline.setMaxLines(1);
        headline.setAutoSizeTextTypeUniformWithConfiguration(20, 56, 2, TypedValue.COMPLEX_UNIT_SP);
        headline.setMinimumHeight(dp(75));
        add(dashboard, headline, 12);
        add(dashboard, detail, 0);
        warning.setTextColor(host.getColor(R.color.fw_status_processing));
        add(dashboard, warning, 6);
        dashboard.addView(field, MATCH_PARENT, dp(155));
        add(dashboard, rail, 14);
        add(dashboard, highlights, 2);
        add(privateTile, endpoint, 6);
        add(privateTile, privateResult, 6);
        add(privateTile, quality, 6);
        privateTile.setOnClickListener(v -> host.show(Navigation.Screen.PRIVATE));
        add(dashboard, privateTile, 16);
        add(dashboard, limits, 12);
        add(dashboard, switcher, 14);
        coverage.setGravity(Gravity.CENTER);
        add(dashboard, coverage, 16);
    }

    @Override View view() { return root; }

    @Override void update(JSONObject snapshot) {
        boolean chosenPrivate = host.privateMode();
        boolean configured = snapshot.optBoolean("configured");
        State state = FastwayVpnService.state();
        boolean showWelcome = !configured && host.gateway() == null && (state == State.IDLE || state == State.FAILED);
        welcome.setVisibility(showWelcome && snapshot.has("configured") ? VISIBLE : GONE);
        dashboard.setVisibility(showWelcome ? GONE : VISIBLE);
        if (showWelcome) {
            for (Button item : new Button[]{addSource, chooseFile, pair}) enable(item, host.editable());
            return;
        }
        boolean online = state == State.ACTIVE;
        boolean routeChanged = privateRoute != chosenPrivate;
        privateRoute = chosenPrivate;
        boolean changed = phase != state;
        phase = state;
        updateConnection(snapshot);
        String mode = text(snapshot, "mode");
        controls.setVisibility(privateRoute ? GONE : VISIBLE);
        JSONObject subscription = array(snapshot, "subscriptions").optJSONObject(0);
        domestic.setVisibility(!privateRoute && mode.equals(Mode.RULE.value) && subscription != null
                && subscription.optBoolean("domesticDirect") ? VISIBLE : GONE);
        for (Mode item : Mode.values()) {
            Button button = modeButtons[item.ordinal()];
            boolean selected = mode.equals(item.value);
            if (button.isSelected() != selected || button.getTag() == null) {
                button.setSelected(selected);
                button.setTag(item);
                button.setBackground(selected ? box(R.color.fw_stage_tile, 11) : null);
                button.setTextColor(host.getColor(selected ? R.color.fw_accent : R.color.fw_text_secondary));
            }
            enable(button, host.live() && !host.busy());
            if (selected) button.setAlpha(1);
        }
        String notice = privateRoute ? "" : text(snapshot, "warning");
        warning.setText(notice);
        warning.setVisibility(notice.isEmpty() ? GONE : VISIBLE);
        field.display(host.history, 60);
        JSONArray currentGroups = snapshot.optJSONArray("groups"), currentProviders = snapshot.optJSONArray("providers");
        boolean nextDirect = !privateRoute && mode.equals("direct");
        if (groups != currentGroups || providers != currentProviders || changed || routeChanged) {
            groups = currentGroups;
            providers = currentProviders;
            populateTiles(snapshot);
        }
        String node = privateRoute ? "网关" : text(NodeCatalog.primaryGroup(groups), "current");
        if (!node.equals(railNode) || direct != nextDirect || routeChanged) {
            direct = nextDirect;
            railNode = node;
            route();
            changed = true;
        }
        if (changed) animateLinks(online);
        privateTile.setVisibility(privateRoute ? VISIBLE : GONE);
        limits.setVisibility(privateRoute ? VISIBLE : GONE);
        highlights.setVisibility(privateRoute ? GONE : VISIBLE);
        if (privateRoute) {
            Gateway gateway = host.gateway();
            endpoint.setText(gateway == null ? "需要重新配对" : gateway.ip + ":" + gateway.port);
            PrivatePage.lastResult(host, privateResult);
            quality(online ? snapshot.optJSONObject("quality") : null);
        }
        switcher.setText(privateRoute ? (configured ? "切换到配置与订阅" : "添加配置与订阅") : "切换到私人网关");
        switcher.setVisibility((privateRoute && !host.editable()) || (!privateRoute && host.gateway() == null) ? GONE : VISIBLE);
        enable(switcher, host.editable());
        coverage.setText(host.getString(R.string.app_coverage, host.appSummary()));
    }

    private void updateConnection(JSONObject snapshot) {
        boolean online = phase == State.ACTIVE;
        boolean stop = online || phase == State.STARTING || phase == State.RECOVERING || phase == State.BLOCKED;
        source.setText(privateRoute ? "私人网关" : array(snapshot, "subscriptions").length() > 0 ? "订阅 VPN" : "本地配置");
        long seconds = Math.max(0, SystemClock.elapsedRealtime() - FastwayVpnService.since()) / 1000;
        status.setText(online ? String.format(Locale.ROOT, "●  已连接  %02d:%02d:%02d",
                seconds / 3600, seconds / 60 % 60, seconds % 60) : "●  系统 VPN");
        status.setTextColor(host.getColor(switch (phase) {
            case ACTIVE -> R.color.fw_status_success;
            case IDLE -> R.color.fw_status_inactive;
            case FAILED, BLOCKED -> R.color.fw_status_error;
            default -> R.color.fw_status_processing;
        }));
        connect.setText(phase == State.STARTING ? "取消" : stop || phase == State.STOPPING ? "断开" : "连接");
        if (connect.getTag() != phase) {
            connect.setTag(phase);
            connect.setBackground(buttonBackground(!stop));
            connect.setTextColor(host.getColor(stop ? R.color.fw_accent : R.color.fw_text_on_accent));
        }
        enable(connect, stop || host.editable());
        if (online) {
            String down = host.history.hasSamples() ? host.history.downloadRate() : "0 KB/s";
            SpannableString value = new SpannableString(down);
            int split = down.indexOf(' ');
            if (split > 0) {
                value.setSpan(new RelativeSizeSpan(.44f), split, down.length(), 0);
                value.setSpan(new ForegroundColorSpan(host.getColor(R.color.fw_text_secondary)), split, down.length(), 0);
            }
            headline.setText(value);
            detail.setText(host.getString(R.string.up_rate, host.history.uploadRate()));
        } else {
            headline.setText(switch (phase) {
                case STARTING -> "正在连接";
                case FAILED -> "连接失败";
                case RECOVERING -> "正在恢复";
                case BLOCKED -> "已阻止流量";
                case STOPPING -> "正在断开";
                default -> "未连接";
            });
            detail.setText(switch (phase) {
                case RECOVERING -> "保留 VPN 接口，等待重新启动转发";
                case BLOCKED -> FastwayVpnService.failure();
                default -> privateRoute ? "全局  ·  双向 TLS 1.3" : "连接后可切换模式并查看实时流量";
            });
        }
    }

    private void changeMode(Mode mode) {
        if (!host.live() || text(host.status(), "mode").equals(mode.value)) return;
        long session = host.history.session();
        Runnable set = () -> {
            if (host.live() && session == host.history.session()) {
                host.run(request("mode", "mode", mode.value), result -> host.message("已切换到" + mode.label + "模式"));
            }
        };
        if (mode == Mode.DIRECT) {
            host.confirm("切换到直连？", "新连接将绕过代理，使用设备当前的网络。", "直连", set);
        } else set.run();
    }

    private void quality(JSONObject stats) {
        int successes = stats == null ? 0 : stats.optInt("successes");
        int attempts = stats == null ? 0 : successes + stats.optInt("failures");
        quality.setVisibility(attempts == 0 ? GONE : VISIBLE);
        if (attempts == 0) return;
        long median = stats.optLong("medianDialMs", -1);
        quality.setText(host.getString(R.string.gateway_quality, successes, attempts,
                median >= 0 ? "  ·  建连中位数 " + median + " ms" : ""));
    }

    private void populateTiles(JSONObject snapshot) {
        highlights.removeAllViews();
        if (privateRoute) return;
        JSONObject first = NodeCatalog.primaryGroup(groups), other = null;
        if (first != null) {
            groupCard(first);
            for (int i = 0; i < groups.length(); i++) {
                JSONObject item = groups.optJSONObject(i);
                if (item == null || item == first) continue;
                if (other == null) other = item;
                if (text(item, "name").toLowerCase(Locale.ROOT).contains("openai")) {
                    other = item;
                    break;
                }
            }
            if (other != null) groupCard(other);
        }
        JSONArray sources = array(snapshot, "subscriptions");
        for (int i = 0; i < Math.min(sources.length(), 3); i++) {
            JSONObject entry = sources.optJSONObject(i);
            if (entry != null) subscriptionCard(entry);
        }
        if (sources.length() > 3) {
            add(highlights, button("查看全部订阅", false, v -> host.settings()), 14);
        } else if (sources.length() == 0) {
            LinearLayout card = tile("本地配置");
            add(card, title(array(snapshot, "rules").length() + " 条规则", 19), 5);
            card.setOnClickListener(v -> host.show(Navigation.Screen.RULES));
            add(highlights, card, 14);
        }
    }

    private void groupCard(JSONObject group) {
        String name = text(group, "name"), current = text(group, "current");
        LinearLayout card = tile(null), header = row(), info = row();
        header.addView(label(name, 14), flexible());
        String selection = !text(group, "fixed").isEmpty() ? "已固定" : switch (text(group, "kind")) {
            case "adaptive" -> "自适应";
            case "url-test" -> "测速优选";
            case "select" -> "手动选择";
            case "fallback" -> "故障转移";
            default -> "自动";
        };
        header.addView(label(selection, 14));
        add(card, header, 0);
        TextView node = title(current.isEmpty() ? "尚未选择" : current, 21);
        node.setMaxLines(2);
        node.setEllipsize(TextUtils.TruncateAt.END);
        add(card, node, 5);
        JSONArray nodes = array(group, "nodes");
        NodeCatalog.Node member = NodeCatalog.currentNode(group);
        String delay = member == null ? "未测试" : member.latency();
        info.addView(label(nodes.length() + " 个节点" + (delay.isEmpty() ? "" : "   ·   " + delay), 14), flexible());
        TextView choose = title(host.live() ? "选择节点  ›" : "查看节点  ›", 15);
        choose.setTextColor(host.getColor(R.color.fw_accent));
        info.addView(choose);
        add(card, info, 9);
        card.setOnClickListener(v -> host.showNodes(name));
        add(highlights, card, 14);
    }

    private void subscriptionCard(JSONObject entry) {
        String name = text(entry, "name");
        JSONObject data = null;
        for (int i = 0; providers != null && i < providers.length(); i++) {
            JSONObject provider = providers.optJSONObject(i);
            if (name.equals(text(provider, "name"))) { data = provider; break; }
        }
        LinearLayout card = tile(null), header = row(), summary = column();
        add(summary, label(name, 14), 0);
        add(summary, title(text(entry, "host"), 18), 5);
        header.addView(summary, flexible());
        Button refresh = button("刷新", false, v -> host.run(request("refresh", "provider", name),
                result -> host.message(name + " 已刷新")));
        enable(refresh, host.editable() || host.live());
        header.addView(refresh);
        add(card, header, 0);
        SubscriptionUsage usage = SubscriptionUsage.read(data == null ? null : data.optJSONObject("usage"));
        if (usage != null) {
            if (usage.total() > 0) {
                add(card, title(usage.balance(), 22), 9);
                ProgressBar meter = new ProgressBar(host, null, android.R.attr.progressBarStyleHorizontal);
                usage.fill(meter);
                add(card, meter, 6);
            }
            add(card, label(usage.detail(), 14), 5);
        } else {
            add(card, label(data == null ? "暂无缓存" : data.optInt("nodes") + " 个节点", 14), 6);
        }
        card.setOnClickListener(v -> host.showSubscription(name));
        add(highlights, card, 14);
    }

    private void route() {
        rail.removeAllViews();
        int[] icons = {R.drawable.device, R.drawable.fastway, R.drawable.server, R.drawable.globe};
        String[] names = {"本机", "Fastway", railNode.isEmpty() ? "默认节点" : railNode, "互联网"};
        for (int i = 0; i < icons.length; i++) {
            if (direct && i == 2) continue;
            LinearLayout stop = column();
            stop.setGravity(Gravity.CENTER);
            ImageView image = icon(icons[i]);
            if (i != 1) {
                image.setBackground(box(R.color.fw_separator, 10));
                int inset = dp(8);
                image.setPadding(inset, inset, inset, inset);
            }
            stop.addView(image, dp(38), dp(38));
            TextView name = label(names[i], 12);
            name.setSingleLine();
            name.setEllipsize(TextUtils.TruncateAt.END);
            name.setGravity(Gravity.CENTER);
            add(stop, name, 5);
            rail.addView(stop, new LayoutParams(0, WRAP_CONTENT, i == 2 ? 3 : 2));
            if (i < links.length) {
                View link = links[i] = new View(host);
                link.setPivotX(0);
                LayoutParams line = new LayoutParams(0, dp(3), 1);
                line.bottomMargin = dp(22);
                rail.addView(link, line);
            }
        }
        rail.setContentDescription(direct ? "直连互联网" : "默认线路 · " + names[2]);
    }

    private void animateLinks(boolean active) {
        for (int i = 0; i < links.length; i++) {
            View link = links[i];
            if (link == null || link.getParent() == null) continue;
            link.animate().cancel();
            link.setBackgroundColor(host.getColor(active ? R.color.fw_data_series : R.color.fw_control));
            link.setScaleX(active ? 0f : 1f);
            if (active) link.animate().scaleX(1).setStartDelay(140L * i).setDuration(140).start();
        }
    }
}
