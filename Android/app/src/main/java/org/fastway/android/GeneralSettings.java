package org.fastway.android;

import android.app.UiModeManager;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;

final class GeneralSettings {
    static final String CHANGED = "org.fastway.android.GENERAL_SETTINGS_CHANGED";
    private static final String RECOVERY = "recovery", NOTIFICATIONS = "notifications", SPEED = "speed", NIGHT = "night";

    private GeneralSettings() {}

    private static SharedPreferences preferences(Context context) {
        return context.getSharedPreferences("general", Context.MODE_PRIVATE);
    }

    static boolean recovery(Context context) {
        return preferences(context).getBoolean(RECOVERY, false);
    }

    static void setRecovery(Context context, boolean enabled) {
        preferences(context).edit().putBoolean(RECOVERY, enabled).apply();
        context.sendBroadcast(new Intent(CHANGED).setPackage(context.getPackageName()));
    }

    static boolean notifications(Context context) {
        return preferences(context).getBoolean(NOTIFICATIONS, false);
    }

    static void setNotifications(Context context, boolean enabled) {
        preferences(context).edit().putBoolean(NOTIFICATIONS, enabled).apply();
    }

    static boolean speed(Context context) {
        return preferences(context).getBoolean(SPEED, true);
    }

    static void setSpeed(Context context, boolean enabled) {
        preferences(context).edit().putBoolean(SPEED, enabled).apply();
        context.sendBroadcast(new Intent(CHANGED).setPackage(context.getPackageName()));
    }

    static int nightMode(Context context) {
        return preferences(context).getInt(NIGHT, UiModeManager.MODE_NIGHT_AUTO);
    }

    static void setNightMode(Context context, int mode) {
        preferences(context).edit().putInt(NIGHT, mode).apply();
        context.getSystemService(UiModeManager.class).setApplicationNightMode(mode);
    }
}
