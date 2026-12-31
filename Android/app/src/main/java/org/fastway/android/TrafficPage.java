package org.fastway.android;

import android.app.AlertDialog;
import android.text.InputType;
import android.view.View;
import android.view.ViewGroup;
import android.view.inputmethod.EditorInfo;
import android.widget.BaseAdapter;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ListView;
import android.widget.RadioButton;
import android.widget.RadioGroup;
import android.widget.TextView;

import org.fastway.android.TrafficConnections.Filter;
import org.fastway.android.TrafficConnections.Flow;
import org.json.JSONArray;
import org.json.JSONObject;

import java.util.Locale;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;

import static android.view.View.GONE;
import static android.view.View.VISIBLE;
import static android.view.ViewGroup.LayoutParams.MATCH_PARENT;

final class TrafficPage extends Page {
    private final ThreadPoolExecutor worker = new ThreadPoolExecutor(1, 1, 10,
            TimeUnit.SECONDS, new ArrayBlockingQueue<>(1), new ThreadPoolExecutor.DiscardOldestPolicy());

    private final ListView list;
    private final LinearLayout ranges, controls;
    private final TextView download, upload, downTotal, upTotal, downPeak, upPeak, caption;
    private final TextView hint, connectionCount, criteria;
    private final SpeedField field;
    private final Button pause, overview;
    private final FlowAdapter adapter = new FlowAdapter();

    private long session;
    private TrafficHistory frozen;
    private int sample = -1;
    private String latency = "";
    private int seconds = 60;
    private AlertDialog dialog;
    private long inspecting;
    private Filter filter = Filter.ALL;
    private JSONArray latest;
    private TrafficConnections connections = TrafficConnections.EMPTY;
    private int revision;
    private int savedPosition = -1, savedOffset;

    TrafficPage(MainActivity host) {
        super(host);
        worker.allowCoreThreadTimeOut(true);
        list = new ListView(host);
        list.setPadding(dp(20), 0, dp(20), dp(20));
        list.setClipToPadding(false);
        list.setDivider(null);
        LinearLayout header = column();
        ranges = row();
        range("30 秒", 30);
        range("1 分钟", 60);
        range("5 分钟", 300);
        add(header, ranges, 4);

        LinearLayout speed = row();
        download = metric(speed, "↓ 下载", 23);
        upload = metric(speed, "↑ 上传", 23);
        download.setTextColor(host.getColor(R.color.fw_accent));
        add(header, speed, 18);
        field = new SpeedField(host);
        field.onInspect(index -> {
            if (!host.connected() || !host.history.hasSamples()) return;
            if (frozen == null) frozen = host.history.freeze();
            sample = index;
            render();
        });
        header.addView(field, MATCH_PARENT, dp(170));
        LinearLayout playback = row();
        caption = label("", 13);
        playback.addView(caption, flexible());
        pause = button("暂停显示", false, v -> {
            if (!host.connected() || (frozen == null && !host.history.hasSamples())) return;
            frozen = frozen == null ? host.history.freeze() : null;
            sample = -1;
            render();
        });
        playback.addView(pause);
        add(header, playback, 8);

        LinearLayout readings = tile(null);
        LinearLayout totals = row(), peaks = row();
        downTotal = metric(totals, "累计下载", 17);
        upTotal = metric(totals, "累计上传", 17);
        downPeak = metric(peaks, "下载峰值 · 1 秒", 17);
        upPeak = metric(peaks, "上传峰值 · 1 秒", 17);
        add(readings, totals, 0);
        add(readings, peaks, 12);
        add(header, readings, 12);
        hint = label("", 14);
        add(header, hint, 16);
        overview = button("返回概览", false, v -> host.overview());
        add(header, overview, 12);

        controls = column();
        LinearLayout bar = row();
        connectionCount = title("活动连接", 18);
        bar.addView(connectionCount, flexible());
        bar.addView(button("搜索与筛选", false, v -> search()));
        add(controls, bar, 0);
        criteria = label("", 14);
        add(controls, criteria, 6);
        add(header, controls, 16);

        list.addHeaderView(header, null, false);
        list.setAdapter(adapter);
        list.setOnItemClickListener((parent, view, position, id) -> {
            if (parent.getItemAtPosition(position) instanceof Flow flow && flow.id() == id
                    && view.getTag() instanceof Long bound && bound == id) inspect(flow);
        });
    }

    private TextView metric(LinearLayout row, String name, int size) {
        LinearLayout cell = column();
        add(cell, label(name, 14), 0);
        TextView value = title("—", size);
        add(cell, value, 3);
        row.addView(cell, flexible());
        return value;
    }

    private void range(String name, int duration) {
        Button button = button(name, false, v -> {
            seconds = duration;
            sample = -1;
            render();
        });
        button.setPadding(dp(4), dp(8), dp(4), dp(8));
        button.setTag(duration);
        styleRange(button, duration == seconds);
        LinearLayout.LayoutParams params = flexible();
        if (ranges.getChildCount() > 0) params.setMarginStart(dp(6));
        ranges.addView(button, params);
    }

    private void styleRange(Button button, boolean selected) {
        button.setActivated(selected);
        button.setBackground(selected ? buttonBackground(false) : box(R.color.fw_stage_tile, 12));
        button.setTextColor(host.getColor(selected ? R.color.fw_accent : R.color.fw_text_secondary));
        button.setStateDescription(selected ? "已选" : null);
    }

    @Override View view() { return list; }

    @Override void update(JSONObject status) {
        if (session != host.history.session() || (!host.connected() && (latest != null || frozen != null))) {
            session = host.history.session();
            frozen = null;
            sample = -1;
            filter = Filter.ALL;
            hidden();
            savedPosition = -1;
            list.setSelection(0);
        }
        controls.setVisibility(host.connected() ? VISIBLE : GONE);
        overview.setVisibility(host.connected() ? GONE : VISIBLE);
        String explanation = host.connected() ? "" : "连接后可查看本次会话的流量。";
        hint.setVisibility(explanation.isEmpty() ? GONE : VISIBLE);
        hint.setText(explanation);
        if (host.connected() && latest == null)
            connectionCount.setText(status.has("activeCount") ? "活动连接 · " + status.optInt("activeCount") : "活动连接");
        if (frozen == null) latency = currentLatency(status);
        render();
    }

    private String currentLatency(JSONObject status) {
        if (!host.connected() || "direct".equals(text(status, "mode"))) return "";
        if (host.privateMode()) {
            JSONObject stats = status.optJSONObject("quality");
            long median = stats == null ? -1 : stats.optLong("medianDialMs", -1);
            return median < 0 ? "" : "建连中位数 " + median + " ms";
        }
        JSONObject primary = NodeCatalog.primaryGroup(status.optJSONArray("groups"));
        NodeCatalog.Node node = NodeCatalog.currentNode(primary);
        return node == null || node.delay() < 0 ? "" : "节点延迟 " + node.latency();
    }

    private void render() {
        TrafficHistory history = frozen == null ? host.history : frozen;
        boolean live = host.connected();
        for (int i = 0; i < ranges.getChildCount(); i++) {
            Button button = (Button) ranges.getChildAt(i);
            boolean selected = (int) button.getTag() == seconds;
            if (button.isActivated() != selected) styleRange(button, selected);
            enable(button, live);
        }
        downTotal.setText(history.available() ? bytes(history.downloaded()) : "—");
        upTotal.setText(history.available() ? bytes(history.uploaded()) : "—");
        field.display(history, seconds);
        var window = field.window();
        if (sample >= 0 && (window == null || sample >= window.counts().length || window.counts()[sample] == 0))
            sample = -1;
        field.highlight(sample);
        download.setText(sample < 0 ? history.downloadRate() : rate(window.download()[sample]));
        upload.setText(sample < 0 ? history.uploadRate() : rate(window.upload()[sample]));
        downPeak.setText(window == null ? "—" : rate(window.peakDownload()));
        upPeak.setText(window == null ? "—" : rate(window.peakUpload()));
        String interval = seconds == 300 ? "每 5 秒平均值" : "每秒采样";
        String detail = interval;
        if (history.paused()) {
            int age = sample < 0 ? 0 : (window.counts().length - 1 - sample) * (seconds == 300 ? 5 : 1);
            detail = "已暂停  ·  " + history.timeAgo(age) + "  ·  " + interval;
        } else if (history.hasSamples()) {
            detail += "  ·  轻触图表查看";
        }
        caption.setText(latency.isEmpty() ? detail : detail + "\n" + latency);
        pause.setText(history.paused() ? "恢复显示" : "暂停显示");
        enable(pause, live && (history.paused() || history.hasSamples()));
    }

    @Override void hidden() {
        if (latest != null && list.getChildCount() != 0) {
            savedPosition = list.getFirstVisiblePosition();
            savedOffset = list.getChildAt(0).getTop();
        }
        revision++;
        if (dialog != null) dialog.dismiss();
        dialog = null;
        inspecting = 0;
        latest = null;
        connections = TrafficConnections.EMPTY;
        criteria.setText("");
        criteria.setVisibility(GONE);
        adapter.notifyDataSetChanged();
    }

    @Override void dispose() {
        hidden();
        worker.shutdownNow();
    }

    private boolean active() {
        return host.visible(this) && host.connected() && session == host.history.session();
    }

    void connections(JSONObject response) {
        if (!active()) return;
        latest = array(response, "connections");
        filterConnections();
    }

    private void filterConnections() {
        if (latest == null) return;
        int ticket = ++revision;
        JSONArray items = latest;
        Filter requested = filter;
        TrafficConnections before = connections;
        worker.execute(() -> {
            TrafficConnections result = TrafficConnections.read(items, requested);
            boolean changed = !result.rows().equals(before.rows());
            host.runOnUiThread(() -> {
                if (ticket != revision || !active()) return;
                connections = result;
                int shown = result.rows().size();
                String count = (requested.equals(Filter.ALL) ? "" : shown + "/") + result.total();
                connectionCount.setText(host.getString(R.string.active_connections, count));
                String summary = (requested.network() + "  " + requested.search()).trim();
                if (shown == 0) summary += result.total() == 0 ? "  暂无活动连接" : "  没有匹配的连接";
                criteria.setVisibility(summary.isEmpty() ? GONE : VISIBLE);
                criteria.setText(summary.trim());
                if (changed) adapter.notifyDataSetChanged();
                if (savedPosition >= 0) {
                    list.setSelectionFromTop(Math.min(savedPosition, shown), savedOffset);
                    savedPosition = -1;
                }
                if (changed && inspecting != 0 && dialog != null) {
                    Flow flow = current(inspecting);
                    if (flow == null) dialog.dismiss();
                    else dialog.setMessage(flow.details());
                }
            });
        });
    }

    private void search() {
        if (!active()) return;
        LinearLayout form = column();
        form.setPadding(dp(20), dp(8), dp(20), 0);
        EditText query = input(filter.search(), "域名或 IP 地址", 255);
        query.setSaveEnabled(false);
        query.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        query.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        query.setImeOptions(EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING | EditorInfo.IME_ACTION_DONE);
        add(form, query, 0);
        RadioGroup networks = new RadioGroup(host);
        networks.setOrientation(LinearLayout.HORIZONTAL);
        for (String type : new String[]{"", "TCP", "UDP"}) {
            RadioButton option = new RadioButton(host);
            option.setText(type.isEmpty() ? "全部" : type);
            option.setTag(type);
            option.setMinimumHeight(dp(48));
            networks.addView(option, new RadioGroup.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1));
            if (type.equals(filter.network())) option.setChecked(true);
        }
        add(form, networks, 8);
        dialog = new AlertDialog.Builder(host).setTitle("筛选活动连接").setView(form)
                .setNegativeButton("取消", null)
                .setNeutralButton("重置", (d, which) -> {
                    if (d != dialog || !active()) return;
                    filter = Filter.ALL;
                    filterConnections();
                })
                .setPositiveButton("应用", (d, which) -> {
                    if (d != dialog || !active()) return;
                    View checked = networks.findViewById(networks.getCheckedRadioButtonId());
                    filter = new Filter(query.getText().toString().trim().toLowerCase(Locale.ROOT),
                            checked == null ? "" : (String) checked.getTag());
                    filterConnections();
                }).show();
        dialog.setOnDismissListener(d -> { if (d == dialog) dialog = null; });
    }

    private Flow current(long id) {
        for (Flow flow : connections.rows()) if (flow.id() == id) return flow;
        return null;
    }

    private void inspect(Flow flow) {
        if (!active()) return;
        inspecting = flow.id();
        dialog = new AlertDialog.Builder(host).setTitle("连接详情").setMessage(flow.details())
                .setNegativeButton("返回", null)
                .setPositiveButton("关闭此连接", (d, which) -> {
                    if (d != dialog || !active() || inspecting != flow.id() || current(flow.id()) == null) return;
                    host.run(request("close", "id", flow.id()), reply -> host.message("已请求关闭连接"));
                }).show();
        dialog.setOnDismissListener(d -> {
            if (d == dialog) {
                inspecting = 0;
                dialog = null;
            }
        });
    }

    private final class FlowAdapter extends BaseAdapter {
        @Override public int getCount() { return connections.rows().size(); }
        @Override public Flow getItem(int position) { return connections.rows().get(position); }
        @Override public long getItemId(int position) { return getItem(position).id(); }
        @Override public boolean hasStableIds() { return true; }

        @Override public View getView(int position, View recycled, ViewGroup parent) {
            LinearLayout row = (LinearLayout) recycled;
            if (row == null) {
                row = column();
                row.setPadding(0, dp(14), 0, dp(12));
                add(row, title("", 16), 0);
                add(row, label("", 14), 4);
            }
            Flow flow = getItem(position);
            row.setTag(flow.id());
            ((TextView) row.getChildAt(0)).setText(flow.destination());
            ((TextView) row.getChildAt(1)).setText(host.getString(R.string.flow_totals, flow.network(), flow.totals()));
            return row;
        }
    }
}
