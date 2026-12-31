package org.fastway.android;

import org.json.JSONArray;
import org.json.JSONObject;

import java.time.Instant;
import java.time.ZoneId;
import java.time.format.DateTimeFormatter;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;

import static org.fastway.android.Ui.array;
import static org.fastway.android.Ui.text;

record PrivateProtocol(String id, String label, boolean multiplexed, int udpPort, long attempts,
                       long successes, long reused, String lastFailure, List<Sample> history) {
    private static final DateTimeFormatter CLOCK = DateTimeFormatter.ofPattern("MM-dd HH:mm:ss", Locale.ROOT);

    static List<PrivateProtocol> read(JSONObject snapshot) {
        JSONArray rows = array(snapshot, "rows");
        List<PrivateProtocol> protocols = new ArrayList<>();
        for (int i = 0; i < rows.length(); i++) {
            JSONObject row = rows.optJSONObject(i);
            String id = text(row, "id");
            if (id.isEmpty() || id.equals("wireguard")) continue;
            JSONArray samples = array(row, "history");
            List<Sample> history = new ArrayList<>();
            for (int j = samples.length() - 1; j >= 0 && history.size() < 8; j--) {
                JSONObject s = samples.optJSONObject(j);
                if (s != null) history.add(new Sample(s.optLong("at"), s.optInt("attempts"),
                        s.optInt("successes"), s.optInt("reused"), s.optDouble("downloadMbps"),
                        s.optDouble("uploadMbps"), s.optDouble("ttfbMs"), s.optDouble("jitterMs"),
                        text(s, "failure")));
            }
            protocols.add(new PrivateProtocol(id, row.optString("label", id), row.optBoolean("multiplexed"),
                    row.optInt("udpPort"), row.optLong("attempts"), row.optLong("successes"),
                    row.optLong("reused"), text(row, "lastFailure"), List.copyOf(history)));
        }
        return List.copyOf(protocols);
    }

    String description(Gateway gateway) {
        String endpoint = udpPort > 0 ? "UDP " + udpPort
                : "TCP " + (id.equals("h2") || id.equals("http1") ? gateway.port : gateway.multiPort());
        return "网关 " + endpoint + "   ·   " + (multiplexed ? "支持" : "不支持") + "多路复用";
    }

    String activity() {
        if (attempts == 0) return "暂无实际连接";
        return "实际连接成功 " + successes + " / " + attempts + "   ·   复用率 " + percent(reused, successes)
                + (lastFailure.isEmpty() ? "" : "\n最近失败   " + reason(lastFailure));
    }

    Sample latest() { return history.isEmpty() ? null : history.get(0); }

    enum Order {
        ORIGINAL("默认排序"), DOWNLOAD("下载最快"), UPLOAD("上传最快"),
        FIRST_BYTE("首字节最快"), JITTER("波动最小"), SUCCESS("成功率最高");

        final String title;

        Order(String title) { this.title = title; }

        double score(PrivateProtocol row) {
            Sample s = row.latest();
            if (s == null) return Double.NEGATIVE_INFINITY;
            double value = switch (this) {
                case ORIGINAL -> 0;
                case DOWNLOAD -> s.download;
                case UPLOAD -> s.upload;
                case FIRST_BYTE -> -s.firstByte;
                case JITTER -> -s.jitter;
                case SUCCESS -> s.attempts > 0 ? (double) s.successes / s.attempts : Double.NaN;
            };
            return Double.isFinite(value) ? value : Double.NEGATIVE_INFINITY;
        }
    }

    record Sample(long at, int attempts, int successes, int reused, double download, double upload,
                  double firstByte, double jitter, String failure) {
        String heading() {
            String outcome = !failure.isEmpty() ? reason(failure)
                    : successes == attempts && attempts > 0 ? "成功" : "未完成";
            return CLOCK.format(Instant.ofEpochSecond(at).atZone(ZoneId.systemDefault())) + "   ·   " + outcome;
        }

        String metrics() {
            return "下载 " + metric(download, "%.2f") + "   上传 " + metric(upload, "%.2f") + " Mbps"
                    + "\n首字节 " + metric(firstByte, "%.0f") + " ms   波动 " + metric(jitter, "%.0f") + " ms"
                    + "\n成功率 " + percent(successes, attempts) + "   复用率 " + percent(reused, successes);
        }
    }

    private static String metric(double value, String format) {
        return Double.isFinite(value) ? String.format(Locale.ROOT, format, value) : "—";
    }

    private static String percent(long value, long total) {
        return total > 0 ? String.format(Locale.ROOT, "%.0f%%", 100.0 * value / total) : "—";
    }

    private static String reason(String code) {
        return switch (code) {
            case "tcp" -> "TCP 失败";
            case "tls" -> "TLS 失败";
            case "quic" -> "QUIC 失败";
            case "connect" -> "目标连接失败";
            case "unavailable" -> "不可用";
            case "timeout" -> "超时";
            case "dns" -> "解析失败";
            case "https" -> "HTTPS 失败";
            case "response" -> "响应异常";
            case "transfer" -> "传输失败";
            case "cancelled" -> "已取消";
            default -> "未成功";
        };
    }
}
