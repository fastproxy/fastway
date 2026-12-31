package org.fastway.android;

import android.app.Activity;
import android.content.res.ColorStateList;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.text.InputFilter;
import android.view.Gravity;
import android.view.View;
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
        int pad = dp(16);
        tile.setPadding(pad, pad, pad, pad);
        if (caption != null) add(tile, label(caption, 14), 0);
        return tile;
    }

    GradientDrawable box(int color, int radius) {
        GradientDrawable box = new GradientDrawable();
        box.setColor(host.getColor(color));
        box.setCornerRadius(dp(radius));
        if (color == R.color.fw_stage_tile) box.setStroke(dp(1), host.getColor(R.color.fw_separator));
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

    RippleDrawable buttonBackground(boolean primary) {
        return new RippleDrawable(ColorStateList.valueOf(0x26000000),
                box(primary ? R.color.fw_accent_fill : R.color.fw_selection, 12), null);
    }

    Button button(String text, boolean primary, View.OnClickListener listener) {
        Button button = new Button(host);
        button.setAllCaps(false);
        button.setText(text);
        button.setTextSize(16);
        button.setTextColor(host.getColor(primary ? R.color.fw_text_on_accent : R.color.fw_accent));
        button.setBackground(buttonBackground(primary));
        button.setStateListAnimator(null);
        button.setPadding(dp(12), dp(8), dp(12), dp(8));
        button.setMinWidth(0);
        button.setMinimumHeight(dp(48));
        button.setOnClickListener(listener);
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
        input.setBackgroundTintList(ColorStateList.valueOf(host.getColor(R.color.fw_control)));
        input.setMinimumHeight(dp(48));
        return input;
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
