package org.fastway.android;

import android.content.Context;
import android.content.SharedPreferences;

import java.time.Instant;
import java.time.ZoneId;
import java.time.format.DateTimeFormatter;
import java.util.StringJoiner;

final class TunnelHistory {
    static final int LIMIT = 64;
    private static final String KEY = "events";

    enum Event {
        CONNECTED("VPN 已连接"),
        DISCONNECTED("VPN 已断开"),
        INTERRUPTED("VPN 意外中断"),
        FAILED("VPN 启动失败"),
        EXPIRED("私人网关证书已过期"),
        REVOKED("VPN 授权已撤销"),
        RETRY_ONE("正在恢复（1/3）"),
        RETRY_TWO("正在恢复（2/3）"),
        RETRY_THREE("正在恢复（3/3）"),
        RESTORED("VPN 已恢复"),
        RECOVERY_FAILED("自动恢复失败"),
        CANCELLED("自动恢复已取消"),
        NETWORK_CHANGED("网络已切换");

        final String label;
        Event(String label) { this.label = label; }
    }

    private TunnelHistory() {}

    private static SharedPreferences preferences(Context context) {
        return context.getSharedPreferences("tunnel_history", Context.MODE_PRIVATE);
    }

    static synchronized void record(Context context, Event event) {
        SharedPreferences prefs = preferences(context);
        String[] previous = prefs.getString(KEY, "").split("\n", LIMIT);
        StringBuilder entries = new StringBuilder().append(System.currentTimeMillis()).append(' ').append(event.name());
        for (int i = 0; i < previous.length && i < LIMIT - 1; i++) {
            if (!previous[i].isEmpty()) entries.append('\n').append(previous[i]);
        }
        prefs.edit().putString(KEY, entries.toString()).apply();
    }

    static String display(Context context) {
        var clock = DateTimeFormatter.ofPattern("yyyy-MM-dd HH:mm:ss").withZone(ZoneId.systemDefault());
        StringJoiner result = new StringJoiner("\n\n");
        for (String line : preferences(context).getString(KEY, "").split("\n", LIMIT)) {
            int split = line.indexOf(' ');
            if (split < 1) continue;
            try {
                Instant time = Instant.ofEpochMilli(Long.parseLong(line.substring(0, split)));
                Event event = Event.valueOf(line.substring(split + 1));
                result.add(clock.format(time) + "\n" + event.label);
            } catch (IllegalArgumentException ignored) {
            }
        }
        return result.toString();
    }

    static synchronized void clear(Context context) {
        preferences(context).edit().remove(KEY).apply();
    }
}
