package org.fastway.android;

import android.app.Activity;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.res.ColorStateList;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.os.Bundle;
import android.text.SpannableString;
import android.text.style.ForegroundColorSpan;
import android.text.style.RelativeSizeSpan;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.BaseAdapter;
import android.widget.Button;
import android.widget.CheckBox;
import android.widget.LinearLayout;
import android.widget.ListView;
import android.widget.RadioButton;
import android.widget.RadioGroup;
import android.widget.SearchView;
import android.widget.TextView;
import android.widget.Toast;

import java.text.Collator;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Set;
import java.util.concurrent.CompletableFuture;

import static android.view.ViewGroup.LayoutParams.MATCH_PARENT;
import static android.view.ViewGroup.LayoutParams.WRAP_CONTENT;
import static org.fastway.android.AppRouting.Mode;

public final class AppRoutingActivity extends Activity {
    private record App(String name, String label) {}

    private final BroadcastReceiver changes = new BroadcastReceiver() {
        @Override public void onReceive(Context context, Intent intent) { disconnected(); }
    };
    private final Set<String> selected = new HashSet<>();
    private final Apps adapter = new Apps();
    private Mode mode;
    private List<App> apps;
    private TextView explanation, status;
    private Button save;
    private SearchView search;

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        if (android.os.Build.VERSION.SDK_INT < 35) getWindow().setDecorFitsSystemWindows(false);
        if (saved == null) {
            AppRouting routing = AppRouting.load(this);
            mode = routing.mode();
            selected.addAll(routing.packages());
        } else {
            mode = Mode.valueOf(saved.getString("mode"));
            selected.addAll(saved.getStringArrayList("selected"));
        }

        Stage page = new Stage(this, dp(16), dp(8));
        LinearLayout bar = new LinearLayout(this);
        bar.setGravity(Gravity.CENTER_VERTICAL);
        TextView title = new TextView(this);
        title.setText("应用分流");
        title.setAccessibilityHeading(true);
        title.setTextSize(24);
        title.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        title.setTextColor(getColor(R.color.fw_text_primary));
        bar.addView(title, new LinearLayout.LayoutParams(0, WRAP_CONTENT, 1));
        Button cancel = action("取消", false);
        cancel.setOnClickListener(v -> finish());
        LinearLayout.LayoutParams spacing = new LinearLayout.LayoutParams(WRAP_CONTENT, WRAP_CONTENT);
        spacing.setMarginEnd(dp(8));
        bar.addView(cancel, spacing);
        save = action("保存", true);
        save.setOnClickListener(v -> {
            if (!disconnected()) return;
            new AppRouting(mode, Set.copyOf(selected)).save(this);
            finish();
        });
        bar.addView(save);
        page.addView(bar, MATCH_PARENT, WRAP_CONTENT);

        ListView list = new ListView(this);
        list.setItemsCanFocus(true);
        list.setDivider(null);
        LinearLayout header = new LinearLayout(this);
        header.setOrientation(LinearLayout.VERTICAL);
        RadioGroup modes = new RadioGroup(this);
        modes.setOrientation(RadioGroup.HORIZONTAL);
        for (Mode value : Mode.values()) {
            RadioButton button = new RadioButton(this);
            button.setId(View.generateViewId());
            button.setTag(value);
            button.setText(switch (value) {
                case ALL -> "全部";
                case INCLUDE -> "仅选中";
                case EXCLUDE -> "排除选中";
            });
            button.setMinHeight(dp(48));
            modes.addView(button, new RadioGroup.LayoutParams(0, WRAP_CONTENT, 1));
            if (value == mode) modes.check(button.getId());
        }
        modes.setOnCheckedChangeListener((group, id) -> {
            mode = (Mode) group.findViewById(id).getTag();
            update();
        });
        header.addView(modes);
        explanation = new TextView(this);
        explanation.setTextColor(getColor(R.color.fw_text_secondary));
        header.addView(explanation);
        search = new SearchView(this);
        search.setIconifiedByDefault(false);
        search.setQueryHint("搜索应用名称或包名");
        if (saved != null) search.setQuery(saved.getString("query"), false);
        search.setOnQueryTextListener(new SearchView.OnQueryTextListener() {
            @Override public boolean onQueryTextSubmit(String text) {
                search.clearFocus();
                return true;
            }
            @Override public boolean onQueryTextChange(String text) {
                update();
                return true;
            }
        });
        header.addView(search);
        status = new TextView(this);
        status.setPadding(0, dp(8), 0, dp(8));
        status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        header.addView(status);
        list.addHeaderView(header, null, false);
        list.setAdapter(adapter);
        page.addView(list, MATCH_PARENT, MATCH_PARENT);
        setContentView(page);
        update();

        Context context = getApplicationContext();
        CompletableFuture.supplyAsync(() -> installed(context)).whenCompleteAsync((result, error) -> {
            if (isFinishing() || isDestroyed()) return;
            apps = error == null ? result : List.of();
            update();
        }, getMainExecutor());
    }

    private static List<App> installed(Context context) {
        List<App> result = new ArrayList<>();
        AppRouting.launchers(context).forEach((name, app) -> {
            String label = app.activityInfo.applicationInfo.loadLabel(context.getPackageManager())
                    .toString().lines().findFirst().orElse(name);
            result.add(new App(name, label));
        });
        result.sort(Comparator.comparing(App::label, Collator.getInstance()));
        return result;
    }

    @Override protected void onSaveInstanceState(Bundle out) {
        super.onSaveInstanceState(out);
        out.putString("mode", mode.name());
        out.putStringArrayList("selected", new ArrayList<>(selected));
        out.putString("query", search.getQuery().toString());
    }

    @Override protected void onStart() {
        super.onStart();
        registerReceiver(changes, new IntentFilter(FastwayVpnService.CHANGED), RECEIVER_NOT_EXPORTED);
        disconnected();
    }

    @Override protected void onStop() {
        unregisterReceiver(changes);
        super.onStop();
    }

    private boolean disconnected() {
        var state = FastwayVpnService.state();
        if (state == FastwayVpnService.State.IDLE || state == FastwayVpnService.State.FAILED) return true;
        Toast.makeText(this, "请先断开 VPN 再编辑应用分流", Toast.LENGTH_LONG).show();
        finish();
        return false;
    }

    private void update() {
        explanation.setText(switch (mode) {
            case ALL -> "除 Fastway 外，所有应用都使用 VPN。";
            case INCLUDE -> "仅选中的应用使用 VPN。其他应用（含 Fastway）绕过 VPN，由系统联网。";
            case EXCLUDE -> "选中的应用和 Fastway 绕过 VPN，由系统联网。其余应用使用 VPN。";
        });
        boolean choosing = mode != Mode.ALL;
        search.setVisibility(choosing ? View.VISIBLE : View.GONE);
        status.setVisibility(choosing ? View.VISIBLE : View.GONE);
        adapter.visible.clear();
        Set<String> missing = new HashSet<>(selected);
        if (choosing && apps != null) {
            String query = search.getQuery().toString().strip().toLowerCase(Locale.ROOT);
            for (App app : apps) {
                missing.remove(app.name);
                if (app.label.toLowerCase(Locale.ROOT).contains(query)
                        || app.name.toLowerCase(Locale.ROOT).contains(query)) adapter.visible.add(app);
            }
            for (String name : missing) adapter.visible.add(0, new App(name, "应用不可用，请取消选择"));
            status.setTextColor(getColor(missing.isEmpty() ? R.color.fw_text_secondary : R.color.fw_status_error));
            String hint = apps.isEmpty() ? "未找到可启动的应用"
                    : !missing.isEmpty() ? "请移除不可用的应用"
                    : adapter.visible.isEmpty() ? "无匹配应用"
                    : selected.isEmpty() ? "请至少选择一个应用" : "仅列出可启动的应用";
            status.setText(getString(R.string.apps_selected, selected.size(), hint));
        } else {
            status.setText("正在读取应用…");
        }
        save.setEnabled(!choosing || (!selected.isEmpty() && missing.isEmpty()));
        save.setAlpha(save.isEnabled() ? 1f : .5f);
        adapter.notifyDataSetChanged();
    }

    private Button action(String text, boolean primary) {
        Button button = new Button(this);
        button.setText(text);
        button.setTextSize(16);
        button.setTextColor(getColor(primary ? R.color.fw_text_on_accent : R.color.fw_accent));
        GradientDrawable fill = new GradientDrawable();
        fill.setCornerRadius(dp(12));
        fill.setColor(getColor(primary ? R.color.fw_accent_fill : R.color.fw_selection));
        button.setBackground(new RippleDrawable(ColorStateList.valueOf(0x26000000), fill, null));
        button.setStateListAnimator(null);
        button.setMinimumHeight(dp(48));
        button.setPadding(dp(12), dp(8), dp(12), dp(8));
        return button;
    }

    private int dp(int value) { return Math.round(value * getResources().getDisplayMetrics().density); }

    private final class Apps extends BaseAdapter {
        final List<App> visible = new ArrayList<>();
        @Override public int getCount() { return visible.size(); }
        @Override public App getItem(int position) { return visible.get(position); }
        @Override public long getItemId(int position) { return position; }

        @Override public View getView(int position, View recycled, ViewGroup parent) {
            App app = getItem(position);
            CheckBox row = recycled == null ? new CheckBox(AppRoutingActivity.this) : (CheckBox) recycled;
            row.setMinHeight(dp(60));
            row.setPadding(dp(8), dp(6), 0, dp(6));
            row.setTextSize(16);
            row.setTextColor(getColor(R.color.fw_text_primary));
            SpannableString text = new SpannableString(app.label + "\n" + app.name);
            int start = app.label.length() + 1;
            text.setSpan(new RelativeSizeSpan(.8f), start, text.length(), 0);
            text.setSpan(new ForegroundColorSpan(getColor(R.color.fw_text_secondary)), start, text.length(), 0);
            row.setText(text);
            row.setChecked(selected.contains(app.name));
            row.setOnClickListener(v -> {
                if (row.isChecked()) selected.add(app.name);
                else selected.remove(app.name);
                update();
            });
            return row;
        }
    }
}
