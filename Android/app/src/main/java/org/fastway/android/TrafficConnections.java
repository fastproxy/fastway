package org.fastway.android;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.ArrayList;
import java.util.Comparator;
import java.util.List;
import java.util.Locale;

import static org.fastway.android.Ui.array;
import static org.fastway.android.Ui.text;

record TrafficConnections(int total, List<Flow> rows) {
    static final TrafficConnections EMPTY = new TrafficConnections(0, List.of());

    record Filter(String search, String network) {
        static final Filter ALL = new Filter("", "");

        boolean matches(String host, String ip, String type) {
            return (network.isEmpty() || network.equalsIgnoreCase(type)) &&
                    (search.isEmpty() || host.toLowerCase(Locale.ROOT).contains(search)
                            || ip.toLowerCase(Locale.ROOT).contains(search));
        }
    }

    record Flow(long id, String destination, String network, long upload, long download,
                String route, String rule) {
        String totals() {
            return "↓ " + Ui.bytes(download) + "    ↑ " + Ui.bytes(upload);
        }

        String details() {
            return destination + "\n" + network + "   ·   " + totals()
                    + "\n\n转发路径\n" + route + "\n\n匹配规则\n" + (rule.isEmpty() ? "无" : rule);
        }
    }

    static TrafficConnections read(JSONArray items, Filter filter) {
        var matches = new ArrayList<Flow>();
        for (int i = 0; i < items.length(); i++) {
            JSONObject item = items.optJSONObject(i);
            if (item == null) continue;
            JSONObject meta = item.optJSONObject("metadata");
            if (meta == null) continue;
            String host = text(meta, "host"), ip = text(meta, "destinationIP");
            String network = text(meta, "network").toUpperCase(Locale.ROOT);
            if (!filter.matches(host, ip, network)) continue;
            long id;
            try {
                id = Long.parseLong(text(item, "id"));
            } catch (NumberFormatException ignored) {
                continue;
            }
            if (id <= 0 || (host.isEmpty() && ip.isEmpty())) continue;
            String address = host.isEmpty() ? ip : host;
            if (address.contains(":")) address = "[" + address + "]";
            String destination = address + ":" + text(meta, "destinationPort");
            String rule = text(item, "rule"), payload = text(item, "rulePayload");
            if (!payload.isEmpty()) rule += "  " + payload;
            var chain = new ArrayList<String>();
            JSONArray hops = array(item, "chains");
            for (int j = 0; j < hops.length(); j++) {
                if (hops.opt(j) instanceof String hop) chain.add(hop);
            }
            matches.add(new Flow(id, destination, network, item.optLong("upload"),
                    item.optLong("download"), String.join(" → ", chain), rule));
        }
        matches.sort(Comparator.comparingLong(Flow::id).reversed());
        return new TrafficConnections(items.length(), List.copyOf(matches));
    }
}
