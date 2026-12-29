package com.uykb.okxsentinel;

import android.Manifest;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.pm.ServiceInfo;
import android.graphics.Color;
import android.media.AudioAttributes;
import android.media.RingtoneManager;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.Uri;
import android.os.Build;
import android.os.IBinder;
import android.util.Log;

import androidx.annotation.NonNull;
import androidx.annotation.Nullable;
import androidx.core.app.NotificationCompat;
import androidx.core.app.NotificationManagerCompat;
import androidx.core.app.ServiceCompat;
import androidx.core.content.ContextCompat;

import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.Locale;
import java.util.concurrent.ThreadLocalRandom;
import java.util.concurrent.atomic.AtomicLong;

public class AlertForegroundService extends Service {
    private static final String TAG = "AlertForegroundService";

    public static final String ACTION_START = "com.uykb.okxsentinel.action.START_ALERTS";
    public static final String ACTION_STOP = "com.uykb.okxsentinel.action.STOP_ALERTS";

    public static final String EXTRA_ROUTE = "extra_route";
    public static final String EXTRA_ALERT_ID = "extra_alert_id";

    private static final String CHANNEL_SERVICE_LEGACY = "okx_sentinel_service";
    private static final String CHANNEL_SERVICE = "okx_sentinel_service_v2";
    private static final String CHANNEL_ALERTS = "okx_sentinel_alerts";
    private static final String CHANNEL_CRITICAL = "okx_sentinel_critical";
    private static final String NOTIFICATION_GROUP_ALERTS = "com.uykb.okxsentinel.ALERTS";
    private static final int SERVICE_NOTIFICATION_ID = 9001;
    private static final int SUMMARY_NOTIFICATION_ID = 9002;

    private static final long INITIAL_BACKOFF_MS = 2000L;
    private static final long MAX_BACKOFF_MS = 90_000L;
    private static volatile boolean sRunning = false;
    private static volatile int sLastHttpCode = 0;
    private static volatile String sLastError = "";

    private final Object networkWaitLock = new Object();
    private final AtomicLong workerGeneration = new AtomicLong(0L);
    private volatile int lastStartId = -1;
    private volatile boolean stopRequested = false;
    private volatile boolean networkAvailable = true;
    private volatile HttpURLConnection activeConnection = null;
    private Thread workerThread = null;
    private ConnectivityManager connectivityManager = null;
    private ConnectivityManager.NetworkCallback networkCallback = null;
    private boolean networkCallbackRegistered = false;

    public static boolean isRunning() {
        return sRunning;
    }

    public static int getLastHttpCode() {
        return sLastHttpCode;
    }

    public static String getLastError() {
        return sLastError != null ? sLastError : "";
    }

    @Override
    public void onCreate() {
        super.onCreate();
        NativeLogBuffer.init(getApplicationContext());
        NativeLogBuffer.log(TAG, "onCreate");
        createNotificationChannels();
        registerNetworkMonitor();
    }

    @Override
    public int onStartCommand(@Nullable Intent intent, int flags, int startId) {
        if (intent != null && ACTION_STOP.equals(intent.getAction())) {
            NativeLogBuffer.log(TAG, "onStartCommand: ACTION_STOP");
            stopWorkerAndSelf();
            return START_NOT_STICKY;
        }

        startForegroundCompat(buildServiceNotification("实时交易与风控提醒守护中"));

        boolean enabled = SecureTokenStore.isEnabled(this);
        String apiBase = SecureTokenStore.getApiBase(this);
        String token = SecureTokenStore.getToken(this);

        if (!enabled || apiBase.isEmpty() || token == null || token.isEmpty()) {
            NativeLogBuffer.log(
                    TAG,
                    "onStartCommand: stopped (enabled=" + enabled
                            + ", hasApiBase=" + !apiBase.isEmpty()
                            + ", hasToken=" + (token != null && !token.isEmpty()) + ")"
            );
            stopWorkerAndSelf();
            return START_NOT_STICKY;
        }

        sRunning = true;
        stopRequested = false;
        lastStartId = startId;
        AlertWatchdogWorker.schedule(this);
        NativeLogBuffer.log(TAG, "onStartCommand: started (startId=" + startId + ")");
        ensureWorkerStarted();
        return START_STICKY;
    }

    @Override
    public void onTimeout(int startId, int fgsType) {
        Log.w(TAG, "Foreground service timeout reached (startId=" + startId + ", fgsType=" + fgsType + ")");
        NativeLogBuffer.log(TAG, "onTimeout: startId=" + startId + ", fgsType=" + fgsType);
        sLastError = "Android 后台服务达到系统时长上限，已切换巡检保活";
        AlertWatchdogWorker.schedule(this);
        postAlertNotification(
                this,
                9092L,
                "warning",
                "后台实时连接已暂停",
                "已自动切换至定时巡检模式，点击应用可立即恢复实时 SSE 提醒。",
                "/settings"
        );
        stopWorkerAndSelf();
    }

    private void registerNetworkMonitor() {
        connectivityManager = getSystemService(ConnectivityManager.class);
        networkAvailable = isNetworkConnected();
        if (connectivityManager == null || Build.VERSION.SDK_INT < Build.VERSION_CODES.N) {
            return;
        }
        networkCallback = new ConnectivityManager.NetworkCallback() {
            @Override
            public void onAvailable(@NonNull Network network) {
                NativeLogBuffer.log(TAG, "network: available");
                synchronized (networkWaitLock) {
                    networkAvailable = true;
                    networkWaitLock.notifyAll();
                }
            }

            @Override
            public void onLost(@NonNull Network network) {
                boolean connected = isNetworkConnected();
                NativeLogBuffer.log(TAG, "network: lost (connected=" + connected + ")");
                synchronized (networkWaitLock) {
                    networkAvailable = connected;
                }
                if (!connected) {
                    disconnectActive();
                }
            }
        };
        try {
            connectivityManager.registerDefaultNetworkCallback(networkCallback);
            networkCallbackRegistered = true;
        } catch (Exception ex) {
            Log.w(TAG, "Failed to register network callback: " + ex.getMessage());
            NativeLogBuffer.log(TAG, "network: registerCallback failed: " + ex.getMessage());
            networkCallbackRegistered = false;
        }
    }

    private void unregisterNetworkMonitor() {
        if (connectivityManager != null && networkCallback != null && networkCallbackRegistered) {
            try {
                connectivityManager.unregisterNetworkCallback(networkCallback);
            } catch (Exception ignored) {
            }
            networkCallbackRegistered = false;
        }
    }

    private boolean isNetworkConnected() {
        ConnectivityManager cm = connectivityManager;
        if (cm == null) {
            return true;
        }
        try {
            Network active = cm.getActiveNetwork();
            if (active == null) {
                return false;
            }
            NetworkCapabilities caps = cm.getNetworkCapabilities(active);
            return caps != null && caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET);
        } catch (Exception ex) {
            return true;
        }
    }

    private synchronized void ensureWorkerStarted() {
        if (workerThread != null && workerThread.isAlive() && !stopRequested) {
            return;
        }
        final long gen = workerGeneration.incrementAndGet();
        workerThread = new Thread(() -> runSseLoop(gen), "okx-alert-sse-" + gen);
        workerThread.setDaemon(true);
        workerThread.start();
    }

    private synchronized void stopWorkerAndSelf() {
        NativeLogBuffer.log(TAG, "stopWorkerAndSelf");
        workerGeneration.incrementAndGet();
        stopRequested = true;
        sRunning = false;
        synchronized (networkWaitLock) {
            networkWaitLock.notifyAll();
        }
        disconnectActive();
        if (workerThread != null) {
            workerThread.interrupt();
        }
        ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE);
        if (lastStartId >= 0) {
            stopSelf(lastStartId);
        } else {
            stopSelf();
        }
    }

    private void disconnectActive() {
        HttpURLConnection conn = activeConnection;
        if (conn != null) {
            activeConnection = null;
            try {
                conn.disconnect();
            } catch (Exception ignored) {
            }
        }
    }

    private void runSseLoop(final long gen) {
        int attempt = 0;
        while (!stopRequested && workerGeneration.get() == gen) {
            if (!networkAvailable && !isNetworkConnected()) {
                NativeLogBuffer.log(TAG, "sse: waiting for network");
                synchronized (networkWaitLock) {
                    while (!stopRequested && !networkAvailable) {
                        sLastError = "等待网络连接恢复";
                        try {
                            networkWaitLock.wait(30000L);
                        } catch (InterruptedException ignored) {
                            if (stopRequested) {
                                break;
                            }
                        }
                        if (!networkAvailable && isNetworkConnected()) {
                            networkAvailable = true;
                        }
                    }
                }
                if (stopRequested) {
                    break;
                }
                NativeLogBuffer.log(TAG, "sse: network restored");
                attempt = 0;
            }

            boolean enabled = SecureTokenStore.isEnabled(this);
            String apiBase = SecureTokenStore.getApiBase(this);
            String token = SecureTokenStore.getToken(this);
            long lastId = SecureTokenStore.getLastAlertId(this);

            if (!enabled || apiBase.isEmpty() || token == null || token.isEmpty()) {
                NativeLogBuffer.log(TAG, "sse: exiting loop due to missing credentials or disabled");
                break;
            }

            HttpURLConnection conn = null;
            try {
                String streamUrl = apiBase + "/api/v1/alerts/stream?since_id=" + lastId + "&limit=20";
                NativeLogBuffer.log(TAG, "sse: connecting (since_id=" + lastId + ", attempt=" + attempt + ")");
                conn = (HttpURLConnection) new URL(streamUrl).openConnection();
                activeConnection = conn;
                conn.setRequestMethod("GET");
                conn.setRequestProperty("Accept", "text/event-stream");
                conn.setRequestProperty("Cache-Control", "no-cache");
                conn.setRequestProperty("Authorization", "Bearer " + token);
                if (lastId > 0L) {
                    conn.setRequestProperty("Last-Event-ID", String.valueOf(lastId));
                }
                conn.setConnectTimeout(15000);
                conn.setReadTimeout(45000);
                conn.setUseCaches(false);
                conn.setDoInput(true);

                int code = conn.getResponseCode();
                sLastHttpCode = code;
                if (code == HttpURLConnection.HTTP_UNAUTHORIZED) {
                    NativeLogBuffer.log(TAG, "sse: HTTP 401, attempting silent hardware-key renewal");
                    DeviceKeyStore.RenewResult renew = DeviceKeyStore.silentRenewToken(this, token);
                    if (renew.status == DeviceKeyStore.RenewStatus.SUCCESS) {
                        attempt = 0;
                        sLastError = "";
                        continue;
                    }
                    if (renew.status == DeviceKeyStore.RenewStatus.TRANSIENT_ERROR) {
                        sLastError = "Renew transient: " + (renew.error != null ? renew.error : "unknown");
                        throw new IllegalStateException(sLastError);
                    }
                    Log.w(TAG, "Alert SSE returned 401 and silent renewal failed; stopping service");
                    NativeLogBuffer.log(TAG, "sse: HTTP 401 Unauthorized, device auth invalidated");
                    sLastError = "HTTP 401 Unauthorized";
                    SecureTokenStore.clearToken(this);
                    postAlertNotification(
                            this,
                            9091L,
                            "critical",
                            "设备授权已失效",
                            "实时提醒已暂停，请打开应用重新配对设备。",
                            "/login"
                    );
                    AlertBridgePlugin.notifyAuthExpired();
                    break;
                }
                if (code != HttpURLConnection.HTTP_OK) {
                    sLastError = "HTTP " + code;
                    NativeLogBuffer.log(TAG, "sse: unexpected HTTP " + code);
                    throw new IllegalStateException("Unexpected HTTP status: " + code);
                }

                sLastError = "";
                attempt = 0;
                NativeLogBuffer.log(TAG, "sse: connected (HTTP 200)");
                try (BufferedReader reader = new BufferedReader(
                        new InputStreamReader(conn.getInputStream(), StandardCharsets.UTF_8)
                )) {
                    String currentEvent = "";
                    StringBuilder dataBuf = new StringBuilder();
                    String line;
                    while (!stopRequested && (line = reader.readLine()) != null) {
                        if (line.isEmpty()) {
                            if ("alert".equals(currentEvent) && dataBuf.length() > 0) {
                                handleAlertJson(dataBuf.toString());
                            }
                            currentEvent = "";
                            dataBuf.setLength(0);
                            continue;
                        }
                        if (line.startsWith(":")) {
                            continue;
                        }
                        if (line.startsWith("event:")) {
                            currentEvent = line.substring(6).trim();
                        } else if (line.startsWith("data:")) {
                            String chunk = line.substring(5);
                            if (chunk.startsWith(" ")) {
                                chunk = chunk.substring(1);
                            }
                            if (dataBuf.length() > 0) {
                                dataBuf.append('\n');
                            }
                            dataBuf.append(chunk);
                        }
                    }
                    if (!stopRequested) {
                        NativeLogBuffer.log(TAG, "sse: disconnected (EOF)");
                    }
                }
            } catch (Exception ex) {
                if (!stopRequested) {
                    String msg = ex.getMessage();
                    sLastError = (msg != null && !msg.isEmpty()) ? msg : ex.getClass().getSimpleName();
                    Log.w(TAG, "Alert SSE disconnected: " + sLastError);
                    NativeLogBuffer.log(TAG, "sse: disconnected: " + sLastError);
                }
            } finally {
                if (activeConnection == conn) {
                    activeConnection = null;
                }
                if (conn != null) {
                    try {
                        conn.disconnect();
                    } catch (Exception ignored) {
                    }
                }
            }

            if (stopRequested || workerGeneration.get() != gen) {
                break;
            }

            long expMs = INITIAL_BACKOFF_MS * (1L << Math.min(attempt, 6));
            long cappedMs = Math.min(expMs, MAX_BACKOFF_MS);
            long jitterMs = ThreadLocalRandom.current().nextLong(0L, Math.max(250L, cappedMs / 4L));
            long sleepMs = Math.min(cappedMs + jitterMs, MAX_BACKOFF_MS);
            attempt++;
            synchronized (networkWaitLock) {
                if (!stopRequested && workerGeneration.get() == gen) {
                    try {
                        networkWaitLock.wait(sleepMs);
                    } catch (InterruptedException ignored) {
                        if (stopRequested || workerGeneration.get() != gen) {
                            break;
                        }
                    }
                }
            }
        }

        if (workerGeneration.get() == gen) {
            sRunning = false;
            ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE);
            if (lastStartId >= 0) {
                stopSelf(lastStartId);
            } else {
                stopSelf();
            }
        }
    }

    private void handleAlertJson(String jsonText) {
        try {
            JSONObject obj = new JSONObject(jsonText);
            long id = obj.optLong("id", 0L);
            long lastId = SecureTokenStore.getLastAlertId(this);
            if (id > 0L && id <= lastId) {
                return;
            }
            if (id > 0L) {
                SecureTokenStore.setLastAlertId(this, id);
            }

            String severity = obj.optString("severity", "info");
            String title = obj.optString("title", "CoinSent 提醒");
            String body = obj.optString("body", "");
            String route = resolveAlertRoute(obj);
            postAlertNotification(id, severity, title, body, route);
        } catch (Exception ex) {
            Log.w(TAG, "Failed to parse alert payload: " + ex.getMessage());
        }
    }

    static String resolveAlertRoute(String route, String category) {
        String explicitRoute = route != null ? route.trim() : "";
        if (explicitRoute.startsWith("/") && !explicitRoute.startsWith("//")) {
            return explicitRoute;
        }
        String normalizedCategory = category != null ? category.trim().toLowerCase(Locale.ROOT) : "";
        if ("martin".equals(normalizedCategory)) {
            return "/martin";
        }
        if ("copytrade".equals(normalizedCategory) || "risk".equals(normalizedCategory)) {
            return "/copytrade";
        }
        if ("signal".equals(normalizedCategory)) {
            return "/positions";
        }
        return "/alerts";
    }

    private String resolveAlertRoute(JSONObject obj) {
        return resolveAlertRoute(obj.optString("route", ""), obj.optString("category", ""));
    }

    static void postAlertNotification(
            Context ctx,
            long id,
            String severity,
            String title,
            String body,
            String route
    ) {
        if (ctx == null) {
            return;
        }
        ensureNotificationChannels(ctx);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            if (ContextCompat.checkSelfPermission(ctx, Manifest.permission.POST_NOTIFICATIONS)
                    != PackageManager.PERMISSION_GRANTED) {
                return;
            }
        }

        boolean isCritical = "critical".equalsIgnoreCase(severity);
        String channelId = isCritical ? CHANNEL_CRITICAL : CHANNEL_ALERTS;

        Intent openIntent = new Intent(ctx, MainActivity.class);
        openIntent.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        openIntent.putExtra(EXTRA_ROUTE, route);
        openIntent.putExtra(EXTRA_ALERT_ID, id);
        int requestCode = id > 0L
                ? (int) (10000L + (id % 50000L))
                : (int) (10000L + (Math.abs(System.currentTimeMillis()) % 50000L));
        PendingIntent pendingIntent = PendingIntent.getActivity(
                ctx,
                requestCode,
                openIntent,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
        );

        NotificationCompat.Builder builder = new NotificationCompat.Builder(ctx, channelId)
                .setSmallIcon(R.drawable.ic_stat_sentinel)
                .setContentTitle(title)
                .setContentText(body)
                .setStyle(new NotificationCompat.BigTextStyle().bigText(body))
                .setGroup(NOTIFICATION_GROUP_ALERTS)
                .setAutoCancel(true)
                .setContentIntent(pendingIntent)
                .setPriority(NotificationCompat.PRIORITY_HIGH)
                .setCategory(isCritical ? NotificationCompat.CATEGORY_ALARM : NotificationCompat.CATEGORY_EVENT)
                .setDefaults(isCritical
                        ? NotificationCompat.DEFAULT_SOUND | NotificationCompat.DEFAULT_LIGHTS
                        : NotificationCompat.DEFAULT_ALL);

        if (isCritical) {
            builder.setVibrate(new long[]{0L, 350L, 150L, 350L, 150L, 500L});
        }

        int notifyId = id > 0L
                ? (int) (10000L + (id % 50000L))
                : (int) (10000L + (Math.abs(System.currentTimeMillis()) % 50000L));

        if (isCritical || "warning".equalsIgnoreCase(severity) || "/copytrade".equals(route)) {
            Intent pauseIntent = new Intent(ctx, AlertActionReceiver.class);
            pauseIntent.setAction(AlertActionReceiver.ACTION_PAUSE_COPYTRADE);
            pauseIntent.putExtra(AlertActionReceiver.EXTRA_ALERT_ID, id);
            pauseIntent.putExtra(AlertActionReceiver.EXTRA_NOTIFY_ID, notifyId);
            PendingIntent pausePi = PendingIntent.getBroadcast(
                    ctx,
                    notifyId + 200000,
                    pauseIntent,
                    PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
            );
            builder.addAction(0, "暂停跟单", pausePi);
        }
        if (id > 0L && id < 9000L) {
            Intent ackIntent = new Intent(ctx, AlertActionReceiver.class);
            ackIntent.setAction(AlertActionReceiver.ACTION_ACK_ALERT);
            ackIntent.putExtra(AlertActionReceiver.EXTRA_ALERT_ID, id);
            ackIntent.putExtra(AlertActionReceiver.EXTRA_NOTIFY_ID, notifyId);
            PendingIntent ackPi = PendingIntent.getBroadcast(
                    ctx,
                    notifyId + 300000,
                    ackIntent,
                    PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
            );
            builder.addAction(0, "已读", ackPi);
        }
        try {
            NotificationManagerCompat nm = NotificationManagerCompat.from(ctx);
            nm.notify(notifyId, builder.build());

            NotificationCompat.Builder summary = new NotificationCompat.Builder(ctx, CHANNEL_ALERTS)
                    .setSmallIcon(R.drawable.ic_stat_sentinel)
                    .setContentTitle("CoinSent")
                    .setContentText("交易与风控提醒")
                    .setGroup(NOTIFICATION_GROUP_ALERTS)
                    .setGroupSummary(true)
                    .setAutoCancel(true)
                    .setSilent(true);
            nm.notify(SUMMARY_NOTIFICATION_ID, summary.build());
        } catch (SecurityException ex) {
            Log.w(TAG, "Notification permission denied: " + ex.getMessage());
        }
    }

    private void postAlertNotification(long id, String severity, String title, String body, String route) {
        postAlertNotification(this, id, severity, title, body, route);
    }

    private Notification buildServiceNotification(String text) {
        Intent openIntent = new Intent(this, MainActivity.class);
        openIntent.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        PendingIntent pendingIntent = PendingIntent.getActivity(
                this,
                0,
                openIntent,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
        );

        return new NotificationCompat.Builder(this, CHANNEL_SERVICE)
                .setSmallIcon(R.drawable.ic_stat_sentinel_sync)
                .setContentTitle("CoinSent")
                .setContentText(text)
                .setOngoing(true)
                .setSilent(true)
                .setShowWhen(false)
                .setContentIntent(pendingIntent)
                .setPriority(NotificationCompat.PRIORITY_MIN)
                .build();
    }

    private void startForegroundCompat(Notification notification) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            startForeground(
                    SERVICE_NOTIFICATION_ID,
                    notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE
            );
        } else {
            startForeground(SERVICE_NOTIFICATION_ID, notification);
        }
    }

    private void createNotificationChannels() {
        ensureNotificationChannels(this);
    }

    static void ensureNotificationChannels(Context ctx) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O || ctx == null) {
            return;
        }
        NotificationManager manager = ctx.getSystemService(NotificationManager.class);
        if (manager == null) {
            return;
        }

        // Remove legacy IMPORTANCE_LOW service channel so the new IMPORTANCE_MIN channel takes effect cleanly.
        try {
            manager.deleteNotificationChannel(CHANNEL_SERVICE_LEGACY);
        } catch (Exception ignored) {
        }

        NotificationChannel serviceChannel = new NotificationChannel(
                CHANNEL_SERVICE,
                "后台提醒连接状态",
                NotificationManager.IMPORTANCE_MIN
        );
        serviceChannel.setDescription("保持与后端实时告警流的连接");
        serviceChannel.setSound(null, null);
        serviceChannel.enableVibration(false);
        serviceChannel.setShowBadge(false);
        manager.createNotificationChannel(serviceChannel);

        NotificationChannel alertsChannel = new NotificationChannel(
                CHANNEL_ALERTS,
                "交易信号与系统提醒",
                NotificationManager.IMPORTANCE_HIGH
        );
        alertsChannel.setDescription("开仓、加减仓、平仓及日常运行提醒");
        alertsChannel.enableVibration(true);
        manager.createNotificationChannel(alertsChannel);

        NotificationChannel criticalChannel = new NotificationChannel(
                CHANNEL_CRITICAL,
                "风控与故障紧急告警",
                NotificationManager.IMPORTANCE_HIGH
        );
        criticalChannel.setDescription("熔断、轮询异常、下单失败等高优先级告警");
        AudioAttributes alarmAudioAttributes = new AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_ALARM)
                .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                .build();
        Uri alarmSound = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_NOTIFICATION);
        criticalChannel.setSound(alarmSound, alarmAudioAttributes);
        criticalChannel.enableVibration(true);
        criticalChannel.setVibrationPattern(new long[]{0L, 350L, 150L, 350L, 150L, 500L});
        criticalChannel.enableLights(true);
        criticalChannel.setLightColor(Color.RED);
        manager.createNotificationChannel(criticalChannel);
    }

    @Override
    public void onDestroy() {
        NativeLogBuffer.log(TAG, "onDestroy");
        workerGeneration.incrementAndGet();
        stopRequested = true;
        sRunning = false;
        unregisterNetworkMonitor();
        synchronized (networkWaitLock) {
            networkWaitLock.notifyAll();
        }
        disconnectActive();
        if (workerThread != null) {
            workerThread.interrupt();
        }
        super.onDestroy();
    }

    @Nullable
    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
