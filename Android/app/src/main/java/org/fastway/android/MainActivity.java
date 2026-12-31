package org.fastway.android;

import android.Manifest;
import android.app.Activity;
import android.app.AlertDialog;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.net.VpnService;
import android.os.Bundle;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;

import org.json.JSONObject;

import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.util.EnumMap;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CompletionException;
import java.util.function.Consumer;

import static org.fastway.android.FastwayVpnService.Route;
import static org.fastway.android.FastwayVpnService.State;
import static org.fastway.android.Navigation.Screen;

public final class MainActivity extends Activity {
    private static final int VPN = 1, IMPORT = 2, PAIR = 3;
    private static final int MAX_PROFILE = 8 << 20;
    private static final String SOURCE = "route";
    private record Approval(Route route, AppRouting apps, long generation, long revision) {}

    final TrafficHistory history = FastwayVpnService.HISTORY;
    private final EnumMap<Screen, Page> pages = new EnumMap<>(Screen.class);
    private final SessionController session = new SessionController(this);
    private final BroadcastReceiver changes = new BroadcastReceiver() {
        @Override public void onReceive(Context context, Intent intent) { session.changed(); }
    };
    private final OnBackInvokedCallback back = this::overview;
    private Navigation navigation;
    private Screen screen;
    private Route selected;
    private Gateway gateway;
    private AlertDialog dialog;
    private Approval approval;
    private byte[] preview;
    private boolean foreground, starting, picking;

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        if (android.os.Build.VERSION.SDK_INT < 35) getWindow().setDecorFitsSystemWindows(false);
        gateway = Gateway.load(this);
        selected = preferredRoute(this);
        approval = (Approval) getLastNonConfigurationInstance();
        navigation = new Navigation(this);
        show(saved == null ? Screen.OVERVIEW : Screen.valueOf(saved.getString("screen", "OVERVIEW")));
    }

    @Override public Object onRetainNonConfigurationInstance() { return approval; }

    @Override protected void onSaveInstanceState(Bundle state) {
        super.onSaveInstanceState(state);
        state.putString("screen", screen.name());
    }

    @Override protected void onStart() {
        super.onStart();
        foreground = true;
        registerReceiver(changes, new IntentFilter(FastwayVpnService.CHANGED), RECEIVER_NOT_EXPORTED);
        session.start();
        render();
        statusReady();
    }

    @Override protected void onStop() {
        foreground = false;
        unregisterReceiver(changes);
        session.stop();
        pages.get(screen).hidden();
        super.onStop();
    }

    @Override protected void onDestroy() {
        if (dialog != null) dialog.dismiss();
        for (Page page : pages.values()) page.dispose();
        super.onDestroy();
    }

    private Page page(Screen key) {
        return pages.computeIfAbsent(key, tab -> switch (tab) {
            case OVERVIEW -> new OverviewPage(this);
            case TRAFFIC -> new TrafficPage(this);
            case NODES -> new NodesPage(this);
            case RULES -> new RulesPage(this);
            case PRIVATE -> new PrivatePage(this);
            case SETTINGS -> new SettingsPage(this);
        });
    }

    void show(Screen next) {
        if (screen == next) return;
        if (screen != null) pages.get(screen).hidden();
        if ((screen == Screen.OVERVIEW || screen == null) && next != Screen.OVERVIEW) {
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT, back);
        } else if (screen != null && next == Screen.OVERVIEW) {
            getOnBackInvokedDispatcher().unregisterOnBackInvokedCallback(back);
        }
        screen = next;
        navigation.message("");
        navigation.show(next, page(next).view());
        render();
        if (showingTraffic() && connected()) session.poll();
    }

    void overview() { show(Screen.OVERVIEW); }
    void settings() { show(Screen.SETTINGS); }
    void showSubscription(String name) {
        SettingsPage settings = (SettingsPage) page(Screen.SETTINGS);
        settings.focusSource(name);
        show(Screen.SETTINGS);
    }
    void addSubscription() { ((SettingsPage) page(Screen.SETTINGS)).addSubscription(); }
    void showNodes(String group) {
        show(Screen.NODES);
        ((NodesPage) page(Screen.NODES)).focusGroup(group);
    }

    boolean visible(Page page) { return foreground && pages.get(screen) == page; }
    boolean showingTraffic() { return foreground && screen == Screen.TRAFFIC; }
    void connections(JSONObject result) { ((TrafficPage) page(Screen.TRAFFIC)).connections(result); }

    JSONObject status() { return session.status(); }
    boolean connected() { return FastwayVpnService.state() == State.ACTIVE; }
    boolean live() { return connected() && FastwayVpnService.route() == Route.PROFILE; }
    boolean authorizing() { return approval != null || starting; }
    boolean busy() { return session.busy() || picking || approval != null || starting; }
    boolean editable() {
        State state = FastwayVpnService.state();
        return (state == State.IDLE || state == State.FAILED) && !busy() && !session.loading();
    }
    boolean privateMode() { return selected == Route.PRIVATE; }
    Gateway gateway() { return gateway; }

    void sessionChanged() {
        starting = false;
        State state = FastwayVpnService.state();
        if (state != State.IDLE && state != State.FAILED) selected = FastwayVpnService.route();
        if (state == State.FAILED || state == State.BLOCKED) message(FastwayVpnService.failure());
        else if (state == State.STARTING || state == State.IDLE) message("");
        render();
    }

    void render() {
        if (!foreground || screen == null) return;
        navigation.loading(busy() || session.loading());
        pages.get(screen).update(status());
    }

    void run(JSONObject request, Consumer<JSONObject> success) { run(request, (byte[]) null, success); }
    void run(JSONObject request, byte[] data, Consumer<JSONObject> success) {
        if (!busy()) session.run(request, data, success, null);
    }
    void run(JSONObject request, Consumer<JSONObject> success, Consumer<String> failure) {
        if (busy()) failure.accept("操作正在进行中，请稍后重试。");
        else session.run(request, null, success, failure);
    }
    void query(JSONObject request, Consumer<JSONObject> reply) { session.query(request, reply); }
    void message(String copy) { navigation.message(copy); }

    void confirm(String title, String body, String action, Runnable confirmed) {
        if (dialog != null) dialog.dismiss();
        dialog = new AlertDialog.Builder(this).setTitle(title).setMessage(body)
                .setNegativeButton("取消", null).setPositiveButton(action, (d, i) -> confirmed.run()).show();
    }

    static Route preferredRoute(Context context) {
        String source = context.getSharedPreferences(MainActivity.class.getSimpleName(), MODE_PRIVATE)
                .getString(SOURCE, null);
        if (source == null) return Gateway.load(context) == null ? Route.PROFILE : Route.PRIVATE;
        return Route.PRIVATE.name().equals(source) ? Route.PRIVATE : Route.PROFILE;
    }

    private void select(Route next) {
        selected = next;
        getPreferences(MODE_PRIVATE).edit().putString(SOURCE, next.name()).apply();
        render();
    }

    void useProfile() {
        select(Route.PROFILE);
        overview();
    }

    void chooseRoute(Route next) {
        if (!editable()) return;
        if (next == Route.PRIVATE && gateway == null) {
            pair();
        } else if (next == Route.PROFILE && !status().optBoolean("configured")) {
            settings();
        } else {
            select(next);
            overview();
        }
    }

    void toggle() {
        State state = FastwayVpnService.state();
        try {
            if (state == State.ACTIVE || state == State.STARTING || state == State.RECOVERING || state == State.BLOCKED) {
                FastwayVpnService.stop(this);
            } else if (editable()) {
                if (privateMode() && gateway == null) { pair(); return; }
                if (!privateMode() && !status().optBoolean("configured")) { settings(); return; }
                approval = new Approval(selected, AppRouting.load(this), FastwayVpnService.generation(), CoreBridge.revision());
                Intent permission = VpnService.prepare(this);
                if (permission == null) startVpn();
                else startActivityForResult(permission, VPN);
            }
        } catch (RuntimeException e) {
            approval = null;
            message("无法操作 VPN，请检查系统设置。");
        }
        render();
    }

    private void startVpn() {
        Approval request = approval;
        approval = null;
        if (request == null || request.route() != selected || !request.apps().equals(AppRouting.load(this))
                || request.generation() != FastwayVpnService.generation() || request.revision() != CoreBridge.revision()
                || (FastwayVpnService.state() != State.IDLE && FastwayVpnService.state() != State.FAILED)) {
            message("配置或 VPN 状态已改变，请重新连接。");
            return;
        }
        try {
            starting = true;
            FastwayVpnService.start(this, selected, request.revision());
        } catch (RuntimeException failure) {
            starting = false;
            message("无法启动 VPN，请检查系统设置。");
            return;
        }
        var prefs = getPreferences(MODE_PRIVATE);
        if (checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
                && !prefs.getBoolean("askedNotifications", false)) {
            prefs.edit().putBoolean("askedNotifications", true).apply();
            requestPermissions(new String[]{Manifest.permission.POST_NOTIFICATIONS}, 6);
        }
    }

    void chooseApps() {
        if (editable()) startActivity(new Intent(this, AppRoutingActivity.class));
    }
    String appSummary() { return AppRouting.summary(this); }

    void pair() {
        if (editable()) startActivityForResult(new Intent(this, PairingActivity.class), PAIR);
    }

    void pickProfile() {
        if (!editable()) return;
        try {
            startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT)
                    .addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"), IMPORT);
        } catch (RuntimeException e) {
            message("无法打开系统文件选择器。");
        }
    }

    @Override protected void onActivityResult(int kind, int result, Intent data) {
        super.onActivityResult(kind, result, data);
        if (kind == VPN) {
            if (result == RESULT_OK) startVpn();
            else {
                approval = null;
                message("未获得 VPN 授权。");
            }
        } else if (result == RESULT_OK && kind == PAIR) {
            gateway = Gateway.load(this);
            if (gateway != null) {
                select(Route.PRIVATE);
                overview();
                message("已配对私人网关");
            }
        } else if (result == RESULT_OK && kind == IMPORT) {
            readProfile(data == null ? null : data.getData());
        }
        render();
    }

    private void readProfile(Uri uri) {
        if (uri == null || !"content".equals(uri.getScheme())) {
            message("请选择系统文件选择器中的文档。");
            return;
        }
        picking = true;
        Context app = getApplicationContext();
        CompletableFuture.supplyAsync(() -> {
            try (InputStream file = app.getContentResolver().openInputStream(uri)) {
                if (file == null) throw new IOException();
                return file.readNBytes(MAX_PROFILE + 1);
            } catch (IOException e) {
                throw new CompletionException(e);
            }
        }).whenCompleteAsync((data, error) -> {
            if (isFinishing() || isDestroyed()) return;
            picking = false;
            if (error != null || data.length == 0 || data.length > MAX_PROFILE) {
                message("无法读取配置，请选择不超过 8 MB 的 YAML 或 JSON 文件。");
            } else {
                preview = data;
                statusReady();
            }
            render();
        }, getMainExecutor());
    }

    void statusReady() {
        if (preview == null || !foreground || session.loading()) return;
        byte[] data = preview;
        preview = null;
        if (editable()) ((SettingsPage) page(Screen.SETTINGS)).preview(data);
        else message("请先断开 VPN，再选择配置文件。");
    }

    void openNotices() {
        String[] names = {"LICENSE", "THIRD-PARTY.txt", "rules/NOTICE.txt",
                "rules/geoip-LICENSE", "rules/domain-list-community-LICENSE"};
        if (dialog != null) dialog.dismiss();
        dialog = new AlertDialog.Builder(this).setTitle("许可与第三方声明")
                .setItems(new String[]{"Fastway", "第三方依赖", "规则数据来源", "GeoIP", "GeoSite"},
                        (d, i) -> showLicense(names[i])).setNegativeButton("关闭", null).show();
    }

    private void showLicense(String asset) {
        CompletableFuture.supplyAsync(() -> {
            try (InputStream file = getAssets().open(asset)) {
                return new String(file.readAllBytes(), StandardCharsets.UTF_8);
            } catch (IOException e) {
                return "未能打开许可文件。";
            }
        }).thenAcceptAsync(copy -> {
            if (foreground && !isFinishing()) dialog = new AlertDialog.Builder(this)
                    .setTitle(asset).setMessage(copy).setPositiveButton("关闭", null).show();
        }, getMainExecutor());
    }
}
