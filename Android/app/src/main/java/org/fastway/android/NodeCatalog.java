package org.fastway.android;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.ArrayList;
import java.util.Comparator;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.StringJoiner;

import static org.fastway.android.Ui.array;
import static org.fastway.android.Ui.text;

final class NodeCatalog {
    private NodeCatalog() {}

    static JSONObject primaryGroup(JSONArray groups) {
        if (groups == null) return null;
        for (int i = 0; i < groups.length(); i++) {
            JSONObject group = groups.optJSONObject(i);
            if ("AUTO".equals(text(group, "name"))) return group;
        }
        return groups.optJSONObject(0);
    }

    static Node currentNode(JSONObject group) {
        String current = text(group, "current");
        JSONArray nodes = array(group, "nodes");
        for (int i = 0; i < nodes.length(); i++) {
            JSONObject member = nodes.optJSONObject(i);
            if (member != null && current.equals(text(member, "name"))) return Node.read(member);
        }
        return null;
    }

    enum Order {
        LATENCY("延迟优先"), NAME("按名称"), PROTOCOL("按协议"), DOWNLOAD("下载最快");
        final String title;
        Order(String title) { this.title = title; }
    }

    record Node(long id, String name, String kind, String protocol, String network,
                boolean udp, boolean available, boolean excluded, boolean tested, long delay) {
        static Node read(JSONObject source) {
            String kind = text(source, "kind");
            String protocol = switch (kind) {
                case "ss" -> "Shadowsocks";
                case "ssr" -> "ShadowsocksR";
                case "trojan" -> "Trojan";
                case "vmess" -> "VMess";
                case "hysteria" -> "Hysteria";
                case "hysteria2" -> "Hysteria 2";
                case "anytls" -> "AnyTLS";
                case "wireguard" -> "WireGuard";
                case "naive" -> "NaiveProxy";
                case "trusttunnel", "trust-tunnel" -> "TrustTunnel";
                case "h2-connect" -> "H2 CONNECT";
                default -> kind.toUpperCase(Locale.ROOT);
            };
            if (!source.isNull("protocolVersion")) protocol += " v" + source.optInt("protocolVersion");
            return new Node(source.optLong("nodeId"), text(source, "name"), kind, protocol,
                    text(source, "network"), source.optBoolean("udp"), source.optBoolean("available"),
                    source.optBoolean("excluded"), source.optBoolean("tested"), source.optLong("delay", -1));
        }

        String transport() {
            return switch (network) {
                case "ws" -> "WebSocket";
                case "grpc" -> "gRPC";
                case "h2" -> "HTTP/2";
                case "httpupgrade" -> "HTTPUpgrade";
                default -> network.toUpperCase(Locale.ROOT);
            };
        }

        boolean matches(String term) {
            if (term.isEmpty()) return true;
            if (term.equals("hy2") && kind.equals("hysteria2")) return true;
            return name.toLowerCase(Locale.ROOT).contains(term) || kind.contains(term)
                    || protocol.toLowerCase(Locale.ROOT).contains(term) || network.contains(term)
                    || transport().toLowerCase(Locale.ROOT).contains(term);
        }

        String latency() {
            if (!available) return "不支持";
            if (id == 0) return "";
            if (delay >= 0) return delay + " ms";
            return tested ? "检测失败" : "未测试";
        }

        long latencyOrder() {
            if (!available) return Long.MAX_VALUE;
            if (id == 0) return Long.MAX_VALUE - 1;
            if (delay >= 0) return delay;
            return tested ? Long.MAX_VALUE - 3 : Long.MAX_VALUE - 2;
        }

        String details(Double mbps) {
            StringJoiner line = new StringJoiner("   ·   ").add(protocol);
            if (!network.isEmpty()) line.add(transport());
            if (!latency().isEmpty()) line.add(latency());
            if (mbps != null) line.add(String.format(Locale.ROOT, "%.2f Mbps", mbps));
            return line.toString();
        }
    }

    record Group(String name, String kind, String current, String fixed, String bulk,
                 String website, List<Node> nodes) {
        static Group read(JSONObject source) {
            JSONArray members = array(source, "nodes");
            List<Node> nodes = new ArrayList<>(members.length());
            for (int i = 0; i < members.length(); i++) {
                JSONObject member = members.optJSONObject(i);
                if (member != null) nodes.add(Node.read(member));
            }
            return new Group(text(source, "name"), text(source, "kind"), text(source, "current"),
                    text(source, "fixed"), text(source, "bulkCurrent"), text(source, "website"), nodes);
        }

        boolean includes(Node candidate) {
            for (Node node : nodes) {
                if (node.id == candidate.id && node.name.equals(candidate.name)) return node.available;
            }
            return false;
        }

        String description(boolean live, boolean remembered) {
            String mode = switch (kind) {
                case "select" -> "手动选择";
                case "adaptive" -> "自适应";
                case "fallback" -> "顺序回退";
                case "url-test" -> "自动选择";
                default -> kind;
            };
            StringBuilder lines = new StringBuilder(mode);
            if (!live) lines.append("   ·   连接后可选择和测试");
            if (!fixed.isEmpty()) lines.append(remembered ? "\n已记住   " : "\n已固定   ").append(fixed);
            if (!current.isEmpty() && !current.equals(fixed)) {
                lines.append(live ? "\n当前   " : "\n默认   ").append(current);
            }
            if (fixed.isEmpty()) {
                if (!bulk.isEmpty() && !bulk.equals(current)) lines.append("\n大流量   ").append(bulk);
                if (!website.isEmpty() && !website.equals(current)) lines.append("\n网站   ").append(website);
            }
            return lines.toString();
        }

        String usage(Node node, boolean live, boolean remembered) {
            StringJoiner marks = new StringJoiner("   ·   ");
            if (node.name.equals(current)) marks.add(live ? "当前" : "默认");
            if (node.name.equals(fixed)) marks.add(remembered ? "已记住" : "已固定");
            if (fixed.isEmpty()) {
                if (node.name.equals(bulk)) marks.add("大流量");
                if (node.name.equals(website)) marks.add("网站");
            }
            if (live && node.excluded && !node.name.equals(fixed)) marks.add("暂时排除");
            return marks.toString();
        }

        Results find(String term, Order order, Map<Long, Double> downloads) {
            List<Node> matches = new ArrayList<>();
            boolean testable = false;
            for (Node node : nodes) {
                if (node.available && node.id != 0) testable = true;
                if (node.matches(term)) matches.add(node);
            }
            matches.sort(Comparator.comparingLong(Node::latencyOrder));
            int n = 0;
            while (n < matches.size() && matches.get(n).delay >= 0) n++;
            String caption = nodes.isEmpty() ? "组内暂无节点" : matches.size() + " / " + nodes.size() + " 个节点";
            if (n > 0) {
                long median = (matches.get((n - 1) / 2).delay + matches.get(n / 2).delay + 1) / 2;
                caption += "   ·   延迟中位数 " + median + " ms";
            }
            switch (order) {
                case NAME -> matches.sort(Comparator.comparing(Node::name, String.CASE_INSENSITIVE_ORDER));
                case PROTOCOL -> matches.sort(Comparator.comparing(Node::protocol));
                case DOWNLOAD -> matches.sort(Comparator.comparingDouble(
                        node -> -downloads.getOrDefault(node.id, -1.0)));
                case LATENCY -> { }
            }
            return new Results(this, matches, caption, testable);
        }
    }

    record Results(Group group, List<Node> matches, String caption, boolean testable) {}
}
