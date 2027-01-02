package org.fastway.android;

import android.content.Context;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.IOException;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.Executor;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;

final class CoreBridge {
    private static final Object PROFILE = new Object();
    private static volatile long revision;
    private static final Executor OFFLINE = workers(1);
    private static final Executor ONLINE = workers(3);
    private static final String FAILURE = "无法读取核心数据，请检查可用空间或重新打开应用。";

    private static Executor workers(int count) {
        ThreadPoolExecutor executor = new ThreadPoolExecutor(count, count, 30, TimeUnit.SECONDS,
                new ArrayBlockingQueue<>(8), task -> new Thread(null, task, "Fastway Core", 8 << 20));
        executor.allowCoreThreadTimeOut(true);
        return executor;
    }

    static long revision() { return revision; }

    static boolean revisionMatchesAfterEdits(long expected) {
        synchronized (PROFILE) { return revision == expected; }
    }

    static CompletableFuture<byte[]> addressAfterAuthentication(Context context, String source, long approved) {
        Context app = context.getApplicationContext();
        try {
            return CompletableFuture.supplyAsync(() -> {
                synchronized (PROFILE) {
                    if (approved != revision) return null;
                    try {
                        return Native.subscriptionAddress(CoreFiles.directory(app), source);
                    } catch (IOException | LinkageError e) {
                        return null;
                    }
                }
            }, OFFLINE);
        } catch (RejectedExecutionException e) {
            return CompletableFuture.completedFuture(null);
        }
    }

    static CompletableFuture<JSONObject> send(Context context, long session, JSONObject request, byte[] data) {
        Context app = context.getApplicationContext();
        String json = request.toString();
        String operation = request.optString("op");
        try {
            return CompletableFuture.supplyAsync(() -> {
                try {
                    if (session != 0) return invoke(CoreFiles.directory(app), session, json, data);
                    synchronized (PROFILE) {
                        var state = FastwayVpnService.state();
                        if (state != FastwayVpnService.State.IDLE && state != FastwayVpnService.State.FAILED) {
                            return error("VPN 状态已变化，请重试。");
                        }
                        String directory = operation.equals("status")
                                ? CoreFiles.forStatus(app) : CoreFiles.directory(app);
                        JSONObject result = invoke(directory, 0, json, data);
                        if (!result.has("error")) {
                            switch (operation) {
                                case "status", "preview" -> { }
                                default -> revision++;
                            }
                        }
                        return result;
                    }
                } catch (IOException | JSONException | RuntimeException | LinkageError e) {
                    return error(FAILURE);
                }
            }, session == 0 ? OFFLINE : ONLINE);
        } catch (RejectedExecutionException e) {
            return CompletableFuture.completedFuture(error("操作过于频繁，请稍后重试。"));
        }
    }

    private static JSONObject invoke(String directory, long session, String request, byte[] data)
            throws JSONException {
        String reply = Native.command(directory, session, request, data);
        return reply == null ? error(FAILURE) : new JSONObject(reply);
    }

    static JSONObject recovery() {
        try {
            return new JSONObject().put("configured", false).put("unreadable", true);
        } catch (JSONException e) {
            throw new IllegalStateException(e);
        }
    }

    private static JSONObject error(String message) {
        try {
            return new JSONObject().put("error", message);
        } catch (JSONException e) {
            throw new IllegalStateException(e);
        }
    }

    static JSONObject merge(JSONObject previous, JSONObject next) {
        try {
            for (String field : new String[]{"groups", "providers", "unsupportedCount", "rules"}) {
                if (!next.has(field)) next.put(field, previous.opt(field));
            }
            return next;
        } catch (JSONException e) {
            throw new IllegalStateException(e);
        }
    }
}
