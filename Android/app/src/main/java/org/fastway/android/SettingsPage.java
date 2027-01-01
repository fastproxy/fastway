package org.fastway.android;

import android.app.AlertDialog;
import android.app.NotificationManager;
import android.app.UiModeManager;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.provider.Settings;
import android.text.InputType;
import android.view.View;
import android.view.WindowManager;
import android.view.inputmethod.EditorInfo;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.ScrollView;
import android.widget.Switch;
import android.widget.TextView;

import org.json.JSONArray;
import org.json.JSONObject;

import java.nio.charset.StandardCharsets;

final class SettingsPage extends Page {
    private record Source(String name, String domain, int minutes, boolean removable,
                          String addGroup, String policy) {
        static Source read(JSONObject item) {
            return new Source(text(item, "name"), text(item, "host"), item.optInt("refreshMinutes"),
                    item.optBoolean("canRemove"), text(item, "addGroup"), text(item, "autoPolicy"));
        }
    }

    private int index;
    private String sourceName;
    private Source selected;
    private final SubscriptionAddress addressDisplay = new SubscriptionAddress(host);
    private final Button reveal = button("查看地址", false, v -> reveal());
    private AlertDialog dialog;
    private final View root;
    private final LinearLayout profile = tile("配置");
    private final LinearLayout subscription = tile("订阅管理");
    private final LinearLayout data = tile("本机数据");
    private final TextView summary = label("", 14);
    private final TextView name = title("", 20);
    private final TextView domain = label("", 14);
    private final TextView detail = label("", 14);
    private final TextView balance = title("", 24);
    private final ProgressBar meter = new ProgressBar(host, null, android.R.attr.progressBarStyleHorizontal);
    private final TextView usage = label("", 14);
    private final TextView apps = label("", 14);
    private final Button create = button("添加订阅", true, v -> addSubscription());
    private final Button chooseFile = button("导入配置", false, v -> host.pickProfile());
    private final Button switchSource = button("切换", false, v -> chooseSource());
    private final Button refresh = button("立即刷新", false, v -> refresh());
    private final Button edit = button("编辑", false, v -> editor(selected));
    private final Button remove = button("移除", false, v -> remove());
    private final Button policy = button("", false, v -> changePolicy());
    private final Button chooseApps = button("选择应用", false, v -> host.chooseApps());
    private final Button notificationSettings = button("", false, v -> openNotificationSettings());
    private final Button clearPins = button("", false, v -> clearPins());
    private final Button delete = button("删除配置", false, v -> delete());

    SettingsPage(MainActivity host) {
        super(host);
        LinearLayout content = column();
        int pad = dp(20);
        content.setPadding(pad, pad, pad, pad);
        root = scroll(content);
        root.setId(android.R.id.list);

        add(profile, summary, 6);
        add(profile, actions(create, chooseFile), 12);
        add(content, profile, 0);

        LinearLayout heading = row();
        heading.addView(name, flexible());
        heading.addView(switchSource);
        add(subscription, heading, 4);
        LinearLayout masked = row();
        masked.addView(domain, flexible());
        masked.addView(reveal);
        add(subscription, masked, 4);
        add(subscription, balance, 14);
        add(subscription, meter, 4);
        add(subscription, usage, 4);
        add(subscription, detail, 10);
        add(subscription, actions(refresh, edit, remove), 8);
        add(subscription, policy, 8);
        add(content, subscription, 14);

        LinearLayout routing = tile("应用分流");
        add(routing, apps, 6);
        add(routing, chooseApps, 8);
        add(content, routing, 14);

        add(content, appearance(), 14);
        add(content, tunnelSettings(), 14);

        add(data, clearPins, 8);
        add(data, delete, 8);
        delete.setTextColor(host.getColor(R.color.fw_status_error));
        add(content, data, 14);
        LinearLayout about = tile(version());
        add(about, button("许可与第三方声明", false, v -> host.openNotices()), 8);
        add(content, about, 14);
    }

    private String version() {
        try {
            var info = host.getPackageManager().getPackageInfo(host.getPackageName(),
                    PackageManager.PackageInfoFlags.of(0));
            return "Fastway  " + info.versionName + "  (" + info.getLongVersionCode() + ")";
        } catch (PackageManager.NameNotFoundException ignored) {
            return "Fastway";
        }
    }

    private LinearLayout appearance() {
        LinearLayout panel = tile("界面外观");
        int[] modes = {UiModeManager.MODE_NIGHT_AUTO, UiModeManager.MODE_NIGHT_NO, UiModeManager.MODE_NIGHT_YES};
        String[] labels = {"跟随系统", "浅色", "深色"};
        Button[] buttons = new Button[modes.length];
        int current = GeneralSettings.nightMode(host);
        for (int i = 0; i < modes.length; i++) {
            int mode = modes[i];
            buttons[i] = button(labels[i], current == mode, v -> {
                if (v.isSelected()) return;
                for (Button button : buttons) {
                    boolean chosen = button == v;
                    button.setSelected(chosen);
                    button.setBackground(buttonBackground(chosen));
                    button.setTextColor(host.getColor(chosen ? R.color.fw_text_on_accent : R.color.fw_accent));
                }
                GeneralSettings.setNightMode(host, mode);
            });
            buttons[i].setSelected(current == mode);
        }
        LinearLayout choices = actions(buttons);
        ((LinearLayout.LayoutParams) buttons[0].getLayoutParams()).weight = 1.5f;
        add(panel, choices, 8);
        return panel;
    }

    private Switch toggle(String name, boolean enabled) {
        Switch control = new Switch(host);
        control.setText(name);
        control.setTextSize(16);
        control.setTextColor(host.getColor(R.color.fw_text_primary));
        control.setMinHeight(dp(48));
        control.setSwitchPadding(dp(12));
        control.setChecked(enabled);
        return control;
    }

    private LinearLayout tunnelSettings() {
        LinearLayout panel = tile("VPN 隧道");
        Switch recovery = toggle("自动恢复", GeneralSettings.recovery(host));
        recovery.setOnCheckedChangeListener((v, checked) -> GeneralSettings.setRecovery(host, checked));
        add(panel, recovery, 4);
        add(panel, label("仅在转发意外停止且系统仍保留 VPN 接口时，依次等待 5、10、20 秒重试。手动断开后不重试。", 14), 0);

        Switch speed = toggle("在 VPN 通知中显示实时速率", GeneralSettings.speed(host));
        speed.setOnCheckedChangeListener((v, checked) -> {
            GeneralSettings.setSpeed(host, checked);
            updateNotificationSettings();
        });
        add(panel, speed, 8);

        Switch alerts = toggle("意外断开通知", GeneralSettings.notifications(host));
        alerts.setOnCheckedChangeListener((v, checked) -> {
            GeneralSettings.setNotifications(host, checked);
            updateNotificationSettings();
        });
        add(panel, alerts, 8);
        add(panel, notificationSettings, 0);
        add(panel, button("添加 VPN 快捷开关", false, v -> VpnTileService.requestAdd(host)), 12);
        add(panel, button("查看隧道记录", false, v -> showHistory()), 12);
        add(panel, label("仅在本机保留最近 " + TunnelHistory.LIMIT + " 条事件，不记录访问地址。", 13), 8);
        return panel;
    }

    private void updateNotificationSettings() {
        boolean enabled = GeneralSettings.notifications(host) || GeneralSettings.speed(host);
        notificationSettings.setVisibility(enabled ? View.VISIBLE : View.GONE);
        if (enabled) {
            boolean allowed = host.getSystemService(NotificationManager.class).areNotificationsEnabled();
            display(notificationSettings, allowed ? "系统通知设置" : "通知未获允许，前往系统设置");
        }
    }

    private void openNotificationSettings() {
        try {
            host.startActivity(new Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
                    .putExtra(Settings.EXTRA_APP_PACKAGE, host.getPackageName()));
        } catch (ActivityNotFoundException ignored) {
            host.message("请在系统设置中允许 Fastway 发送通知。");
        }
    }

    private void showHistory() {
        if (dialog != null) return;
        String events = TunnelHistory.display(host);
        var builder = new AlertDialog.Builder(host).setTitle("隧道记录")
                .setMessage(events.isEmpty() ? "暂无记录" : events).setPositiveButton("关闭", null);
        if (!events.isEmpty()) {
            builder.setNeutralButton("清除记录", (d, i) ->
                    host.confirm("清除隧道记录？", "将删除本机的全部隧道记录。此操作无法撤销。", "清除", () -> {
                        TunnelHistory.clear(host);
                        host.message("隧道记录已清除");
                    }));
        }
        dialog = builder.show();
        dialog.setOnDismissListener(d -> { if (dialog == d) dialog = null; });
    }

    private LinearLayout actions(Button... buttons) {
        LinearLayout line = row();
        for (Button action : buttons) {
            action.setPadding(dp(4), dp(8), dp(4), dp(8));
            LinearLayout.LayoutParams params = flexible();
            if (action != buttons[0]) params.setMarginStart(dp(8));
            line.addView(action, params);
        }
        return line;
    }

    @Override View view() { return root; }

    private static void display(TextView view, String value) {
        if (!value.contentEquals(view.getText())) view.setText(value);
    }

    @Override void update(JSONObject status) {
        updateNotificationSettings();
        boolean editable = host.editable();
        boolean available = editable || (host.live() && !host.busy());
        boolean unreadable = status.optBoolean("unreadable");
        boolean configured = status.optBoolean("configured") || unreadable;
        boolean privateSession = host.privateMode() && !editable && !host.busy();
        if (editable || apps.length() == 0) apps.setText(host.appSummary());
        enable(chooseApps, editable);
        profile.setVisibility(privateSession ? View.GONE : View.VISIBLE);
        data.setVisibility(configured && !privateSession ? View.VISIBLE : View.GONE);

        int remembered = array(status, "remembered").length();
        display(clearPins, "清除固定记录（" + remembered + "）");
        enable(clearPins, available && remembered > 0);
        enable(delete, editable);

        JSONArray sources = array(status, "subscriptions");
        index = sourceIndex(sources);
        JSONObject item = sources.optJSONObject(index);
        selected = item == null ? null : Source.read(item);
        if (selected != null) sourceName = selected.name;
        boolean canAdd = !unreadable && (!configured || (selected != null && !selected.addGroup.isEmpty()));
        create.setVisibility(canAdd ? View.VISIBLE : View.GONE);
        enable(create, editable);
        enable(chooseFile, editable);
        display(summary, !editable && !host.busy() ? "断开 VPN 后可修改配置。"
                : unreadable ? "无法读取本机配置。请导入文件替换配置，或删除配置后重新添加订阅。"
                : !configured ? "添加订阅，或导入 YAML、JSON 文件。"
                : sources.length() + " 个订阅  ·  " + array(status, "groups").length() + " 个策略组  ·  "
                        + array(status, "rules").length() + " 条规则");

        subscription.setVisibility(selected == null || privateSession ? View.GONE : View.VISIBLE);
        if (selected == null || privateSession) return;
        enable(switchSource, !host.busy());
        switchSource.setVisibility(sources.length() > 1 ? View.VISIBLE : View.GONE);
        display(name, selected.name);
        display(domain, selected.domain + " / ••••••••");
        enable(reveal, available);
        enable(refresh, available);
        enable(edit, editable);
        enable(remove, editable);
        remove.setVisibility(selected.removable ? View.VISIBLE : View.GONE);
        policy.setVisibility(selected.policy.isEmpty() ? View.GONE : View.VISIBLE);
        display(policy, "选路策略  ·  " + (selected.policy.equals("adaptive") ? "自适应" : "测速优选"));
        enable(policy, editable);

        JSONObject provider = provider(array(status, "providers"), selected.name);
        int nodes = provider == null ? 0 : provider.optInt("nodes");
        int skipped = provider == null ? 0 : provider.optInt("skipped");
        int seconds = provider == null ? 0 : provider.optInt("refreshSeconds");
        String interval = seconds % 60 == 0 ? selected.minutes + " 分钟" : seconds + " 秒";
        display(detail, "每 " + interval + "刷新  ·  " + (nodes == 0 ? "未载入节点" : nodes + " 个节点")
                + (skipped > 0 ? "  ·  跳过 " + skipped + " 个" : ""));
        displayUsage(provider == null ? null : provider.optJSONObject("usage"));
    }

    private JSONObject provider(JSONArray providers, String name) {
        JSONObject item = providers.optJSONObject(index);
        if (name.equals(text(item, "name"))) return item;
        for (int i = 0; i < providers.length(); i++) {
            item = providers.optJSONObject(i);
            if (name.equals(text(item, "name"))) return item;
        }
        return null;
    }

    private void displayUsage(JSONObject info) {
        SubscriptionUsage quota = SubscriptionUsage.read(info);
        balance.setVisibility(quota != null && quota.total() > 0 ? View.VISIBLE : View.GONE);
        meter.setVisibility(balance.getVisibility());
        usage.setVisibility(quota == null ? View.GONE : View.VISIBLE);
        if (quota == null) return;
        if (quota.total() > 0) {
            display(balance, quota.balance());
            quota.fill(meter);
        }
        display(usage, quota.detail());
    }

    void focusSource(String name) {
        sourceName = name;
        root.post(() -> root.scrollTo(0, subscription.getTop()));
    }

    private int sourceIndex(JSONArray sources) {
        for (int i = 0; sourceName != null && i < sources.length(); i++) {
            if (sourceName.equals(text(sources.optJSONObject(i), "name"))) return i;
        }
        return 0;
    }

    private Source currentSource() {
        JSONArray sources = array(host.status(), "subscriptions");
        JSONObject item = sources.optJSONObject(sourceIndex(sources));
        return item == null ? null : Source.read(item);
    }

    private void chooseSource() {
        if (dialog != null) return;
        JSONArray sources = array(host.status(), "subscriptions");
        String[] choices = new String[sources.length()];
        for (int i = 0; i < sources.length(); i++) {
            Source entry = Source.read(sources.optJSONObject(i));
            choices[i] = entry.name + "  ·  " + entry.domain;
        }
        dialog = new AlertDialog.Builder(host).setTitle("选择订阅")
                .setSingleChoiceItems(choices, index, (picker, which) -> {
                    picker.dismiss();
                    sourceName = text(sources.optJSONObject(which), "name");
                    update(host.status());
                }).setNegativeButton("取消", null).show();
        dialog.setOnDismissListener(d -> { if (dialog == d) dialog = null; });
    }

    private void reveal() {
        Source entry = selected;
        if (entry == null || host.busy()) return;
        addressDisplay.show(entry.name, () -> host.visible(this) && !host.busy() && entry.equals(currentSource()));
    }

    @Override void hidden() {
        addressDisplay.hide();
    }

    @Override void dispose() {
        hidden();
        if (dialog != null) dialog.dismiss();
        dialog = null;
    }

    void addSubscription() { editor(null); }

    private void editor(Source existing) {
        if (dialog != null) return;
        if (!host.editable() || (existing != null && !existing.equals(currentSource()))) return;
        if (host.status().optBoolean("unreadable")) {
            host.settings();
            host.message("请先替换或删除无法读取的配置。");
            return;
        }
        LinearLayout form = column();
        form.setPadding(dp(24), dp(12), dp(24), dp(8));
        ScrollView body = new ScrollView(host);
        body.addView(form);
        TextView error = label("", 14);
        error.setTextColor(host.getColor(R.color.fw_status_error));
        error.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        error.setVisibility(View.GONE);
        add(form, error, 0);
        add(form, label("订阅地址", 14), 4);
        EditText address = input("", existing == null ? "https://" : "留空保留原地址", 8193);
        address.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD
                | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        address.setImeOptions(EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING | EditorInfo.IME_ACTION_NEXT);
        address.setSaveEnabled(false);
        address.setSaveFromParentEnabled(false);
        address.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS);
        address.setImportantForContentCapture(View.IMPORTANT_FOR_CONTENT_CAPTURE_NO_EXCLUDE_DESCENDANTS);
        add(form, address, 0);
        add(form, label("自动刷新间隔（分钟）", 14), 12);
        EditText minutes = input(existing == null ? "60" : Integer.toString(existing.minutes), "1–1440", 5);
        minutes.setInputType(InputType.TYPE_CLASS_NUMBER);
        add(form, minutes, 0);
        add(form, label("使用 HTTPS 地址。添加或更换地址时会立即下载节点。", 13), 8);
        if (existing != null && array(host.status(), "remembered").length() > 0) {
            add(form, label("更换地址成功后，会清除所有策略组的固定记录。", 13), 6);
        }
        if (existing == null && !host.status().optBoolean("configured")) {
            add(form, label("规则模式会直连国内 IP、.cn 域名、部分微信域名和其他常用域名。测速优选最多向三个节点发送目标地址，可改为自适应。定时检测会访问 cp.cloudflare.com、chatgpt.com 和 openai.com。要关闭检测，请导入仅含手动 select 组的配置。", 13), 8);
        }

        SubscriptionForm fields = new SubscriptionForm(existing, address, minutes);
        AlertDialog editor = new AlertDialog.Builder(host)
                .setTitle(existing == null ? "添加订阅" : "编辑 " + existing.name)
                .setView(body).setNegativeButton("取消", null).setPositiveButton("保存", null).create();
        editor.setCanceledOnTouchOutside(false);
        editor.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        editor.setOnDismissListener(d -> {
            address.getText().clear();
            if (dialog == editor) dialog = null;
        });
        dialog = editor;
        editor.show();
        Button save = editor.getButton(AlertDialog.BUTTON_POSITIVE);
        save.setOnClickListener(v -> {
            if (!save.isEnabled() || !editor.isShowing()) return;
            error.setVisibility(View.GONE);
            JSONObject mutation = fields.command();
            if (mutation == null) return;
            if (!host.editable() || host.status().optBoolean("unreadable")
                    || (existing != null && !existing.equals(currentSource()))) {
                error.setText(R.string.state_changed);
                error.setVisibility(View.VISIBLE);
                body.scrollTo(0, 0);
                return;
            }
            fields.saving(editor, true);
            host.run(mutation, result -> {
                if (host.isDestroyed() || host.isFinishing() || !editor.isShowing()) return;
                editor.dismiss();
                if (existing == null) host.useProfile();
                host.message("订阅已保存");
            }, message -> {
                if (host.isDestroyed() || host.isFinishing() || !editor.isShowing()) return;
                fields.saving(editor, false);
                error.setText(message.isBlank() ? "保存失败，请重试。" : message);
                error.setVisibility(View.VISIBLE);
                body.scrollTo(0, 0);
            });
        });
    }

    private record SubscriptionForm(Source existing, EditText address, EditText minutes) {
        void saving(AlertDialog editor, boolean saving) {
            editor.setCancelable(!saving);
            address.setEnabled(!saving);
            minutes.setEnabled(!saving);
            Button save = editor.getButton(AlertDialog.BUTTON_POSITIVE);
            save.setText(saving ? "保存中…" : "保存");
            save.setEnabled(!saving);
            editor.getButton(AlertDialog.BUTTON_NEGATIVE).setEnabled(!saving);
        }

        JSONObject command() {
            String value = address.getText().toString();
            if (value.getBytes(StandardCharsets.UTF_8).length > 8192) {
                address.requestFocus();
                address.setError("订阅地址过长");
                return null;
            }
            String url = value.trim();
            if (!url.isEmpty() || existing == null) {
                Uri uri = Uri.parse(url);
                if (uri.getHost() == null || uri.getHost().isEmpty()
                        || !("https".equalsIgnoreCase(uri.getScheme()) || "http".equalsIgnoreCase(uri.getScheme()))) {
                    address.requestFocus();
                    address.setError("请输入有效的 HTTPS 订阅地址");
                    return null;
                }
            }
            int interval;
            try {
                interval = Integer.parseInt(minutes.getText().toString());
            } catch (NumberFormatException e) {
                interval = 0;
            }
            if (interval < 1 || interval > 1440) {
                minutes.requestFocus();
                minutes.setError("请输入 1 至 1440 之间的整数");
                return null;
            }
            return existing == null ? request("add", "address", url, "minutes", interval)
                    : request("edit", "provider", existing.name, "address", url, "minutes", interval);
        }
    }

    private boolean hasProfile() {
        JSONObject status = host.status();
        return status.optBoolean("configured", true) || status.optBoolean("unreadable");
    }

    void preview(byte[] data) {
        if (!host.editable()) return;
        host.run(request("preview"), data, report -> {
            boolean replacing = hasProfile();
            StringBuilder body = new StringBuilder()
                    .append("本地节点 ").append(report.optInt("proxies"))
                    .append("  ·  订阅 ").append(report.optInt("providers"))
                    .append("\n策略组 ").append(report.optInt("groups"))
                    .append("  ·  规则 ").append(report.optInt("rules"));
            if (replacing) body.append("\n\n将替换当前配置、全部订阅和固定记录。此操作无法撤销。");
            JSONArray warnings = array(report, "warnings");
            for (int i = 0; i < warnings.length(); i++) body.append("\n\n").append(warnings.optString(i));
            host.confirm(replacing ? "替换当前配置？" : "导入配置？", body.toString(), replacing ? "替换" : "导入", () -> {
                if (!host.editable() || (!replacing && hasProfile())) return;
                host.run(request("import"), data, saved -> {
                    sourceName = null;
                    host.useProfile();
                    host.message("配置已导入");
                });
            });
        });
    }

    private void refresh() {
        Source entry = selected;
        if (entry == null || !entry.equals(currentSource()) || host.busy() || (!host.live() && !host.editable())) return;
        host.run(request("refresh", "provider", entry.name), result -> host.message(entry.name + " 已刷新"));
    }

    private void changePolicy() {
        Source entry = selected;
        if (entry == null || entry.policy.isEmpty()) return;
        boolean toAdaptive = entry.policy.equals("url-test");
        host.confirm(toAdaptive ? "切换到自适应？" : "切换到测速优选？",
                "对全部订阅生效。建立 TCP 连接时，自适应只尝试一个节点，自动跳过故障节点。测速优选最多会将目标地址发给三个候选节点。",
                "切换", () -> {
                    if (!host.editable() || !entry.equals(currentSource())) return;
                    host.run(request("policy", "policy", toAdaptive ? "adaptive" : "url-test"),
                            result -> host.message("选路策略已更新"));
                });
    }

    private void remove() {
        Source entry = selected;
        if (entry == null || !entry.removable) return;
        if (array(host.status(), "remembered").length() > 0) {
            host.message("请先清除固定记录，再移除订阅。");
            return;
        }
        boolean last = array(host.status(), "subscriptions").length() == 1;
        host.confirm("移除“" + entry.name + "”？",
                last ? "这是最后一个订阅。移除后会删除配置、固定记录和缓存，无法撤销。"
                        : "此订阅的节点将从策略组中移除。", "移除", () -> {
                    if (!host.editable() || !entry.equals(currentSource())
                            || last != (array(host.status(), "subscriptions").length() == 1)) return;
                    host.run(request("remove", "provider", entry.name), result -> host.message("订阅已移除"));
                });
    }

    private void clearPins() {
        host.confirm("清除固定记录？", "下次连接时不再恢复已记住的节点。订阅和配置将保留。", "清除", () -> {
            if (!host.busy() && (host.live() || host.editable())) {
                host.run(request("clearPins"), result -> host.message("固定记录已清除"));
            }
        });
    }

    private void delete() {
        host.confirm("删除配置？", "将删除本机配置、全部订阅、固定记录和缓存。私人网关配对会保留。此操作无法撤销。",
                "删除", () -> {
                    if (host.editable()) host.run(request("delete"), result -> host.message("配置已删除"));
                });
    }
}
