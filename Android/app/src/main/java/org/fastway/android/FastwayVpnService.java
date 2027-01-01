package org.fastway.android;

import android.Manifest;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.PackageManager;
import android.content.pm.PackageManager.NameNotFoundException;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.NetworkRequest;
import android.net.VpnService;
import android.os.Handler;
import android.os.Looper;
import android.os.ParcelFileDescriptor;
import android.os.PowerManager;
import android.os.SystemClock;

import java.io.IOException;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.Executor;
import java.util.concurrent.Executors;

import static org.fastway.android.TunnelHistory.Event;
import static org.fastway.android.Ui.request;

public final class FastwayVpnService extends VpnService {
    enum Route { PROFILE, PRIVATE }
    public enum State { IDLE, STARTING, ACTIVE, RECOVERING, BLOCKED, STOPPING, FAILED }

    public static final String CHANGED = "org.fastway.android.VPN_CHANGED";
    private static final String START_PROFILE = "org.fastway.android.START_PROFILE";
    private static final String START_PRIVATE = "org.fastway.android.START_PRIVATE";
    private static final String STOP = "org.fastway.android.STOP";
    private static final String REVISION = "revision";
    private static final String CHANNEL = "vpn", INTERRUPTIONS = "interruptions";
    private static final int FOREGROUND = 1, ALERT = 2;
    private static final Executor WORKER = Executors.newSingleThreadExecutor(
            task -> new Thread(null, task, "Fastway VPN", 8 << 20));
    private static volatile String failure = "";
    private static volatile Route route;
    private static volatile long generation;
    private static volatile State state = State.IDLE;
    private static volatile long since;

    static final TrafficHistory HISTORY = new TrafficHistory();
    private final Handler main = new Handler(Looper.getMainLooper());
    private final long[] totals = new long[2];
    private boolean sampling;
    private String lastNotification;
    private volatile Session session;
    private int lastStartId;

    public static State state() { return state; }
    public static long since() { return since; }
    static String failure() { return failure; }
    static long generation() { return generation; }
    static Route route() { return route; }

    static void start(Context context, Route next, long revision) {
        context.startForegroundService(new Intent(context, FastwayVpnService.class).putExtra(REVISION, revision)
                .setAction(next == Route.PRIVATE ? START_PRIVATE : START_PROFILE));
    }

    public static void stop(Context context) {
        context.startService(new Intent(context, FastwayVpnService.class).setAction(STOP));
    }

    private void publish(State next) {
        if (state == next) return;
        since = next == State.ACTIVE ? SystemClock.elapsedRealtime() : 0;
        HISTORY.clear();
        state = next;
        updateMeter();
        sendBroadcast(new Intent(CHANGED).setPackage(getPackageName()));
    }

    private final BroadcastReceiver changes = new BroadcastReceiver() {
        @Override public void onReceive(Context context, Intent intent) {
            if (!GeneralSettings.CHANGED.equals(intent.getAction())) {
                updateMeter();
                if (sampling) return;
            } else if (session != null && state == State.RECOVERING && !GeneralSettings.recovery(context)) {
                session.stopRecovery();
            }
            if (state == State.ACTIVE) updateNotification(activeMessage());
        }
    };

    private final ConnectivityManager.NetworkCallback uplink = new ConnectivityManager.NetworkCallback() {
        private Network last;
        @Override public void onAvailable(Network network) {
            Network previous = last;
            last = network;
            if (previous == null || previous.equals(network) || session == null) return;
            if (state == State.ACTIVE || state == State.RECOVERING) {
                TunnelHistory.record(FastwayVpnService.this, Event.NETWORK_CHANGED);
                CoreBridge.send(FastwayVpnService.this, session.id, request("networkChanged"), new byte[0]);
            }
        }
    };

    @Override public void onCreate() {
        super.onCreate();
        IntentFilter filter = new IntentFilter(GeneralSettings.CHANGED);
        filter.addAction(Intent.ACTION_SCREEN_ON);
        filter.addAction(Intent.ACTION_SCREEN_OFF);
        registerReceiver(changes, filter, RECEIVER_NOT_EXPORTED);
        NetworkRequest internet = new NetworkRequest.Builder()
                .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                .addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN).build();
        getSystemService(ConnectivityManager.class).registerBestMatchingNetworkCallback(internet, uplink, main);
    }

    @Override public int onStartCommand(Intent intent, int flags, int startId) {
        lastStartId = startId;
        String action = intent == null ? null : intent.getAction();
        if (START_PROFILE.equals(action) || START_PRIVATE.equals(action)) {
            if (session == null) {
                route = START_PRIVATE.equals(action) ? Route.PRIVATE : Route.PROFILE;
                failure = "请检查系统 VPN 授权后重试。";
                try {
                    getSystemService(NotificationManager.class).createNotificationChannel(
                            new NotificationChannel(CHANNEL, "VPN 连接", NotificationManager.IMPORTANCE_LOW));
                    startForeground(FOREGROUND, notification("正在启动 VPN"));
                    generation++;
                    publish(State.STARTING);
                    session = new Session(intent.getLongExtra(REVISION, -1));
                    WORKER.execute(session);
                } catch (IOException | RuntimeException e) {
                    if (session != null) session.cancel();
                    session = null;
                    finish(State.FAILED);
                }
            }
        } else if (STOP.equals(action) || session == null) {
            disconnect();
        }
        return START_NOT_STICKY;
    }

    private void disconnect() {
        if (session == null) {
            finish(State.IDLE);
        } else if (state != State.STOPPING) {
            if (state == State.RECOVERING) TunnelHistory.record(this, Event.CANCELLED);
            publish(State.STOPPING);
            session.cancel();
        }
    }

    private void finish(State result) {
        if (result == State.FAILED) TunnelHistory.record(this, Event.FAILED);
        publish(result);
        if (stopSelfResult(lastStartId)) stopForeground(STOP_FOREGROUND_REMOVE);
    }

    @Override public void onRevoke() {
        Session revoked = session;
        getMainExecutor().execute(() -> {
            if (revoked != null && session == revoked && !revoked.cancelled) {
                TunnelHistory.record(this, Event.REVOKED);
                alert("系统已撤销 VPN 授权，流量可能恢复直连。");
                disconnect();
            }
        });
    }

    @Override public void onDestroy() {
        main.removeCallbacks(meter);
        unregisterReceiver(changes);
        getSystemService(ConnectivityManager.class).unregisterNetworkCallback(uplink);
        if (session != null) {
            session.cancel();
            session = null;
            publish(State.IDLE);
        }
        super.onDestroy();
    }

    private void updateMeter() {
        boolean enabled = state == State.ACTIVE && getSystemService(PowerManager.class).isInteractive();
        if (sampling == enabled) return;
        sampling = enabled;
        if (sampling) main.post(meter);
        else main.removeCallbacks(meter);
    }

    private final Runnable meter = new Runnable() {
        @Override public void run() {
            if (!sampling || session == null) return;
            if (Native.traffic(session.id, totals)) {
                HISTORY.sample(SystemClock.elapsedRealtime(), totals[0], totals[1]);
                if (GeneralSettings.speed(FastwayVpnService.this)) updateNotification(activeMessage());
            }
            main.postDelayed(this, 1000);
        }
    };

    private String activeMessage() {
        if (sampling && GeneralSettings.speed(this) && HISTORY.hasSamples()) {
            return getString(R.string.live_speed, HISTORY.downloadRate(), HISTORY.uploadRate());
        }
        return route == Route.PRIVATE ? "私人网关 · 仅 TCP 80 和 443" : "配置与订阅 · " + AppRouting.summary(this);
    }

    private void updateNotification(String message) {
        if (message.equals(lastNotification) ||
                checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) return;
        getSystemService(NotificationManager.class).notify(FOREGROUND, notification(message));
        lastNotification = message;
    }

    private PendingIntent open() {
        return PendingIntent.getActivity(this, 0,
                new Intent(this, MainActivity.class).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
                PendingIntent.FLAG_IMMUTABLE);
    }

    private Notification notification(String message) {
        PendingIntent stop = PendingIntent.getService(this, 0,
                new Intent(this, FastwayVpnService.class).setAction(STOP), PendingIntent.FLAG_IMMUTABLE);
        return new Notification.Builder(this, CHANNEL)
                .setSmallIcon(R.drawable.ic_vpn)
                .setContentTitle("Fastway VPN")
                .setContentText(message)
                .setContentIntent(open())
                .setOngoing(true).setOnlyAlertOnce(true)
                .setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
                .addAction(new Notification.Action.Builder(null, "断开连接", stop).build())
                .build();
    }

    private void alert(String message) {
        if (!GeneralSettings.notifications(this)
                || checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) return;
        NotificationManager manager = getSystemService(NotificationManager.class);
        manager.createNotificationChannel(new NotificationChannel(
                INTERRUPTIONS, "意外断开通知", NotificationManager.IMPORTANCE_DEFAULT));
        manager.notify(ALERT, new Notification.Builder(this, INTERRUPTIONS)
                .setSmallIcon(R.drawable.ic_vpn).setContentTitle("Fastway VPN 已中断")
                .setContentText(message).setContentIntent(open()).setAutoCancel(true).build());
    }

    private final class Session implements Runnable {
        private final Route source = route;
        private final long id = generation;
        private final long revision;
        private final CountDownLatch released = new CountDownLatch(1);
        private final ParcelFileDescriptor reader;
        private ParcelFileDescriptor writer;
        private volatile boolean cancelled, recoveryDisabled;
        private boolean started;
        private String problem = "请检查系统 VPN 授权后重试。";

        Session(long revision) throws IOException {
            this.revision = revision;
            ParcelFileDescriptor[] pipe = ParcelFileDescriptor.createPipe();
            reader = pipe[0];
            writer = pipe[1];
        }

        void stopRecovery() {
            recoveryDisabled = true;
            signal();
        }

        void cancel() {
            cancelled = true;
            signal();
            released.countDown();
        }

        private void signal() {
            if (writer == null) return;
            try {
                writer.close();
            } catch (IOException ignored) {
            }
            writer = null;
        }

        @Override public void run() {
            try (reader) {
                forward();
            } catch (NameNotFoundException e) {
                problem = "应用列表已变化。请在设置中重新选择 VPN 应用。";
            } catch (IOException | RuntimeException | LinkageError e) {
            }
            getMainExecutor().execute(this::completed);
        }

        private void forward() throws IOException, NameNotFoundException {
            if (cancelled || isAlwaysOn()) return;
            problem = "配置已发生变化，请检查后重新连接。";
            if (!CoreBridge.revisionMatchesAfterEdits(revision) || cancelled) return;
            problem = "无法读取内置规则数据，请检查可用空间。";
            String directory = CoreFiles.directory(FastwayVpnService.this);
            Gateway gateway = null;
            String identity = Gateway.directory(FastwayVpnService.this);
            if (source == Route.PRIVATE) {
                problem = "请检查私人网关配对和证书有效期。";
                gateway = Gateway.load(FastwayVpnService.this);
                if (gateway == null || !Native.validate(identity, gateway.ip, gateway.ports(),
                        gateway.client, gateway.ca)) return;
            }
            problem = "无法创建 VPN 接口。请检查系统 VPN 授权。";
            Builder builder = new Builder().setSession("Fastway").setMtu(1500).setBlocking(false)
                    .addAddress("198.19.255.254", 32).addDnsServer("198.18.0.1").addRoute("0.0.0.0", 0);
            if (source == Route.PROFILE) {
                builder.addAddress("fdfe:dcba:9876::1", 128).addRoute("::", 0);
            }
            AppRouting.apply(FastwayVpnService.this, builder);
            if (cancelled) return;
            try (ParcelFileDescriptor tun = builder.establish()) {
                if (tun == null || cancelled) return;
                problem = source == Route.PRIVATE ? "请检查私人网关端口和证书有效期。"
                        : "无法启动配置。请刷新订阅，检查规则集或清除已失效的固定线路。";
                int result = -1;
                try {
                    result = source == Route.PRIVATE
                            ? Native.runPrivate(directory, identity, id, gateway.ip, gateway.ports(), gateway.client,
                                    gateway.ca, tun.getFd(), reader.getFd(), this::onStage)
                            : Native.runCore(directory, id, tun.getFd(), reader.getFd(), this::onStage);
                } finally {
                    if (started && !cancelled) holdInterface(result);
                }
            }
        }

        private boolean onStage(int attempt) {
            if (cancelled || recoveryDisabled) return false;
            if (attempt > 0 && !GeneralSettings.recovery(FastwayVpnService.this)) return false;
            if (attempt == 0) started = true;
            getMainExecutor().execute(() -> {
                if (session != this || cancelled || recoveryDisabled) return;
                var context = FastwayVpnService.this;
                if (attempt == 0) {
                    TunnelHistory.record(context, state == State.RECOVERING ? Event.RESTORED : Event.CONNECTED);
                    publish(State.ACTIVE);
                    getSystemService(NotificationManager.class).cancel(ALERT);
                    lastNotification = null;
                    updateNotification(activeMessage());
                } else {
                    if (state == State.ACTIVE) TunnelHistory.record(context, Event.INTERRUPTED);
                    TunnelHistory.record(context, switch (attempt) {
                        case 1 -> Event.RETRY_ONE;
                        case 2 -> Event.RETRY_TWO;
                        default -> Event.RETRY_THREE;
                    });
                    publish(State.RECOVERING);
                    updateNotification("转发中断 · 正在恢复（" + attempt + "/3）");
                    if (!GeneralSettings.recovery(context)) stopRecovery();
                }
            });
            return true;
        }

        // Releasing a live interface on a forwarding error can route apps directly.
        // Only a disconnect, revocation or service shutdown releases it.
        private void holdInterface(int result) {
            getMainExecutor().execute(() -> {
                if (session != this || cancelled) return;
                boolean expired = result == Native.EXPIRED;
                failure = (expired ? "网关证书已过期。" : "VPN 转发已停止。")
                        + "已阻止接管的流量。断开后可能恢复直连。";
                Event event = expired ? Event.EXPIRED : recoveryDisabled ? Event.CANCELLED
                        : state == State.RECOVERING ? Event.RECOVERY_FAILED : Event.INTERRUPTED;
                TunnelHistory.record(FastwayVpnService.this, event);
                publish(State.BLOCKED);
                updateNotification(failure);
                alert(failure);
            });
            while (!cancelled) {
                try {
                    released.await();
                } catch (InterruptedException ignored) {
                }
            }
        }

        private void completed() {
            if (session != this) return;
            session = null;
            failure = problem;
            boolean stopped = cancelled;
            cancel();
            if (stopped) TunnelHistory.record(FastwayVpnService.this, Event.DISCONNECTED);
            finish(stopped ? State.IDLE : State.FAILED);
        }
    }
}
