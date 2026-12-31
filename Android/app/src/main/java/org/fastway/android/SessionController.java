package org.fastway.android;

import android.os.Handler;
import android.os.Looper;

import org.json.JSONObject;

import java.util.function.Consumer;

import static org.fastway.android.FastwayVpnService.State;
import static org.fastway.android.Ui.request;
import static org.fastway.android.Ui.text;

final class SessionController {
    private static final byte[] EMPTY = {};
    private final MainActivity host;
    private final Handler main = new Handler(Looper.getMainLooper());
    private final Runnable tick = this::poll;
    private JSONObject snapshot = new JSONObject();
    private State state;
    private long generation = -1;
    private long epoch;
    private boolean visible, reading, updating, again, pollingConnections;
    private boolean full = true;

    SessionController(MainActivity host) { this.host = host; }

    JSONObject status() { return snapshot; }
    boolean busy() { return updating; }
    boolean loading() { return reading && (token() == 0 || full); }

    private long token() {
        return state == State.ACTIVE ? generation : 0;
    }

    void start() {
        visible = true;
        changed();
    }

    void stop() {
        visible = false;
        main.removeCallbacks(tick);
    }

    void changed() {
        if (generation != FastwayVpnService.generation() || state != FastwayVpnService.state()) {
            epoch++;
            generation = FastwayVpnService.generation();
            state = FastwayVpnService.state();
            snapshot.remove("private");
            reading = updating = again = pollingConnections = false;
            full = true;
            host.sessionChanged();
        }
        poll();
    }

    private boolean current(long ticket) {
        return ticket == epoch && state == FastwayVpnService.state()
                && generation == FastwayVpnService.generation() && !host.isFinishing() && !host.isDestroyed();
    }

    void poll() {
        main.removeCallbacks(tick);
        if (!visible) return;
        if (state == State.STARTING || state == State.STOPPING || state == State.RECOVERING || state == State.BLOCKED
                || host.authorizing()) {
            host.render();
            return;
        }
        if (reading) {
            again = true;
            return;
        }
        if (token() == 0 && updating) return;
        reading = true;
        long ticket = epoch;
        JSONObject query = token() != 0 && !full
                ? request("status", "catalog", snapshot.optLong("catalogRevision"),
                        "rules", snapshot.optLong("rulesRevision"))
                : request("status");
        CoreBridge.send(host, token(), query, EMPTY).thenAcceptAsync(result -> {
            if (!current(ticket)) return;
            reading = false;
            if (result.has("error")) {
                host.message(text(result, "error"));
                if (!snapshot.has("configured")) snapshot = CoreBridge.recovery();
            } else {
                snapshot = full || token() == 0 ? result : CoreBridge.merge(snapshot, result);
                full = false;
            }
            if (visible) {
                host.render();
                host.statusReady();
                if (token() != 0 && host.showingTraffic()) connections(ticket);
                schedule();
            }
        }, host.getMainExecutor());
    }

    private void schedule() {
        if (again) {
            again = false;
            main.post(tick);
        } else if (state == State.ACTIVE) {
            main.postDelayed(tick, 1000);
        }
    }

    private void connections(long ticket) {
        if (pollingConnections) return;
        pollingConnections = true;
        CoreBridge.send(host, token(), request("connections"), EMPTY).thenAcceptAsync(result -> {
            if (!current(ticket)) return;
            pollingConnections = false;
            if (visible && host.showingTraffic() && !result.has("error")) host.connections(result);
        }, host.getMainExecutor());
    }

    void query(JSONObject request, Consumer<JSONObject> reply) {
        long ticket = epoch;
        if (token() == 0) return;
        CoreBridge.send(host, token(), request, EMPTY).thenAcceptAsync(result -> {
            if (current(ticket) && visible) reply.accept(result);
        }, host.getMainExecutor());
    }

    void run(JSONObject request, byte[] data, Consumer<JSONObject> success, Consumer<String> failure) {
        if (updating || state == State.STARTING || state == State.STOPPING
                || state == State.RECOVERING || state == State.BLOCKED || !current(epoch)) {
            if (failure != null) failure.accept("VPN 状态已变化，请稍后重试。");
            return;
        }
        long ticket = epoch;
        updating = true;
        host.message("");
        host.render();
        CoreBridge.send(host, token(), request, data == null ? EMPTY : data).thenAcceptAsync(result -> {
            if (!current(ticket)) {
                if (failure != null && !host.isDestroyed()) failure.accept("VPN 状态已变化，请重新检查订阅。");
                return;
            }
            updating = false;
            if (result.has("error")) {
                String message = text(result, "error");
                if (failure != null) failure.accept(message);
                else host.message(message);
            } else {
                success.accept(result);
            }
            if (visible) {
                if (!"preview".equals(request.optString("op"))) poll();
                host.render();
            }
        }, host.getMainExecutor());
    }
}
