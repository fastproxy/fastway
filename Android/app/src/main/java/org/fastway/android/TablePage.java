package org.fastway.android;

import android.app.AlertDialog;
import android.content.ClipData;
import android.content.ClipDescription;
import android.content.ClipboardManager;
import android.os.PersistableBundle;
import android.text.Editable;
import android.text.TextUtils;
import android.text.TextWatcher;
import android.view.View;
import android.view.ViewGroup;
import android.widget.BaseAdapter;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ListView;
import android.widget.TextView;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.List;
import java.util.Locale;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import java.util.function.Consumer;
import java.util.function.Supplier;

abstract class TablePage<T> extends Page {
    private final LinearLayout root = column();
    private final LinearLayout toolbar = row();
    private final LinearLayout unavailable = tile(null);
    private final TextView reason = label("", 15);
    private final ListView list = new ListView(host);
    private final RowAdapter adapter = new RowAdapter();
    final LinearLayout header = tile(null);
    final TextView summary = label("", 14);
    final EditText search;
    final Button action;
    List<T> rows = List.of();
    boolean pending;
    private boolean scrollToStart;
    private AlertDialog dialog;

    private final ThreadPoolExecutor worker = new ThreadPoolExecutor(0, 1, 5, TimeUnit.SECONDS,
            new ArrayBlockingQueue<>(1), new ThreadPoolExecutor.DiscardOldestPolicy());
    private int generation;

    TablePage(MainActivity host, String hint, String actionTitle) {
        super(host);
        int pad = dp(20);
        root.setPadding(pad, dp(8), pad, 0);
        search = input("", hint, 256);
        search.setSaveEnabled(false);
        search.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS);
        search.addTextChangedListener(new TextWatcher() {
            @Override public void beforeTextChanged(CharSequence s, int start, int count, int after) {}
            @Override public void onTextChanged(CharSequence s, int start, int before, int count) {}
            @Override public void afterTextChanged(Editable s) { filterChanged(); }
        });
        LinearLayout.LayoutParams params = flexible();
        params.setMarginEnd(dp(8));
        toolbar.addView(search, params);
        action = button(actionTitle, false, v -> onAction());
        toolbar.addView(action, ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        add(root, toolbar, 0);
        list.setDivider(null);
        list.setDividerHeight(dp(8));
        list.setItemsCanFocus(true);
        list.addHeaderView(header, null, false);
        list.setAdapter(adapter);
        list.setOnItemClickListener((parent, view, position, id) -> {
            int index = position - list.getHeaderViewsCount();
            if (pending || index < 0 || index >= rows.size()) return;
            Cell cell = (Cell) view.getTag();
            if (cell.title.getTag() == rows.get(index)) tapped(rows.get(index));
        });
        add(root, list, 8);
        add(unavailable, reason, 0);
        add(unavailable, button("返回概览", true, v -> host.overview()), 12);
        add(root, unavailable, 0);
        unavailable.setVisibility(View.GONE);
    }

    @Override final View view() { return root; }

    final boolean available(JSONObject status, String subject) {
        boolean show = !host.privateMode() && status.optBoolean("configured");
        toolbar.setVisibility(show ? View.VISIBLE : View.GONE);
        list.setVisibility(show ? View.VISIBLE : View.GONE);
        unavailable.setVisibility(show ? View.GONE : View.VISIBLE);
        if (!show) {
            reason.setText(host.privateMode() ? "私人网关不使用配置中的" + subject + "。"
                    : "添加订阅或导入配置后，即可查看" + subject + "。");
            if (!rows.isEmpty() || pending || dialog != null) {
                hidden();
                showRows(List.of(), "");
            }
        }
        return show;
    }

    abstract void filter();
    abstract void onAction();
    abstract void tapped(T item);
    abstract void bind(Cell cell, T item);

    final String term() {
        return search.getText().toString().trim().toLowerCase(Locale.ROOT);
    }

    final void filterChanged() {
        scrollToStart = true;
        filter();
    }

    final <R> void compute(Supplier<R> compute, Consumer<R> apply) {
        int ticket = ++generation;
        pending = true;
        worker.execute(() -> {
            R result = compute.get();
            host.runOnUiThread(() -> {
                if (ticket != generation) return;
                pending = false;
                apply.accept(result);
            });
        });
    }

    final void showRows(List<T> items, String caption) {
        rows = items;
        summary.setText(caption);
        refreshRows();
        if (scrollToStart) list.setSelection(0);
        scrollToStart = false;
    }

    final void refreshRows() { adapter.notifyDataSetChanged(); }

    static void display(TextView view, String value) {
        if (!TextUtils.equals(view.getText(), value)) view.setText(value);
    }

    final void pair(LinearLayout parent, Button first, Button second, int top) {
        LinearLayout line = row();
        line.addView(first, flexible());
        LinearLayout.LayoutParams params = flexible();
        params.setMarginStart(dp(8));
        line.addView(second, params);
        add(parent, line, top);
    }

    final void show(AlertDialog.Builder builder) {
        show(builder.create());
    }

    final void show(AlertDialog next) {
        if (dialog != null) dialog.dismiss();
        dialog = next;
        next.show();
        dialog.setOnDismissListener(closed -> {
            if (closed == dialog) dialog = null;
        });
    }

    final void choose(String title, List<String> values, String current, Consumer<String> chosen) {
        show(new AlertDialog.Builder(host).setTitle(title)
                .setSingleChoiceItems(values.toArray(new String[0]), values.indexOf(current), (d, i) -> {
                    d.dismiss();
                    chosen.accept(values.get(i));
                }).setNegativeButton("取消", null));
    }

    final void copy(String label, String value) {
        ClipData clip = ClipData.newPlainText(label, value);
        PersistableBundle extras = new PersistableBundle();
        extras.putBoolean(ClipDescription.EXTRA_IS_SENSITIVE, true);
        clip.getDescription().setExtras(extras);
        try {
            host.getSystemService(ClipboardManager.class).setPrimaryClip(clip);
            host.message("已复制" + label + "。");
        } catch (RuntimeException unavailable) {
            host.message("无法写入剪贴板。");
        }
    }

    static boolean contains(JSONArray values, String name) {
        for (int i = 0; i < values.length(); i++) {
            if (name.equals(values.optString(i))) return true;
        }
        return false;
    }

    @Override void hidden() {
        if (dialog != null) dialog.dismiss();
        generation++;
        worker.getQueue().clear();
        pending = false;
    }

    @Override void dispose() {
        hidden();
        worker.shutdownNow();
    }

    record Cell(TextView title, TextView detail, TextView note) {}

    private final class RowAdapter extends BaseAdapter {
        @Override public int getCount() { return rows.size(); }
        @Override public T getItem(int position) { return rows.get(position); }
        @Override public long getItemId(int position) { return position; }

        @Override public View getView(int position, View recycled, ViewGroup parent) {
            if (recycled == null) {
                LinearLayout card = tile(null);
                Cell cell = new Cell(title("", 16), label("", 14), label("", 14));
                add(card, cell.title, 0);
                add(card, cell.detail, 4);
                add(card, cell.note, 4);
                card.setTag(cell);
                recycled = card;
            }
            Cell cell = (Cell) recycled.getTag();
            T item = getItem(position);
            cell.title.setTag(item);
            bind(cell, item);
            cell.note.setVisibility(cell.note.length() == 0 ? View.GONE : View.VISIBLE);
            return recycled;
        }
    }
}
