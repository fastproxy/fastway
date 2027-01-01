package org.fastway.android;

import android.app.Activity;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.ResolveInfo;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.text.Editable;
import android.text.TextUtils;
import android.text.TextWatcher;
import android.util.LruCache;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.inputmethod.EditorInfo;
import android.widget.BaseAdapter;
import android.widget.Button;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.LinearLayout.LayoutParams;
import android.widget.ListView;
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
    private record App(String name, String label, ResolveInfo launcher, String keywords) {
        App(String name, String label, ResolveInfo launcher) {
            this(name, label, launcher, (label + "\n" + name).toLowerCase(Locale.ROOT));
        }
    }

    private final BroadcastReceiver changes = new BroadcastReceiver() {
        @Override public void onReceive(Context context, Intent intent) { disconnected(); }
    };
    private final Ui<AppRoutingActivity> ui = new Ui<>(this);
    private final Set<String> selected = new HashSet<>();
    private final Set<String> missing = new HashSet<>();
    private final Apps adapter = new Apps();
    private final Button[] modes = new Button[Mode.values().length];
    private final HandlerThread worker = new HandlerThread("App icons", android.os.Process.THREAD_PRIORITY_BACKGROUND);
    private final LruCache<String, Bitmap> icons = new LruCache<>(48);
    private Handler loader;
    private Mode mode;
    private List<App> apps;
    private boolean loadFailed;
    private TextView heading, explanation, count, status, empty;
    private LinearLayout segments;
    private Button save;
    private EditText search;
    private ListView list;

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

        Stage page = new Stage(this, ui.dp(16), ui.dp(8));
        var screen = getResources().getConfiguration();
        boolean split = screen.screenWidthDp >= 600 && screen.screenHeightDp < 500;
        LinearLayout results = ui.column();
        if (split) {
            page.setOrientation(LinearLayout.HORIZONTAL);
            page.addView(ui.scroll(controls()), new LayoutParams(0, MATCH_PARENT, 1));
            results.setPadding(ui.dp(16), 0, 0, 0);
            page.addView(results, new LayoutParams(0, MATCH_PARENT, 1.25f));
        } else {
            ui.add(page, controls(), 0);
            page.addView(results, new LayoutParams(MATCH_PARENT, 0, 1));
        }
        ui.add(results, searchBar(), split ? 0 : 14);
        LinearLayout summary = ui.row();
        count = ui.title("", 14);
        status = ui.label("", 14);
        status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        summary.addView(count, ui.flexible());
        summary.addView(status);
        summary.setPadding(ui.dp(4), ui.dp(12), ui.dp(4), 0);
        ui.add(results, summary, 0);
        results.setOnApplyWindowInsetsListener((view, insets) -> {
            boolean typing = insets.isVisible(WindowInsets.Type.ime());
            int room = getWindowManager().getCurrentWindowMetrics().getBounds().height()
                    - page.getPaddingTop() - page.getPaddingBottom();
            boolean compact = typing && !split && room < ui.dp(380);
            segments.setVisibility(compact ? View.GONE : View.VISIBLE);
            heading.setText(compact ? modes[mode.ordinal()].getText() : "应用分流");
            explanation.setVisibility(compact || (split && typing) ? View.GONE : View.VISIBLE);
            summary.setVisibility(typing && room < ui.dp(split ? 175 : 235) ? View.GONE : View.VISIBLE);
            return insets;
        });
        empty = ui.label("", 15);
        empty.setGravity(Gravity.CENTER);
        list = new ListView(this);
        list.setBackground(ui.box(R.color.fw_stage_tile, 16));
        list.setClipToOutline(true);
        list.setDivider(null);
        list.setEmptyView(empty);
        list.setAdapter(adapter);
        list.setOnItemClickListener((parent, view, position, id) -> {
            Row row = (Row) view;
            App app = row.app;
            if (mode == Mode.ALL || position >= adapter.getCount() || app != adapter.getItem(position)) return;
            if (!selected.remove(app.name)) selected.add(app.name);
            if (missing.remove(app.name)) filter();
            else {
                row.showSelection();
                updateStatus();
            }
        });
        ui.add(results, list, 8);
        results.addView(empty, new LayoutParams(MATCH_PARENT, 0, 1));
        setContentView(page);
        showMode(mode);

        worker.start();
        loader = new Handler(worker.getLooper());
        Context context = getApplicationContext();
        CompletableFuture.supplyAsync(() -> installed(context), loader::post).whenCompleteAsync((result, error) -> {
            if (isFinishing() || isDestroyed()) return;
            loadFailed = error != null;
            apps = loadFailed ? List.of() : result;
            missing.addAll(selected);
            for (App app : apps) missing.remove(app.name);
            filter();
        }, getMainExecutor());
    }

    private LinearLayout controls() {
        LinearLayout panel = ui.column(), bar = ui.row();
        heading = ui.title("应用分流", 24);
        heading.setAccessibilityHeading(true);
        bar.addView(heading, ui.flexible());
        Button cancel = ui.button("取消", false, v -> finish());
        cancel.setBackground(null);
        cancel.setMinimumWidth(0);
        cancel.setTextColor(getColor(R.color.fw_text_secondary));
        LayoutParams spacing = new LayoutParams(WRAP_CONTENT, WRAP_CONTENT);
        spacing.setMarginEnd(ui.dp(6));
        bar.addView(cancel, spacing);
        save = ui.button("保存", true, v -> {
            if (!disconnected()) return;
            new AppRouting(mode, Set.copyOf(selected)).save(this);
            finish();
        });
        save.setMinimumWidth(ui.dp(72));
        bar.addView(save);
        ui.add(panel, bar, 0);
        segments = ui.row();
        segments.setBackground(ui.box(R.color.fw_separator, 14));
        int inset = ui.dp(3);
        segments.setPadding(inset, inset, inset, inset);
        for (Mode value : Mode.values()) {
            Button button = ui.button(switch (value) {
                case ALL -> "全部应用";
                case INCLUDE -> "仅选中";
                case EXCLUDE -> "排除选中";
            }, false, v -> showMode(value));
            button.setTextSize(15);
            button.setPadding(inset, 0, inset, 0);
            modes[value.ordinal()] = button;
            segments.addView(button, ui.flexible());
        }
        ui.add(panel, segments, 14);
        explanation = ui.label("", 14);
        ui.add(panel, explanation, 10);
        return panel;
    }

    private LinearLayout searchBar() {
        LinearLayout bar = ui.row();
        GradientDrawable border = ui.box(R.color.fw_stage_tile, 14);
        bar.setBackground(border);
        search = ui.input("", "搜索应用名称或包名", 256);
        search.setId(android.R.id.input);
        search.setContentDescription(null);
        search.setCompoundDrawablesRelativeWithIntrinsicBounds(R.drawable.ic_search, 0, 0, 0);
        search.setCompoundDrawablePadding(ui.dp(10));
        search.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        search.setTextSize(16);
        search.setHintTextColor(getColor(R.color.fw_text_secondary));
        search.setBackground(null);
        search.setPaddingRelative(ui.dp(12), 0, 0, 0);
        search.setImeOptions(EditorInfo.IME_ACTION_SEARCH | EditorInfo.IME_FLAG_NO_FULLSCREEN);
        search.setOnEditorActionListener((v, action, event) -> {
            getWindow().getInsetsController().hide(WindowInsets.Type.ime());
            return true;
        });
        search.setOnFocusChangeListener((v, focused) -> border.setStroke(ui.dp(1),
                getColor(focused ? R.color.fw_accent : R.color.fw_separator)));
        bar.addView(search, ui.flexible());
        ImageView clear = ui.icon(R.drawable.ic_clear);
        clear.setContentDescription("清除搜索");
        clear.setScaleType(ImageView.ScaleType.CENTER);
        clear.setVisibility(View.GONE);
        clear.setOnClickListener(v -> {
            search.getText().clear();
            search.requestFocus();
            getWindow().getInsetsController().show(WindowInsets.Type.ime());
        });
        bar.addView(clear, ui.dp(48), ui.dp(48));
        search.addTextChangedListener(new TextWatcher() {
            @Override public void beforeTextChanged(CharSequence s, int start, int count, int after) {}
            @Override public void onTextChanged(CharSequence s, int start, int before, int count) {}
            @Override public void afterTextChanged(Editable text) {
                clear.setVisibility(text.length() == 0 ? View.GONE : View.VISIBLE);
                filter();
                list.setSelection(0);
            }
        });
        return bar;
    }

    private static List<App> installed(Context context) {
        List<App> result = new ArrayList<>();
        AppRouting.launchers(context).forEach((name, app) -> {
            String label = app.activityInfo.applicationInfo.loadLabel(context.getPackageManager())
                    .toString().lines().findFirst().orElse(name);
            result.add(new App(name, label, app));
        });
        result.sort(Comparator.comparing(App::label, Collator.getInstance()));
        return result;
    }

    @Override protected void onSaveInstanceState(Bundle out) {
        super.onSaveInstanceState(out);
        out.putString("mode", mode.name());
        out.putStringArrayList("selected", new ArrayList<>(selected));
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

    @Override protected void onDestroy() {
        worker.quit();
        super.onDestroy();
    }

    private boolean disconnected() {
        var state = FastwayVpnService.state();
        if (state == FastwayVpnService.State.IDLE || state == FastwayVpnService.State.FAILED) return true;
        Toast.makeText(this, "请先断开 VPN 再编辑应用分流", Toast.LENGTH_LONG).show();
        finish();
        return false;
    }

    private void showMode(Mode value) {
        mode = value;
        for (Mode option : Mode.values()) {
            Button button = modes[option.ordinal()];
            boolean active = option == mode;
            button.setSelected(active);
            button.setBackground(active ? ui.box(R.color.fw_stage_tile, 11) : null);
            button.setTextColor(getColor(active ? R.color.fw_accent : R.color.fw_text_secondary));
        }
        explanation.setText(switch (mode) {
            case ALL -> "除 Fastway 外，所有应用都使用 VPN。";
            case INCLUDE -> "仅选中的应用使用 VPN，其余应用绕过 VPN。";
            case EXCLUDE -> "选中的应用和 Fastway 绕过 VPN，其余使用 VPN。";
        });
        filter();
    }

    private void filter() {
        String query = search.getText().toString().strip().toLowerCase(Locale.ROOT);
        adapter.visible.clear();
        if (apps != null && !loadFailed) {
            if (mode != Mode.ALL) {
                for (String name : missing) {
                    App app = new App(name, "应用不可用，请取消选择", null);
                    if (app.keywords.contains(query)) adapter.visible.add(app);
                }
            }
            for (App app : apps) if (app.keywords.contains(query)) adapter.visible.add(app);
        }
        adapter.notifyDataSetChanged();
        count.setText(query.isEmpty() ? "可启动应用  ·  " + (apps == null ? 0 : apps.size())
                : "匹配应用  ·  " + adapter.getCount());
        empty.setText(apps == null ? "正在读取应用…" : loadFailed ? "无法读取应用，请重新打开"
                : apps.isEmpty() ? "未找到可启动的应用" : "无匹配应用");
        updateStatus();
    }

    private void updateStatus() {
        boolean choosing = mode != Mode.ALL;
        boolean invalid = choosing && !missing.isEmpty() && !loadFailed;
        Ui.enable(save, !choosing || (apps != null && !loadFailed && !invalid && !selected.isEmpty()));
        status.setTextColor(getColor(invalid ? R.color.fw_status_error :
                choosing && !selected.isEmpty() ? R.color.fw_accent : R.color.fw_text_secondary));
        if (invalid) status.setText(search.length() == 0 ? "请移除不可用的应用" : "清空搜索，查看不可用项");
        else if (!choosing) status.setText("仅预览");
        else status.setText(selected.isEmpty() ? "请至少选择一项" : getString(R.string.apps_selected, selected.size()));
    }

    private Bitmap loadIcon(ResolveInfo launcher) {
        int size = ui.dp(40);
        Bitmap bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
        try {
            Drawable drawable = launcher.loadIcon(getPackageManager());
            drawable.setBounds(0, 0, size, size);
            drawable.draw(new Canvas(bitmap));
            return bitmap;
        } catch (RuntimeException unavailable) {
            return null;
        }
    }

    private final class Apps extends BaseAdapter {
        final List<App> visible = new ArrayList<>();
        @Override public int getCount() { return visible.size(); }
        @Override public App getItem(int position) { return visible.get(position); }
        @Override public long getItemId(int position) { return position; }
        @Override public boolean areAllItemsEnabled() { return false; }
        @Override public boolean isEnabled(int position) { return mode != Mode.ALL; }

        @Override public View getView(int position, View recycled, ViewGroup parent) {
            Row row = recycled == null ? new Row() : (Row) recycled;
            row.bind(getItem(position));
            return row;
        }
    }

    private final class Row extends LinearLayout {
        private final TextView title = ui.title("", 16), detail = ui.label("", 13);
        private final ImageView icon = new ImageView(getContext());
        private final CheckBox check = new CheckBox(getContext());
        private App app;
        private Runnable pending;

        Row() {
            super(AppRoutingActivity.this);
            setGravity(Gravity.CENTER_VERTICAL);
            setPadding(ui.dp(14), ui.dp(10), ui.dp(12), ui.dp(10));
            setMinimumHeight(ui.dp(68));
            addView(icon, ui.dp(40), ui.dp(40));
            LinearLayout text = ui.column();
            text.setPadding(ui.dp(12), 0, ui.dp(8), 0);
            for (TextView line : new TextView[]{title, detail}) {
                line.setSingleLine();
                line.setEllipsize(line == detail ? TextUtils.TruncateAt.MIDDLE : TextUtils.TruncateAt.END);
                line.setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
            }
            ui.add(text, title, 0);
            ui.add(text, detail, 2);
            addView(text, ui.flexible());
            check.setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
            check.setFocusable(false);
            check.setClickable(false);
            addView(check);
        }

        @Override public void onInitializeAccessibilityNodeInfo(AccessibilityNodeInfo info) {
            super.onInitializeAccessibilityNodeInfo(info);
            if (mode != Mode.ALL) {
                info.setClassName(CheckBox.class.getName());
                info.setCheckable(true);
                info.setChecked(check.isChecked());
            }
        }

        void showSelection() {
            boolean checked = mode != Mode.ALL && selected.contains(app.name);
            check.setVisibility(mode == Mode.ALL ? GONE : VISIBLE);
            check.setChecked(checked);
            check.jumpDrawablesToCurrentState();
            setBackgroundColor(checked ? getColor(R.color.fw_selection) : 0);
        }

        void bind(App item) {
            if (app != item) {
                app = item;
                title.setText(item.label);
                detail.setText(item.name);
                setContentDescription(item.label + "，" + item.name);
                if (pending != null) loader.removeCallbacks(pending);
                Bitmap cached = icons.get(item.name);
                if (item.launcher == null) icon.setImageResource(android.R.drawable.ic_dialog_alert);
                else if (cached != null) icon.setImageBitmap(cached);
                else {
                    icon.setImageDrawable(null);
                    pending = () -> {
                        Bitmap image = loadIcon(item.launcher);
                        runOnUiThread(() -> {
                            if (isDestroyed()) return;
                            if (image != null) icons.put(item.name, image);
                            if (app != item) return;
                            if (image == null) icon.setImageResource(android.R.drawable.sym_def_app_icon);
                            else icon.setImageBitmap(image);
                        });
                    };
                    loader.post(pending);
                }
            }
            showSelection();
        }
    }
}
