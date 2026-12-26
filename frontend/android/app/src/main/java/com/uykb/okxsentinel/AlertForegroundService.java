package com.uykb.okxsentinel;

import android.Manifest;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.content.pm.ServiceInfo;
import android.graphics.Color;
import android.os.Build;
import android.os.IBinder;
import android.util.Log;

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

public class AlertForegroundService extends Service {
    private static final String TAG = "AlertForegroundService";

    public static final String PREFS_NAME = "okx_alert_prefs";
    public static final String KEY_API_BASE = "api_base";
    public static final String KEY_AUTH_TOKEN = "auth_token";
    public static final String KEY_LAST_ALERT_ID = "last_alert_id";
    public static final String KEY_ENABLED = "enabled";

    public static final String ACTION_START = "com.uykb.okxsentinel.action.START_ALERTS";
    public static final String ACTION_STOP = "com.uykb.okxsentinel.action.STOP_ALERTS";

    private static final String CHANNEL_SERVICE = "okx_sentinel_service";
    private static final String CHANNEL_ALERTS = "okx_sentinel_alerts";
    private static final String CHANNEL_CRITICAL = "okx_sentinel_critical";
    private static final int SERVICE_NOTIFICATION_ID = 9001;

    private static final long[] RECONNECT_BACKOFF_MS = new long[]{2000L, 5000L, 10000L, 20000L};
    private static volatile boolean sRunning = false;

    private volatile boolean stopRequested = false;
    private volatile HttpURLConnection activeConnection = null;
    private Thread workerThread = null;

    public static boolean isRunning() {
        return sRunning;
    }

    @Override
    public void onCreate() {
        super.onCreate();
        createNotificationChannels();
    }

    @Override
    public int onStartCommand(@Nullable Intent intent, int flags, int startId) {
        if (intent != null && ACTION_STOP.equals(intent.getAction())) {
            stopWorkerAndSelf();
            return START_NOT_STICKY;
        }

        startForegroundCompat(buildServiceNotification("实时交易与风控提醒守护中"));

        SharedPreferences prefs = getSharedPreferences(PREFS_NAME, MODE_PRIVATE);
        String apiBase = prefs.getString(KEY_API_BASE, "").trim();
        String token = prefs.getString(KEY_AUTH_TOKEN, "").trim();
        boolean enabled = prefs.getBoolean(KEY_ENABLED, true);

        if (!enabled || apiBase.isEmpty() || token.isEmpty()) {
            stopWorkerAndSelf();
            return START_NOT_STICKY;
        }

        sRunning = true;
        stopRequested = false;
        ensureWorkerStarted();
        return START_STICKY;
    }

    private synchronized void ensureWorkerStarted() {
        if (workerThread != null && workerThread.isAlive()) {
            return;
        }
        workerThread = new Thread(this::runSseLoop, "okx-alert-sse");
        workerThread.setDaemon(true);
        workerThread.start();
    }

    private void stopWorkerAndSelf() {
        stopRequested = true;
        sRunning = false;
        disconnectActive();
        if (workerThread != null) {
            workerThread.interrupt();
        }
        ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE);
        stopSelf();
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

    private void runSseLoop() {
        int attempt = 0;
        while (!stopRequested) {
            SharedPreferences prefs = getSharedPreferences(PREFS_NAME, MODE_PRIVATE);
            String apiBase = prefs.getString(KEY_API_BASE, "").trim();
            while (apiBase.endsWith("/")) {
                apiBase = apiBase.substring(0, apiBase.length() - 1);
            }
            String token = prefs.getString(KEY_AUTH_TOKEN, "").trim();
            boolean enabled = prefs.getBoolean(KEY_ENABLED, true);
            long lastId = prefs.getLong(KEY_LAST_ALERT_ID, 0L);

            if (!enabled || apiBase.isEmpty() || token.isEmpty()) {
                break;
            }

            HttpURLConnection conn = null;
            try {
                String streamUrl = apiBase + "/api/v1/alerts/stream?since_id=" + lastId + "&limit=20";
                conn = (HttpURLConnection) new URL(streamUrl).openConnection();
                activeConnection = conn;
                conn.setRequestMethod("GET");
                conn.setRequestProperty("Accept", "text/event-stream");
                conn.setRequestProperty("Cache-Control", "no-cache");
                conn.setRequestProperty("Authorization", "Bearer " + token);
                conn.setConnectTimeout(15000);
                conn.setReadTimeout(45000);
                conn.setUseCaches(false);
                conn.setDoInput(true);

                int code = conn.getResponseCode();
                if (code == HttpURLConnection.HTTP_UNAUTHORIZED) {
                    Log.w(TAG, "Alert SSE returned 401; stopping service until next login");
                    prefs.edit().remove(KEY_AUTH_TOKEN).apply();
                    break;
                }
                if (code != HttpURLConnection.HTTP_OK) {
                    throw new IllegalStateException("Unexpected HTTP status: " + code);
                }

                attempt = 0;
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
                }
            } catch (Exception ex) {
                if (!stopRequested) {
                    Log.w(TAG, "Alert SSE disconnected: " + ex.getMessage());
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

            if (stopRequested) {
                break;
            }

            long sleepMs = RECONNECT_BACKOFF_MS[Math.min(attempt, RECONNECT_BACKOFF_MS.length - 1)];
            attempt++;
            try {
                Thread.sleep(sleepMs);
            } catch (InterruptedException ignored) {
                if (stopRequested) {
                    break;
                }
            }
        }

        sRunning = false;
        ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE);
        stopSelf();
    }

    private void handleAlertJson(String jsonText) {
        try {
            JSONObject obj = new JSONObject(jsonText);
            long id = obj.optLong("id", 0L);
            SharedPreferences prefs = getSharedPreferences(PREFS_NAME, MODE_PRIVATE);
            long lastId = prefs.getLong(KEY_LAST_ALERT_ID, 0L);
            if (id > 0L && id <= lastId) {
                return;
            }
            if (id > 0L) {
                prefs.edit().putLong(KEY_LAST_ALERT_ID, id).apply();
            }

            String severity = obj.optString("severity", "info");
            String title = obj.optString("title", "OKX Sentinel 提醒");
            String body = obj.optString("body", "");
            postAlertNotification(id, severity, title, body);
        } catch (Exception ex) {
            Log.w(TAG, "Failed to parse alert payload: " + ex.getMessage());
        }
    }

    private void postAlertNotification(long id, String severity, String title, String body) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            if (ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS)
                    != PackageManager.PERMISSION_GRANTED) {
                return;
            }
        }

        boolean isCritical = "critical".equalsIgnoreCase(severity);
        String channelId = isCritical ? CHANNEL_CRITICAL : CHANNEL_ALERTS;

        Intent openIntent = new Intent(this, MainActivity.class);
        openIntent.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        PendingIntent pendingIntent = PendingIntent.getActivity(
                this,
                (int) (id & 0x7fff),
                openIntent,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
        );

        NotificationCompat.Builder builder = new NotificationCompat.Builder(this, channelId)
                .setSmallIcon(android.R.drawable.ic_popup_reminder)
                .setContentTitle(title)
                .setContentText(body)
                .setStyle(new NotificationCompat.BigTextStyle().bigText(body))
                .setAutoCancel(true)
                .setContentIntent(pendingIntent)
                .setPriority(NotificationCompat.PRIORITY_HIGH)
                .setCategory(isCritical ? NotificationCompat.CATEGORY_ALARM : NotificationCompat.CATEGORY_EVENT)
                .setDefaults(isCritical ? NotificationCompat.DEFAULT_SOUND | NotificationCompat.DEFAULT_LIGHTS : NotificationCompat.DEFAULT_ALL);

        if (isCritical) {
            builder.setVibrate(new long[]{0L, 350L, 150L, 350L, 150L, 500L});
        }

        int notifyId = id > 0L ? (int) (10000L + (id % 50000L)) : (int) (System.currentTimeMillis() & 0x7fffffff);
        try {
            NotificationManagerCompat.from(this).notify(notifyId, builder.build());
        } catch (SecurityException ex) {
            Log.w(TAG, "Notification permission denied: " + ex.getMessage());
        }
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
                .setSmallIcon(android.R.drawable.stat_notify_sync_noanim)
                .setContentTitle("OKX Sentinel")
                .setContentText(text)
                .setOngoing(true)
                .setSilent(true)
                .setShowWhen(false)
                .setContentIntent(pendingIntent)
                .setPriority(NotificationCompat.PRIORITY_LOW)
                .build();
    }

    private void startForegroundCompat(Notification notification) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(
                    SERVICE_NOTIFICATION_ID,
                    notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
            );
        } else {
            startForeground(SERVICE_NOTIFICATION_ID, notification);
        }
    }

    private void createNotificationChannels() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) {
            return;
        }
        NotificationManager manager = getSystemService(NotificationManager.class);
        if (manager == null) {
            return;
        }

        NotificationChannel serviceChannel = new NotificationChannel(
                CHANNEL_SERVICE,
                "后台提醒连接状态",
                NotificationManager.IMPORTANCE_LOW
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
        criticalChannel.enableVibration(true);
        criticalChannel.setVibrationPattern(new long[]{0L, 350L, 150L, 350L, 150L, 500L});
        criticalChannel.enableLights(true);
        criticalChannel.setLightColor(Color.RED);
        manager.createNotificationChannel(criticalChannel);
    }

    @Override
    public void onDestroy() {
        stopRequested = true;
        sRunning = false;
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
