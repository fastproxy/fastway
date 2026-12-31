package org.fastway.android;

import android.app.AlertDialog;
import android.hardware.biometrics.BiometricManager;
import android.hardware.biometrics.BiometricPrompt;
import android.os.CancellationSignal;
import android.view.View;
import android.view.WindowManager;
import android.widget.TextView;

import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.function.BooleanSupplier;

final class SubscriptionAddress {
    private static final int METHODS = BiometricManager.Authenticators.BIOMETRIC_STRONG
            | BiometricManager.Authenticators.DEVICE_CREDENTIAL;
    private final MainActivity host;
    private CancellationSignal pending;
    private AlertDialog address;

    SubscriptionAddress(MainActivity host) { this.host = host; }

    void hide() {
        if (pending != null) pending.cancel();
        pending = null;
        if (address != null) address.dismiss();
        address = null;
    }

    void show(String name, BooleanSupplier selected) {
        if (pending != null || address != null) return;
        if (host.getSystemService(BiometricManager.class).canAuthenticate(METHODS)
                != BiometricManager.BIOMETRIC_SUCCESS) {
            host.message("请先设置系统锁屏密码或可用的生物识别，再查看完整地址。");
            return;
        }
        host.message("");
        long revision = CoreBridge.revision();
        long session = host.history.session();
        CancellationSignal signal = new CancellationSignal();
        pending = signal;
        BiometricPrompt prompt = new BiometricPrompt.Builder(host)
                .setAllowedAuthenticators(METHODS)
                .setTitle("查看订阅地址").setSubtitle("完整地址可能包含账户凭据").build();
        prompt.authenticate(signal, host.getMainExecutor(), new BiometricPrompt.AuthenticationCallback() {
            private boolean current() {
                return pending == signal && !signal.isCanceled() && !host.isDestroyed() && !host.isFinishing()
                        && selected.getAsBoolean() && revision == CoreBridge.revision()
                        && session == host.history.session();
            }

            @Override public void onAuthenticationError(int code, CharSequence error) {
                if (current() && code != BiometricPrompt.BIOMETRIC_ERROR_CANCELED
                        && code != BiometricPrompt.BIOMETRIC_ERROR_USER_CANCELED) host.message("未通过设备验证。");
                if (pending == signal) pending = null;
            }

            @Override public void onAuthenticationSucceeded(BiometricPrompt.AuthenticationResult result) {
                if (!current()) {
                    if (pending == signal) pending = null;
                    return;
                }
                CoreBridge.addressAfterAuthentication(host, name, revision).whenCompleteAsync((bytes, error) -> {
                    try {
                        if (!current()) return;
                        if (error == null && bytes != null) display(bytes);
                        else host.message("无法读取订阅地址，请检查配置。");
                    } finally {
                        if (bytes != null) Arrays.fill(bytes, (byte) 0);
                        if (pending == signal) pending = null;
                    }
                }, host.getMainExecutor());
            }
        });
    }

    private void display(byte[] bytes) {
        AlertDialog dialog = new AlertDialog.Builder(host).setTitle("订阅地址")
                .setMessage("").setPositiveButton("隐藏", null).create();
        dialog.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        dialog.show();
        address = dialog;
        TextView text = dialog.findViewById(android.R.id.message);
        text.setSaveEnabled(false);
        text.setImportantForContentCapture(View.IMPORTANT_FOR_CONTENT_CAPTURE_NO_EXCLUDE_DESCENDANTS);
        text.setText(new String(bytes, StandardCharsets.UTF_8));
        Runnable timeout = dialog::dismiss;
        text.postDelayed(timeout, 30_000);
        dialog.setOnDismissListener(ignored -> {
            text.removeCallbacks(timeout);
            text.setText("");
            if (address == dialog) address = null;
        });
    }
}
