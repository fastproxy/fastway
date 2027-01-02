package org.fastway.android;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.text.InputType;
import android.view.View;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;
import android.window.OnBackInvokedDispatcher;

import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CompletionException;

import static org.fastway.android.Ui.enable;

public final class PairingActivity extends Activity {
    private static final int CSR = 2, CLIENT = 3, CA = 4, SAVE = 5;
    private static final int MAX_CERT = 64 * 1024;
    private LinearLayout page;
    private TextView notice;
    private Button clientButton, caButton;
    private EditText ip, port, multi, quic, hy2;
    private LinearLayout extra;
    private byte[] client, ca;
    private CompletableFuture<Result> pending;

    private record Draft(String address, String port, String multi, String quic, String hy2,
                         boolean expanded, byte[] client, byte[] ca,
                         CompletableFuture<Result> pending) {}

    @Override public Object onRetainNonConfigurationInstance() {
        return new Draft(value(ip), value(port), value(multi), value(quic), value(hy2),
                extra.getVisibility() == View.VISIBLE, client, ca, pending);
    }

    private static String value(EditText field) { return field.getText().toString().trim(); }
    private static String optional(int port) { return port == 0 ? "" : Integer.toString(port); }

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        if (android.os.Build.VERSION.SDK_INT < 35) getWindow().setDecorFitsSystemWindows(false);
        Draft draft = (Draft) getLastNonConfigurationInstance();
        if (draft == null) {
            Gateway gateway = Gateway.load(this);
            draft = gateway == null ? new Draft("", "443", "", "", "", false, null, null, null)
                    : new Draft(gateway.ip, Integer.toString(gateway.port), optional(gateway.multi),
                            optional(gateway.quic), optional(gateway.hy2), gateway.multi + gateway.quic + gateway.hy2 > 0,
                            gateway.client, gateway.ca, null);
        }
        client = draft.client();
        ca = draft.ca();
        new Form().build(draft);
        if (draft.pending() != null) watch(draft.pending());
        getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                OnBackInvokedDispatcher.PRIORITY_DEFAULT, () -> {
                    if (pending == null) finish();
                });
    }

    private final class Form extends Ui<PairingActivity> {
        Form() { super(PairingActivity.this); }

        private EditText listener(LinearLayout container, String title, String value, String hint) {
            add(container, label(title, 13), 8);
            EditText field = input(value, hint, 5);
            field.setInputType(InputType.TYPE_CLASS_NUMBER);
            field.setContentDescription(title);
            add(container, field, 4);
            return field;
        }

        void build(Draft draft) {
            Stage stage = new Stage(host);
            page = column();
            int pad = dp(20);
            page.setPadding(pad, dp(4), pad, pad);
            stage.addView(scroll(page));
            setContentView(stage);
            LinearLayout top = row();
            top.addView(title("配对私人网关", 23), flexible());
            top.addView(button("取消", false, v -> finish()));
            add(page, top, 0);

            LinearLayout identity = tile("1   本机身份");
            add(identity, label("私钥只保存在本机。将 client.csr 交给网关管理员签发证书。", 14), 8);
            add(identity, button("导出证书请求", false, v -> choose(CSR)), 12);

            LinearLayout gateway = tile("2   网关地址");
            ip = input(draft.address(), "服务器 IPv4 或 IPv6 地址", 80);
            ip.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI
                    | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
            add(gateway, ip, 6);
            add(gateway, label("双栈可填写两个 IP，用英文逗号隔开。两个地址都须在网关证书中。", 13), 4);
            port = listener(gateway, "HTTPS 主端口", draft.port(), "443");
            extra = column();
            extra.setVisibility(draft.expanded() ? View.VISIBLE : View.GONE);
            Button expand = button(draft.expanded() ? "收起其他端口" : "其他端口（可选）", false, v -> {
                boolean visible = extra.getVisibility() == View.VISIBLE;
                extra.setVisibility(visible ? View.GONE : View.VISIBLE);
                ((Button) v).setText(visible ? "其他端口（可选）" : "收起其他端口");
            });
            add(gateway, expand, 8);
            add(extra, label("仅在管理员配置了其他监听端口时填写。", 13), 4);
            multi = listener(extra, "多协议 TCP", draft.multi(), "默认 8443");
            quic = listener(extra, "QUIC / HTTP/3", draft.quic(), "默认与多协议 TCP 相同");
            hy2 = listener(extra, "Hysteria 2", draft.hy2(), "默认与 HTTPS 相同");
            add(gateway, extra, 0);

            LinearLayout certificates = tile("3   公开证书");
            add(certificates, label("仅导入可信管理员提供的 PEM 证书。请勿选择私钥。", 14), 8);
            clientButton = button("", false, v -> choose(CLIENT));
            caButton = button("", false, v -> choose(CA));
            add(certificates, clientButton, 12);
            add(certificates, caButton, 8);
            certLabels();
            add(page, identity, 10);
            add(page, gateway, 12);
            add(page, certificates, 12);
            notice = label("", 14);
            notice.setVisibility(View.GONE);
            notice.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
            add(page, notice, 12);
            add(page, button("验证并保存", true, v -> save()), 10);
        }
    }

    private void certLabels() {
        clientButton.setText(getString(client == null ? R.string.pick : R.string.replace, "client.crt"));
        caButton.setText(getString(ca == null ? R.string.pick : R.string.replace, "server-ca.crt"));
    }

    private void choose(int kind) {
        Intent intent = new Intent(kind == CSR ? Intent.ACTION_CREATE_DOCUMENT : Intent.ACTION_OPEN_DOCUMENT)
                .addCategory(Intent.CATEGORY_OPENABLE).setType(kind == CSR ? "application/octet-stream" : "*/*");
        if (kind == CSR) intent.putExtra(Intent.EXTRA_TITLE, "client.csr");
        try {
            startActivityForResult(intent, kind);
        } catch (RuntimeException failure) {
            toast("无法打开系统文件选择器。");
        }
    }

    @Override protected void onActivityResult(int kind, int result, Intent data) {
        super.onActivityResult(kind, result, data);
        if (result != RESULT_OK || kind < CSR || kind > CA) return;
        Uri uri = data == null ? null : data.getData();
        if (uri == null || !"content".equals(uri.getScheme())) {
            toast("请选择系统文件选择器中的文档。");
            return;
        }
        Context app = getApplicationContext();
        watch(CompletableFuture.supplyAsync(() -> {
            try {
                if (kind == CSR) {
                    byte[] request = Gateway.request(app);
                    try (OutputStream file = app.getContentResolver().openOutputStream(uri, "wt")) {
                        if (file == null) throw new IOException();
                        file.write(request);
                    }
                    return new Result(kind, null);
                }
                try (InputStream file = app.getContentResolver().openInputStream(uri)) {
                    if (file == null) throw new IOException();
                    byte[] bytes = file.readNBytes(MAX_CERT + 1);
                    if (bytes.length == 0 || bytes.length > MAX_CERT) throw new IOException();
                    String pem = new String(bytes, java.nio.charset.StandardCharsets.US_ASCII).trim();
                    if (!pem.startsWith("-----BEGIN CERTIFICATE-----")
                            || !pem.endsWith("-----END CERTIFICATE-----")
                            || pem.contains("PRIVATE KEY")) throw new IOException();
                    return new Result(kind, bytes);
                }
            } catch (IOException failure) {
                throw new CompletionException(failure);
            }
        }));
    }

    private static int number(EditText field, boolean required) {
        String value = value(field);
        if (!required && value.isEmpty()) return 0;
        int number = Integer.parseInt(value);
        if (number < 1 || number > 65535) throw new NumberFormatException();
        return number;
    }

    private void save() {
        if (client == null || ca == null) {
            error("请先选择两份证书。");
            return;
        }
        String[] addresses = value(ip).split(",", -1);
        for (int i = 0; i < addresses.length; i++) {
            addresses[i] = addresses[i].trim();
            if (addresses.length > 2 || !android.net.InetAddresses.isNumericAddress(addresses[i])
                    || addresses[i].contains("%") || addresses[i].contains("[")
                    || (i == 1 && addresses[0].contains(":") == addresses[1].contains(":"))) {
                error("请输入 IPv4 或 IPv6 地址，每种最多一个，地址之间用英文逗号隔开。");
                return;
            }
        }
        String address = String.join(",", addresses);
        Gateway gateway;
        try {
            gateway = new Gateway(address, number(port, true), number(multi, false),
                    number(quic, false), number(hy2, false), client, ca);
        } catch (NumberFormatException failure) {
            error("端口应在 1 至 65535 之间。");
            return;
        }
        if (gateway.port == gateway.multi || ((gateway.quic != 0 || gateway.hy2 != 0)
                && gateway.quicPort() == gateway.hy2Port())) {
            error("同为 TCP 或同为 UDP 的两个端口不能相同。");
            return;
        }
        Context app = getApplicationContext();
        watch(CompletableFuture.supplyAsync(() -> {
            try {
                gateway.save(app);
                return new Result(SAVE, null);
            } catch (IOException failure) {
                throw new CompletionException(failure);
            }
        }));
    }

    private record Result(int kind, byte[] bytes) {}

    private void watch(CompletableFuture<Result> operation) {
        pending = operation;
        setFormEnabled(page, false);
        operation.whenCompleteAsync((result, failure) -> {
            if (isDestroyed() || isFinishing()) return;
            pending = null;
            setFormEnabled(page, true);
            if (failure != null) {
                error("操作失败。请检查文件权限、证书与本机身份。单份证书不能超过 64 KB。");
                return;
            }
            notice.setVisibility(View.GONE);
            switch (result.kind()) {
                case CLIENT -> client = result.bytes();
                case CA -> ca = result.bytes();
                case CSR -> toast("已导出 client.csr");
                case SAVE -> {
                    setResult(RESULT_OK);
                    finish();
                    return;
                }
            }
            certLabels();
        }, getMainExecutor());
    }

    private void error(String text) {
        notice.setTextColor(getColor(R.color.fw_status_error));
        notice.setVisibility(View.VISIBLE);
        notice.setText(text);
        notice.post(() -> notice.requestRectangleOnScreen(new android.graphics.Rect(0, 0, notice.getWidth(), notice.getHeight())));
    }

    private void toast(String text) { Toast.makeText(this, text, Toast.LENGTH_LONG).show(); }

    private void setFormEnabled(LinearLayout box, boolean enabled) {
        for (int i = 0; i < box.getChildCount(); i++) {
            View item = box.getChildAt(i);
            if (item instanceof LinearLayout child) setFormEnabled(child, enabled);
            else if (item instanceof Button || item instanceof EditText) enable(item, enabled);
        }
    }
}
