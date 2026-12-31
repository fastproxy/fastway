package org.fastway.android;

import android.content.res.ColorStateList;
import android.view.Gravity;
import android.view.View;
import android.view.inputmethod.InputMethodManager;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;

import java.util.EnumMap;

import static android.view.View.GONE;
import static android.view.View.VISIBLE;
import static android.view.ViewGroup.LayoutParams.MATCH_PARENT;
import static android.view.ViewGroup.LayoutParams.WRAP_CONTENT;

final class Navigation extends Ui<MainActivity> {
    enum Screen {
        OVERVIEW("概览", R.drawable.ic_gauge),
        TRAFFIC("流量", R.drawable.ic_traffic),
        NODES("节点", R.drawable.ic_nodes),
        RULES("规则", R.drawable.ic_rules),
        PRIVATE("私人", R.drawable.ic_private_gateway),
        SETTINGS("设置", R.drawable.ic_settings);

        final String label;
        final int icon;

        Screen(String label, int icon) {
            this.label = label;
            this.icon = icon;
        }
    }

    private final EnumMap<Screen, Button> tabs = new EnumMap<>(Screen.class);
    private final TextView heading = title("", 25);
    private final TextView notice = label("", 14);
    private final FrameLayout content = new FrameLayout(host);
    private final ProgressBar progress = new ProgressBar(host);
    private final Button settings;

    Navigation(MainActivity host) {
        super(host);
        Stage stage = new Stage(host);
        LinearLayout bar = row();
        bar.setPadding(dp(20), dp(4), dp(10), dp(4));
        heading.setAccessibilityHeading(true);
        bar.addView(heading, flexible());
        progress.setVisibility(GONE);
        bar.addView(progress, dp(23), dp(23));
        settings = button("设置", false, v -> host.settings());
        settings.setCompoundDrawablesRelativeWithIntrinsicBounds(R.drawable.ic_settings, 0, 0, 0);
        settings.setCompoundDrawableTintList(ColorStateList.valueOf(host.getColor(R.color.fw_accent)));
        settings.setCompoundDrawablePadding(dp(5));
        settings.setBackground(null);
        bar.addView(settings);
        add(stage, bar, 0);
        notice.setVisibility(GONE);
        notice.setPadding(dp(20), dp(6), dp(20), dp(10));
        notice.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        notice.setTextColor(host.getColor(R.color.fw_status_processing));
        notice.setOnClickListener(v -> message(""));
        add(stage, notice, 0);
        stage.addView(content, new LinearLayout.LayoutParams(MATCH_PARENT, 0, 1));

        View separator = new View(host);
        separator.setBackgroundColor(host.getColor(R.color.fw_separator));
        stage.addView(separator, MATCH_PARENT, dp(1));
        LinearLayout nav = row();
        nav.setBackgroundColor(host.getColor(R.color.fw_stage_tile));
        nav.setPadding(dp(6), dp(4), dp(6), dp(5));
        for (Screen screen : Screen.values()) {
            if (screen == Screen.SETTINGS) continue;
            Button action = button(screen.label, false, v -> host.show(screen));
            action.setPadding(dp(2), dp(6), dp(2), dp(4));
            action.setGravity(Gravity.CENTER);
            action.setTextSize(12);
            action.setCompoundDrawablePadding(dp(3));
            action.setCompoundDrawablesWithIntrinsicBounds(0, screen.icon, 0, 0);
            nav.addView(action, flexible());
            tabs.put(screen, action);
        }
        add(stage, nav, 0);
        host.setContentView(stage);
    }

    void show(Screen screen, View view) {
        if (content.getChildCount() != 0) {
            host.getSystemService(InputMethodManager.class).hideSoftInputFromWindow(content.getWindowToken(), 0);
            content.removeAllViews();
        }
        heading.setText(screen == Screen.PRIVATE ? "私人网关" : screen.label);
        settings.setVisibility(screen == Screen.SETTINGS ? GONE : VISIBLE);
        for (var entry : tabs.entrySet()) {
            boolean current = entry.getKey() == screen;
            int color = host.getColor(current ? R.color.fw_accent : R.color.fw_text_secondary);
            Button tab = entry.getValue();
            tab.setSelected(current);
            tab.setTextColor(color);
            tab.setCompoundDrawableTintList(ColorStateList.valueOf(color));
            tab.setBackground(current ? box(R.color.fw_selection, 12) : null);
        }
        content.addView(view, MATCH_PARENT, MATCH_PARENT);
    }

    void loading(boolean loading) { progress.setVisibility(loading ? VISIBLE : GONE); }

    void message(String copy) {
        notice.setText(copy);
        notice.setVisibility(copy.isEmpty() ? GONE : VISIBLE);
    }
}
