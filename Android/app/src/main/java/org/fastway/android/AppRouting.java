package org.fastway.android;

import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.net.VpnService;

import java.util.HashMap;
import java.util.Map;
import java.util.Set;

record AppRouting(Mode mode, Set<String> packages) {
    enum Mode { ALL, INCLUDE, EXCLUDE }
    private static final AppRouting INVALID_SELECTION = new AppRouting(Mode.INCLUDE, Set.of());

    private static SharedPreferences preferences(Context context) {
        return context.getSharedPreferences("app_routing", Context.MODE_PRIVATE);
    }

    static AppRouting load(Context context) {
        SharedPreferences saved = preferences(context);
        if (!saved.contains("mode") && !saved.contains("packages")) {
            return new AppRouting(Mode.ALL, Set.of());
        }
        try {
            Mode mode = Mode.valueOf(saved.getString("mode", ""));
            return new AppRouting(mode, Set.copyOf(saved.getStringSet("packages", Set.of())));
        } catch (IllegalArgumentException | ClassCastException e) {
            return INVALID_SELECTION;
        }
    }

    void save(Context context) {
        preferences(context).edit().putString("mode", mode.name())
                .putStringSet("packages", mode == Mode.ALL ? Set.of() : packages).apply();
    }

    static String summary(Context context) {
        AppRouting routing = load(context);
        if (routing.mode != Mode.ALL && routing.packages.isEmpty()) return "请重新选择 VPN 应用";
        return switch (routing.mode) {
            case ALL -> "全部应用（Fastway 除外）";
            case INCLUDE -> "仅接管 " + routing.packages.size() + " 个应用";
            case EXCLUDE -> "排除 " + routing.packages.size() + " 个应用及 Fastway";
        };
    }

    static Map<String, ResolveInfo> launchers(Context context) {
        Intent intent = new Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER);
        Map<String, ResolveInfo> apps = new HashMap<>();
        for (ResolveInfo app : context.getPackageManager().queryIntentActivities(intent,
                PackageManager.ResolveInfoFlags.of(0))) {
            apps.put(app.activityInfo.packageName, app);
        }
        apps.remove(context.getPackageName());
        return apps;
    }

    static void apply(Context context, VpnService.Builder builder)
            throws PackageManager.NameNotFoundException {
        AppRouting routing = load(context);
        String self = context.getPackageName();
        if (routing.mode == Mode.ALL) {
            builder.addDisallowedApplication(self);
            return;
        }
        if (routing.packages.isEmpty() || !launchers(context).keySet().containsAll(routing.packages)) {
            throw new PackageManager.NameNotFoundException("请重新选择 VPN 应用");
        }
        if (routing.mode != Mode.INCLUDE) builder.addDisallowedApplication(self);
        for (String name : routing.packages) {
            if (routing.mode == Mode.INCLUDE) builder.addAllowedApplication(name);
            else builder.addDisallowedApplication(name);
        }
    }
}
