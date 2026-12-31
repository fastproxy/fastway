package org.fastway.android;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Insets;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.Shader;
import android.graphics.drawable.GradientDrawable;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.widget.LinearLayout;

final class Stage extends LinearLayout {
    static final float LEAN = 250f / 420;
    private final Paint band = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint navigation = new Paint();
    private Insets buttons = Insets.NONE;

    Stage(Context context) { this(context, 0, 0); }

    Stage(Context context, int sides, int top) {
        super(context);
        setOrientation(VERTICAL);
        setWillNotDraw(false);
        navigation.setColor(context.getColor(R.color.fw_system_navigation));
        setBackground(new GradientDrawable(GradientDrawable.Orientation.TOP_BOTTOM,
                new int[]{context.getColor(R.color.fw_stage_top), context.getColor(R.color.fw_stage_bottom)}));
        setOnApplyWindowInsetsListener((view, insets) -> {
            var safe = insets.getInsets(WindowInsets.Type.systemBars() |
                    WindowInsets.Type.displayCutout() | WindowInsets.Type.ime());
            setPadding(safe.left + sides, safe.top + top, safe.right + sides, safe.bottom);
            buttons = Insets.min(insets.getInsets(WindowInsets.Type.navigationBars()),
                    insets.getInsets(WindowInsets.Type.tappableElement()));
            applySystemBars();
            invalidate();
            return insets;
        });
    }

    private void applySystemBars() {
        WindowInsetsController bars = getWindowInsetsController();
        if (bars == null) return;
        int status = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS;
        int navigation = WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
        int light = buttons.equals(Insets.NONE) ? status | navigation : status;
        bars.setSystemBarsAppearance(getResources().getConfiguration().isNightModeActive() ? 0 : light,
                status | navigation);
    }

    @Override protected void onSizeChanged(int width, int height, int oldWidth, int oldHeight) {
        super.onSizeChanged(width, height, oldWidth, oldHeight);
        int color = getContext().getColor(R.color.fw_stage_plane);
        band.setShader(new LinearGradient(0, 0, 0, height, color, color & 0x00ffffff, Shader.TileMode.CLAMP));
    }

    @Override protected void onDraw(Canvas canvas) {
        super.onDraw(canvas);
        float width = getWidth(), height = getHeight();
        canvas.save();
        canvas.translate(height * LEAN, getScrollY());
        canvas.skew(-LEAN, 0);
        float left = .1f * width - Math.max(0, height - width) * LEAN / 2;
        band.setAlpha(140);
        canvas.drawRect(left, 0, left + width * .24f, height, band);
        band.setAlpha(102);
        canvas.drawRect(left + width * .28f, 0, left + width * .34f, height, band);
        canvas.restore();
        if (buttons.bottom > 0) canvas.drawRect(0, height - buttons.bottom, width, height, navigation);
        if (buttons.left > 0) canvas.drawRect(0, 0, buttons.left, height, navigation);
        if (buttons.right > 0) canvas.drawRect(width - buttons.right, 0, width, height, navigation);
    }
}
