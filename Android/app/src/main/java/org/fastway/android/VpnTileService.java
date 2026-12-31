package org.fastway.android;

import android.app.Activity;
import android.app.PendingIntent;
import android.app.StatusBarManager;
import android.content.BroadcastReceiver;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.graphics.drawable.Icon;
import android.net.VpnService;
import android.os.Build;
import android.service.quicksettings.Tile;
import android.service.quicksettings.TileService;
import android.widget.Toast;

import java.util.Arrays;
import java.util.concurrent.CompletableFuture;

import static org.fastway.android.FastwayVpnService.Route;
import static org.fastway.android.FastwayVpnService.State;

public final class VpnTileService extends TileService {
    private record Session(State state, long generation) {
        static Session current() {
            return new Session(FastwayVpnService.state(), FastwayVpnService.generation());
        }
    }

    private record Selection(Route route, long revision, AppRouting apps, Gateway gateway) {
        static Selection current(Context context) {
            Route route = MainActivity.preferredRoute(context);
            return new Selection(route, CoreBridge.revision(), AppRouting.load(context),
                    route == Route.PRIVATE ? Gateway.load(context) : null);
        }

        boolean matches(Context context) {
            if (route != MainActivity.preferredRoute(context) || revision != CoreBridge.revision()
                    || !apps.equals(AppRouting.load(context))) return false;
            if (route == Route.PROFILE) return true;
            Gateway saved = Gateway.load(context);
            return gateway != null && saved != null && gateway.ip.equals(saved.ip)
                    && Arrays.equals(gateway.ports(), saved.ports())
                    && Arrays.equals(gateway.client, saved.client) && Arrays.equals(gateway.ca, saved.ca);
        }

        CompletableFuture<Boolean> ready(Context context) {
            if (route == Route.PROFILE) {
                return CoreBridge.send(context, 0, Ui.request("status"), new byte[0])
                        .thenApply(status -> status.optBoolean("configured")
                                && !status.has("error") && !status.has("warning"));
            }
            return CompletableFuture.supplyAsync(() -> gateway != null && Native.validate(
                    Gateway.directory(context), gateway.ip, gateway.ports(), gateway.client, gateway.ca));
        }
    }

    private Session shown;
    private boolean checking, destroyed;
    private final BroadcastReceiver changes = new BroadcastReceiver() {
        @Override public void onReceive(Context context, Intent intent) { refresh(); }
    };

    static void requestAdd(Activity activity) {
        StatusBarManager bar = activity.getSystemService(StatusBarManager.class);
        Context app = activity.getApplicationContext();
        String manual = "请在快捷设置中手动添加 Fastway VPN";
        try {
            if (bar != null) {
                bar.requestAddTileService(new ComponentName(activity, VpnTileService.class), "Fastway VPN",
                        Icon.createWithResource(activity, R.drawable.ic_vpn), activity.getMainExecutor(), result -> {
                            String message = switch (result) {
                                case StatusBarManager.TILE_ADD_REQUEST_RESULT_TILE_ADDED -> "已添加 Fastway VPN";
                                case StatusBarManager.TILE_ADD_REQUEST_RESULT_TILE_ALREADY_ADDED -> "快捷设置中已有 Fastway VPN";
                                case StatusBarManager.TILE_ADD_REQUEST_RESULT_TILE_NOT_ADDED -> "未添加 Fastway VPN";
                                default -> manual;
                            };
                            Toast.makeText(app, message, Toast.LENGTH_SHORT).show();
                        });
                return;
            }
        } catch (SecurityException | IllegalStateException ignored) {
        }
        Toast.makeText(app, manual, Toast.LENGTH_SHORT).show();
    }

    @Override public void onStartListening() {
        registerReceiver(changes, new IntentFilter(FastwayVpnService.CHANGED), RECEIVER_NOT_EXPORTED);
        refresh();
    }

    @Override public void onStopListening() {
        unregisterReceiver(changes);
        shown = null;
    }

    @Override public void onDestroy() {
        destroyed = true;
        super.onDestroy();
    }

    private void refresh() {
        Tile tile = getQsTile();
        if (tile == null) return;
        shown = Session.current();
        String status = switch (shown.state) {
            case IDLE -> "未连接";
            case STARTING -> "正在连接";
            case ACTIVE -> "已连接";
            case RECOVERING -> "正在恢复";
            case BLOCKED -> "流量已阻止，点按断开";
            case STOPPING -> "正在断开";
            case FAILED -> "连接失败";
        };
        tile.setState(switch (shown.state) {
            case IDLE, FAILED -> Tile.STATE_INACTIVE;
            case STOPPING -> Tile.STATE_UNAVAILABLE;
            case STARTING, ACTIVE, RECOVERING, BLOCKED -> Tile.STATE_ACTIVE;
        });
        tile.setSubtitle(status);
        tile.setStateDescription(shown.state == State.BLOCKED ? "流量已阻止，断开后可能恢复直连" : status);
        tile.updateTile();
    }

    @Override public void onClick() {
        Session clicked = shown;
        if (clicked == null || clicked.state == State.STOPPING || !clicked.equals(Session.current())) return;
        Selection selection = clicked.state == State.IDLE || clicked.state == State.FAILED
                ? Selection.current(this) : null;
        if (isLocked()) unlockAndRun(() -> toggle(clicked, selection));
        else toggle(clicked, selection);
    }

    private void toggle(Session clicked, Selection selection) {
        if (destroyed || !clicked.equals(Session.current())) return;
        if (selection == null) {
            try {
                FastwayVpnService.stop(this);
            } catch (IllegalStateException | SecurityException failure) {
                openApp();
            }
            return;
        }
        if (checking) return;
        checking = true;
        selection.ready(getApplicationContext()).whenCompleteAsync((ready, failure) -> {
            checking = false;
            if (destroyed || !clicked.equals(Session.current()) || isLocked()) return;
            try {
                if (failure == null && ready && selection.matches(this) && VpnService.prepare(this) == null) {
                    FastwayVpnService.start(this, selection.route, selection.revision);
                    return;
                }
            } catch (IllegalStateException | SecurityException ignored) {
            }
            openApp();
        }, getMainExecutor());
    }

    private void openApp() {
        Intent intent = new Intent(this, MainActivity.class).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        if (Build.VERSION.SDK_INT >= 34) {
            startActivityAndCollapse(PendingIntent.getActivity(this, 1, intent, PendingIntent.FLAG_IMMUTABLE));
        } else {
            openOnAndroid13(intent);
        }
    }

    // Android 13 only has the Intent overload.
    @android.annotation.SuppressLint("StartActivityAndCollapseDeprecated")
    @SuppressWarnings("deprecation")
    private void openOnAndroid13(Intent intent) {
        startActivityAndCollapse(intent);
    }
}
