package org.fastway.android;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Insets;
import android.graphics.Paint;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.widget.LinearLayout;

final class Stage extends LinearLayout {
    private final Paint navigation = new Paint();
    private Insets buttons = Insets.NONE;

    Stage(Context context) { this(context, 0, 0); }

    Stage(Context context, int sides, int top) {
        super(context);
        setOrientation(VERTICAL);
        setWillNotDraw(false);
        navigation.setColor(context.getColor(R.color.fw_system_navigation));
        setBackgroundColor(context.getColor(R.color.fw_stage));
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

    @Override protected void onDraw(Canvas canvas) {
        super.onDraw(canvas);
        float width = getWidth(), height = getHeight();
        if (buttons.bottom > 0) canvas.drawRect(0, height - buttons.bottom, width, height, navigation);
        if (buttons.left > 0) canvas.drawRect(0, 0, buttons.left, height, navigation);
        if (buttons.right > 0) canvas.drawRect(width - buttons.right, 0, width, height, navigation);
    }
}
