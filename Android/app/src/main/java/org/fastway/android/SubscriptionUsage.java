package org.fastway.android;

import android.widget.ProgressBar;

import org.json.JSONObject;

import java.time.Instant;
import java.time.ZoneId;

import static org.fastway.android.Ui.bytes;

record SubscriptionUsage(long used, long total, long expiry) {
    static SubscriptionUsage read(JSONObject info) {
        if (info == null) return null;
        long upload = Math.max(0, info.optLong("Upload"));
        long download = Math.max(0, info.optLong("Download"));
        return new SubscriptionUsage(upload + Math.min(download, Long.MAX_VALUE - upload),
                info.optLong("Total"), info.optLong("Expire"));
    }

    private long remaining() { return Math.max(0, total - used); }

    String balance() { return "剩余 " + bytes(remaining()); }

    void fill(ProgressBar meter) {
        meter.setMax(1000);
        meter.setProgress(total > 0 ? (int) (1000.0 * remaining() / total) : 0);
        meter.setContentDescription(balance() + "，共 " + bytes(total));
    }

    String detail() {
        String line = "已用 " + bytes(used);
        if (total > 0) line += " / " + bytes(total);
        if (expiry > 0 && expiry <= 253_402_300_799L) {
            Instant date = Instant.ofEpochSecond(expiry);
            line += (date.isBefore(Instant.now()) ? "  ·  已过期 " : "  ·  到期 ")
                    + date.atZone(ZoneId.systemDefault()).toLocalDate();
        }
        return line;
    }
}
