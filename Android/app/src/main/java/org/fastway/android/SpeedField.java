package org.fastway.android;

import android.animation.ArgbEvaluator;
import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.util.TypedValue;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewConfiguration;

import java.util.function.IntConsumer;

final class SpeedField extends View {
    private static final float LEAN = 250f / 420;
    private static final float[] SCALE = {1, 1.2f, 1.6f, 2, 2.4f, 4, 6, 8, 10};
    private final int idle, data, control, grid, text;
    private record Bar(int download, int edge, int upload) {}
    private Bar[] colors = new Bar[0];
    private TrafficHistory paused;
    private int range;
    private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final float dp;
    private TrafficHistory.Window window;
    private String left, middle, right;
    private IntConsumer inspect;
    private int selection = -1;
    private float startX, startY, origin, spacing;
    private boolean dragging;

    SpeedField(Context context) {
        super(context);
        var metrics = getResources().getDisplayMetrics();
        dp = metrics.density;
        idle = context.getColor(R.color.fw_stage_bar);
        data = context.getColor(R.color.fw_data_series);
        control = context.getColor(R.color.fw_control);
        grid = context.getColor(R.color.fw_separator);
        text = context.getColor(R.color.fw_text_secondary);
        paint.setTextSize(TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_SP, 12, metrics));
    }

    private Bar[] colors(int span) {
        Bar[] bars = new Bar[span];
        ArgbEvaluator blend = new ArgbEvaluator();
        for (int i = 0; i < span; i++) {
            float near = Math.max(0, 1 - (span - 1 - i) * 60f / span / 46f);
            float focus = (float) Math.pow(near, 2.4);
            bars[i] = new Bar((int) blend.evaluate(focus, idle, data),
                    (int) blend.evaluate(Math.min(1, 2 * focus), control, data),
                    (int) blend.evaluate(near, idle, control));
        }
        return bars;
    }

    void display(TrafficHistory history, int seconds) {
        if (history == paused && seconds == range) return;
        paused = history.paused() ? history : null;
        range = seconds;
        window = history.hasSamples() ? history.window(seconds) : null;
        if (window != null && colors.length != window.counts().length) colors = colors(window.counts().length);
        if (history.paused()) {
            left = history.timeAgo(seconds);
            middle = history.timeAgo(seconds / 2);
            right = history.timeAgo(0);
        } else {
            left = seconds == 300 ? "5 分钟前" : seconds + " 秒前";
            middle = seconds == 300 ? "2.5 分钟前" : seconds / 2 + " 秒前";
            right = "现在";
        }
        setContentDescription(window == null ? null : "过去 " + seconds + " 秒，下载峰值 "
                + Ui.rate(window.peakDownload()) + "，上传峰值 " + Ui.rate(window.peakUpload()));
        invalidate();
    }

    TrafficHistory.Window window() { return window; }

    void onInspect(IntConsumer action) {
        inspect = action;
        setClickable(true);
        setFocusable(true);
    }

    void highlight(int index) {
        if (selection == index) return;
        selection = index;
        invalidate();
    }

    private void inspectAt(float x, float y) {
        if (window == null || spacing <= 0) return;
        int last = window.counts().length - 1;
        int index = Math.round((x + y * LEAN - origin) / spacing);
        index = Math.min(last, Math.max(0, index));
        int previous = window.nearest(index, -1);
        int next = window.nearest(index, 1);
        if (previous >= 0 && (next < 0 || index - previous < next - index)) next = previous;
        if (next >= 0 && selection != next) inspect.accept(next);
    }

    @Override public boolean onTouchEvent(MotionEvent event) {
        if (inspect == null || window == null) return false;
        switch (event.getActionMasked()) {
            case MotionEvent.ACTION_DOWN -> {
                dragging = false;
                startX = event.getX();
                startY = event.getY();
            }
            case MotionEvent.ACTION_MOVE -> {
                float dx = Math.abs(event.getX() - startX);
                if (!dragging && dx > ViewConfiguration.get(getContext()).getScaledTouchSlop()
                        && dx > Math.abs(event.getY() - startY)) {
                    getParent().requestDisallowInterceptTouchEvent(true);
                    dragging = true;
                }
                if (dragging) inspectAt(event.getX(), event.getY());
            }
            case MotionEvent.ACTION_UP -> {
                inspectAt(event.getX(), event.getY());
                if (!dragging) performClick();
            }
        }
        return true;
    }

    @Override public boolean performClick() {
        super.performClick();
        if (inspect == null || window == null) return false;
        if (selection < 0) inspect.accept(window.counts().length - 1);
        return true;
    }

    @Override public boolean onKeyDown(int keyCode, KeyEvent event) {
        if (inspect != null && window != null
                && (keyCode == KeyEvent.KEYCODE_DPAD_LEFT || keyCode == KeyEvent.KEYCODE_DPAD_RIGHT)) {
            int delta = keyCode == KeyEvent.KEYCODE_DPAD_LEFT ? -1 : 1;
            int index = selection < 0 ? window.counts().length - 1 : window.nearest(selection + delta, delta);
            if (index >= 0) inspect.accept(index);
            return true;
        }
        return super.onKeyDown(keyCode, event);
    }

    private static float scale(float maximum) {
        float target = Math.max(100000, maximum * 1.08f);
        float unit = (float) Math.pow(10, Math.floor(Math.log10(target)));
        for (float step : SCALE) if (step * unit >= target) return step * unit;
        return 10 * unit;
    }

    @Override protected void onDraw(Canvas canvas) {
        float width = getWidth(), height = getHeight();
        if (window == null) {
            float h = Math.min(Math.max(24 * dp, height * .14f), width * .5f);
            float step = (width - h * LEAN) / (60 - .38f);
            canvas.save();
            canvas.translate(h * LEAN, (height - h) / 2);
            canvas.skew(-LEAN, 0);
            paint.setColor(idle);
            for (int i = 0; i < 60; i++)
                canvas.drawRect(i * step, 0, (i + .62f) * step, h, paint);
            canvas.restore();
            return;
        }

        float[] up = window.upload(), down = window.download();
        int span = up.length;
        float highDown = 0, highUp = 0;
        for (int i = 0; i < span; i++) {
            highDown = Math.max(highDown, down[i]);
            highUp = Math.max(highUp, up[i]);
        }
        float peak = scale(Math.max(highDown, highUp));
        float available = height - paint.getFontSpacing() - 16 * dp;
        if (available < 12 * dp || width < 32 * dp) return;
        float combined = 1 + highUp / peak;
        float plot = Math.min(available - Math.min(28 * dp, available / 2),
                Math.min(available, width * .42f / LEAN) / combined);
        float lower = Math.max(Math.min(28 * dp, available / 2), plot * highUp / peak);
        float baseline = (available + plot - lower) / 2;
        float inset = (lower + 3 * dp) * LEAN;
        float step = (width - inset - plot * LEAN) / (span - .38f);
        spacing = step;
        origin = inset + .31f * step + baseline * LEAN;

        paint.setColor(grid);
        for (int i = -3; i <= 3; i++) {
            float y = baseline - i * plot / 4;
            if (i != 0 && y <= baseline + lower) canvas.drawLine(0, y, width, y, paint);
        }
        canvas.save();
        canvas.translate(inset, baseline);
        canvas.skew(-LEAN, 0);
        if (selection >= 0 && selection < span) {
            paint.setColor(control);
            paint.setAlpha(65);
            canvas.drawRect((selection - .19f) * step, -plot,
                    (selection + .81f) * step, lower, paint);
        }
        for (int i = 0; i < span; i++) {
            Bar bar = colors[i];
            float x = i * step, end = (i + .62f) * step;
            float top = -Math.max(3.5f * dp, down[i] / peak * plot);
            paint.setColor(i == selection ? data : bar.download);
            canvas.drawRect(x, top, end, -dp, paint);
            if (down[i] > 0) {
                paint.setColor(bar.edge);
                canvas.drawRect(x, top, end, top + 2.5f * dp, paint);
            }
            if (up[i] > 0) {
                float bottom = 3 * dp + up[i] / peak * plot;
                paint.setColor(i == selection ? text : bar.upload);
                canvas.drawRect(x, 3 * dp, end, bottom, paint);
                paint.setColor(control);
                canvas.drawRect(x, Math.max(3 * dp, bottom - 2 * dp), end, bottom, paint);
            }
        }
        canvas.restore();

        paint.setColor(text);
        float y = height - paint.descent();
        paint.setTextAlign(Paint.Align.LEFT);
        canvas.drawText(left, 0, y, paint);
        paint.setTextAlign(Paint.Align.RIGHT);
        canvas.drawText(right, width, y, paint);
        float gap = width - 2 * Math.max(paint.measureText(left), paint.measureText(right));
        if (gap > paint.measureText(middle) + 16 * dp) {
            paint.setTextAlign(Paint.Align.CENTER);
            canvas.drawText(middle, width / 2, y, paint);
        }
    }
}
