package org.fastway.android;

import android.app.Activity;
import android.content.res.ColorStateList;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.graphics.drawable.StateListDrawable;
import android.text.Editable;
import android.text.InputFilter;
import android.text.TextWatcher;
import android.view.Gravity;
import android.view.View;
import android.view.WindowInsets;
import android.view.inputmethod.EditorInfo;
import android.widget.Button;
import android.widget.EditText;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.LinearLayout.LayoutParams;
import android.widget.ScrollView;
import android.widget.TextView;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.util.Locale;

import static android.view.ViewGroup.LayoutParams.MATCH_PARENT;
import static android.view.ViewGroup.LayoutParams.WRAP_CONTENT;

class Ui<T extends Activity> {
    final T host;

    Ui(T host) { this.host = host; }

    static void enable(View item, boolean enabled) {
        item.setEnabled(enabled);
        item.setAlpha(enabled ? 1 : .55f);
    }

    static void display(TextView view, String value) {
        if (!value.contentEquals(view.getText())) view.setText(value);
    }

    int dp(int value) { return Math.round(value * host.getResources().getDisplayMetrics().density); }

    LayoutParams flexible() { return new LayoutParams(0, WRAP_CONTENT, 1); }

    void add(LinearLayout parent, View view, int top) { add(parent, view, top, MATCH_PARENT); }

    void add(LinearLayout parent, View view, int top, int width) {
        LayoutParams params = new LayoutParams(width, WRAP_CONTENT);
        params.topMargin = dp(top);
        parent.addView(view, params);
    }

    LinearLayout column() {
        LinearLayout column = new LinearLayout(host);
        column.setOrientation(LinearLayout.VERTICAL);
        return column;
    }

    LinearLayout row() {
        LinearLayout row = new LinearLayout(host);
        row.setGravity(Gravity.CENTER_VERTICAL);
        return row;
    }

    LinearLayout tile(String caption) {
        LinearLayout tile = column();
        tile.setBackground(box(R.color.fw_stage_tile, 16));
        int pad = dp(14);
        tile.setPadding(pad, pad, pad, pad);
        if (caption != null) {
            TextView heading = title(caption, 16);
            heading.setAccessibilityHeading(true);
            add(tile, heading, 0);
        }
        return tile;
    }

    GradientDrawable box(int color, int radius) {
        GradientDrawable box = new GradientDrawable();
        box.setColor(host.getColor(color));
        box.setCornerRadius(dp(radius));
        return box;
    }

    ImageView icon(int id) {
        ImageView icon = new ImageView(host);
        icon.setImageResource(id);
        return icon;
    }

    TextView label(String text, int size) {
        TextView label = new TextView(host);
        label.setText(text);
        label.setTextSize(size);
        label.setTextColor(host.getColor(R.color.fw_text_secondary));
        return label;
    }

    TextView title(String text, int size) {
        TextView title = label(text, size);
        title.setTextColor(host.getColor(R.color.fw_text_primary));
        title.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        return title;
    }

    ScrollView emptyState(int symbol, String heading, TextView detail, View.OnClickListener back) {
        LinearLayout panel = column();
        panel.setGravity(Gravity.CENTER);
        panel.setPadding(0, dp(32), 0, dp(32));
        panel.addView(icon(symbol), dp(40), dp(40));
        add(panel, title(heading, 20), 12, WRAP_CONTENT);
        detail.setGravity(Gravity.CENTER);
        add(panel, detail, 6);
        add(panel, button("返回概览", false, back), 18, WRAP_CONTENT);
        return scroll(panel);
    }

    private Button action(String text, View.OnClickListener listener) {
        Button button = new Button(host);
        button.setAllCaps(false);
        button.setText(text);
        button.setTextSize(15);
        button.setStateListAnimator(null);
        button.setPadding(dp(12), dp(8), dp(12), dp(8));
        button.setMinWidth(dp(48));
        button.setMinimumWidth(dp(48));
        button.setMinimumHeight(dp(48));
        button.setOnClickListener(listener);
        return button;
    }

    Button button(String text, boolean primary, View.OnClickListener listener) {
        Button button = action(text, listener);
        style(button, primary);
        return button;
    }

    void style(Button button, boolean primary) {
        button.setTextColor(host.getColor(primary ? R.color.fw_text_on_accent : R.color.fw_text_primary));
        button.setBackground(new RippleDrawable(ColorStateList.valueOf(host.getColor(R.color.fw_ripple)),
                box(primary ? R.color.fw_accent_fill : R.color.fw_secondary_fill, 12), null));
    }

    RippleDrawable feedback(int radius) {
        return new RippleDrawable(ColorStateList.valueOf(host.getColor(R.color.fw_ripple)), null,
                box(R.color.fw_stage_tile, radius));
    }

    LinearLayout segments() {
        LinearLayout row = row();
        row.setBackground(box(R.color.fw_secondary_fill, 14));
        int inset = dp(3);
        row.setPadding(inset, inset, inset, inset);
        return row;
    }

    Button choice(String label, boolean tab, View.OnClickListener listener) {
        Button button = action(label, listener);
        int[] selected = {android.R.attr.state_selected};
        ColorStateList colors = new ColorStateList(new int[][]{selected, {}},
                new int[]{host.getColor(R.color.fw_accent), host.getColor(R.color.fw_text_secondary)});
        StateListDrawable background = new StateListDrawable();
        background.addState(selected, box(tab ? R.color.fw_selection : R.color.fw_stage_tile, 11));
        background.addState(new int[0], box(android.R.color.transparent, 11));
        button.setBackground(background);
        button.setForeground(feedback(11));
        button.setTextColor(colors);
        button.setCompoundDrawableTintList(colors);
        button.setPadding(dp(4), dp(6), dp(4), dp(6));
        return button;
    }

    EditText input(String value, String hint, int max) {
        EditText input = new EditText(host);
        input.setHint(hint);
        input.setContentDescription(hint);
        input.setText(value);
        input.setSingleLine();
        input.setFilters(new InputFilter[]{new InputFilter.LengthFilter(max)});
        input.setTextColor(host.getColor(R.color.fw_text_primary));
        input.setHintTextColor(host.getColor(R.color.fw_text_secondary));
        input.setTextSize(16);
        input.setBackgroundTintList(new ColorStateList(new int[][]{{android.R.attr.state_focused}, {}},
                new int[]{host.getColor(R.color.fw_accent), host.getColor(R.color.fw_control)}));
        input.setMinimumHeight(dp(48));
        return input;
    }

    LinearLayout searchBar(EditText search, Runnable changed) {
        LinearLayout bar = row();
        GradientDrawable border = box(R.color.fw_stage_tile, 14);
        border.setStroke(dp(1), host.getColor(R.color.fw_separator));
        bar.setBackground(border);
        search.setContentDescription(null);
        search.setCompoundDrawablesRelativeWithIntrinsicBounds(R.drawable.ic_search, 0, 0, 0);
        search.setCompoundDrawablePadding(dp(10));
        search.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        search.setBackgroundTintList(null);
        search.setBackground(null);
        search.setPaddingRelative(dp(12), 0, 0, 0);
        search.setImeOptions(EditorInfo.IME_ACTION_SEARCH | EditorInfo.IME_FLAG_NO_FULLSCREEN
                | EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
        search.setOnEditorActionListener((v, action, event) -> {
            host.getWindow().getInsetsController().hide(WindowInsets.Type.ime());
            return true;
        });
        search.setOnFocusChangeListener((v, focused) -> border.setStroke(dp(1),
                host.getColor(focused ? R.color.fw_accent : R.color.fw_separator)));
        bar.addView(search, flexible());
        ImageView clear = icon(R.drawable.ic_clear);
        clear.setContentDescription("清除搜索");
        clear.setScaleType(ImageView.ScaleType.CENTER);
        clear.setVisibility(View.GONE);
        clear.setBackground(feedback(12));
        clear.setFocusable(true);
        clear.setOnClickListener(v -> {
            search.getText().clear();
            search.requestFocus();
            host.getWindow().getInsetsController().show(WindowInsets.Type.ime());
        });
        bar.addView(clear, dp(48), dp(48));
        search.addTextChangedListener(new TextWatcher() {
            @Override public void beforeTextChanged(CharSequence s, int start, int count, int after) {}
            @Override public void onTextChanged(CharSequence s, int start, int before, int count) {}
            @Override public void afterTextChanged(Editable text) {
                clear.setVisibility(text.length() == 0 ? View.GONE : View.VISIBLE);
                changed.run();
            }
        });
        return bar;
    }

    ScrollView scroll(View child) {
        ScrollView scroll = new ScrollView(host);
        scroll.setFillViewport(true);
        scroll.addView(child);
        return scroll;
    }

    static JSONObject request(String operation, Object... fields) {
        if (fields.length % 2 != 0) throw new IllegalArgumentException("Unpaired JSON key");
        try {
            JSONObject result = new JSONObject().put("op", operation);
            for (int i = 0; i < fields.length; i += 2) result.put((String) fields[i], fields[i + 1]);
            return result;
        } catch (JSONException failure) {
            throw new IllegalArgumentException(failure);
        }
    }

    static String text(JSONObject object, String key) {
        return object == null || object.isNull(key) ? "" : object.optString(key);
    }

    static JSONArray array(JSONObject object, String key) {
        JSONArray value = object == null ? null : object.optJSONArray(key);
        return value == null ? new JSONArray() : value;
    }

    static String bytes(long count) {
        if (count < 0) return "—";
        if (count < 1000) return count + " B";
        if (count < 999500) return String.format(Locale.ROOT, "%.1f KB", count / 1e3);
        if (count < 999500000) return String.format(Locale.ROOT, "%.1f MB", count / 1e6);
        if (count < 999500000000L) return String.format(Locale.ROOT, "%.2f GB", count / 1e9);
        return String.format(Locale.ROOT, "%.2f TB", count / 1e12);
    }

    static String rate(float value) {
        if (value < 0) return "—";
        if (value > 0 && value < 1000) return Math.max(1, Math.round(value)) + " B/s";
        if (value < 999500) return Math.round(value / 1000) + " KB/s";
        if (value < 999500000) return String.format(Locale.ROOT, "%.2f MB/s", value / 1e6);
        return String.format(Locale.ROOT, "%.2f GB/s", value / 1e9);
    }
}
