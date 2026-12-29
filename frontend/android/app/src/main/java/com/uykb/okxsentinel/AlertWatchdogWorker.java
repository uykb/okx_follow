package com.uykb.okxsentinel;

import android.content.Context;

import androidx.annotation.NonNull;
import androidx.work.Constraints;
import androidx.work.ExistingPeriodicWorkPolicy;
import androidx.work.NetworkType;
import androidx.work.PeriodicWorkRequest;
import androidx.work.WorkManager;
import androidx.work.Worker;
import androidx.work.WorkerParameters;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.TimeUnit;

/**
 * Periodic WorkManager fallback watchdog that polls missed alerts whenever
 * AlertForegroundService is stopped by OS limits (e.g., Android 15 Doze / reboot).
 */
public class AlertWatchdogWorker extends Worker {
    private static final String TAG = "AlertWatchdogWorker";
    public static final String UNIQUE_WORK_NAME = "okx_sentinel_alert_watchdog";

    public AlertWatchdogWorker(@NonNull Context context, @NonNull WorkerParameters params) {
        super(context, params);
    }

    public static void schedule(@NonNull Context context) {
        try {
            Constraints constraints = new Constraints.Builder()
                    .setRequiredNetworkType(NetworkType.CONNECTED)
                    .build();
            PeriodicWorkRequest req = new PeriodicWorkRequest.Builder(
                    AlertWatchdogWorker.class,
                    15,
                    TimeUnit.MINUTES
            )
                    .setConstraints(constraints)
                    .build();
            WorkManager.getInstance(context.getApplicationContext())
                    .enqueueUniquePeriodicWork(
                            UNIQUE_WORK_NAME,
                            ExistingPeriodicWorkPolicy.KEEP,
                            req
                    );
        } catch (Exception ex) {
            NativeLogBuffer.log(context, TAG, "schedule failed: " + ex.getMessage());
        }
    }

    public static void cancel(@NonNull Context context) {
        try {
            WorkManager.getInstance(context.getApplicationContext())
                    .cancelUniqueWork(UNIQUE_WORK_NAME);
        } catch (Exception ex) {
            NativeLogBuffer.log(context, TAG, "cancel failed: " + ex.getMessage());
        }
    }

    @NonNull
    @Override
    public Result doWork() {
        Context ctx = getApplicationContext();
        NativeLogBuffer.init(ctx);

        if (!SecureTokenStore.isEnabled(ctx)) {
            return Result.success();
        }
        if (AlertForegroundService.isRunning()) {
            return Result.success();
        }

        String apiBase = SecureTokenStore.getApiBase(ctx);
        String token = SecureTokenStore.getToken(ctx);
        if (apiBase.isEmpty() || token == null || token.isEmpty()) {
            return Result.success();
        }

        long lastId = SecureTokenStore.getLastAlertId(ctx);
        HttpURLConnection conn = null;
        try {
            String pollUrl = apiBase + "/api/v1/alerts?since_id=" + lastId + "&limit=10";
            conn = (HttpURLConnection) new URL(pollUrl).openConnection();
            conn.setRequestMethod("GET");
            conn.setRequestProperty("Accept", "application/json");
            conn.setRequestProperty("Authorization", "Bearer " + token);
            conn.setConnectTimeout(10000);
            conn.setReadTimeout(10000);
            conn.setUseCaches(false);

            int code = conn.getResponseCode();
            if (code == HttpURLConnection.HTTP_UNAUTHORIZED) {
                DeviceKeyStore.RenewResult renew = DeviceKeyStore.silentRenewToken(ctx, token);
                if (renew.status == DeviceKeyStore.RenewStatus.SUCCESS && renew.token != null) {
                    conn.disconnect();
                    conn = (HttpURLConnection) new URL(pollUrl).openConnection();
                    conn.setRequestMethod("GET");
                    conn.setRequestProperty("Accept", "application/json");
                    conn.setRequestProperty("Authorization", "Bearer " + renew.token);
                    conn.setConnectTimeout(10000);
                    conn.setReadTimeout(10000);
                    conn.setUseCaches(false);
                    code = conn.getResponseCode();
                } else if (renew.status == DeviceKeyStore.RenewStatus.TRANSIENT_ERROR) {
                    NativeLogBuffer.log(ctx, TAG, "watchdog renew transient failure: " + renew.error);
                    return Result.retry();
                } else {
                    NativeLogBuffer.log(ctx, TAG, "watchdog HTTP 401; device auth invalidated");
                    SecureTokenStore.clearToken(ctx);
                    AlertForegroundService.postAlertNotification(
                            ctx,
                            9091L,
                            "critical",
                            "设备授权已失效",
                            "后台提醒已暂停，请打开应用重新配对设备。",
                            "/login"
                    );
                    AlertBridgePlugin.notifyAuthExpired();
                    return Result.success();
                }
            }
            if (code != HttpURLConnection.HTTP_OK) {
                NativeLogBuffer.log(ctx, TAG, "watchdog HTTP " + code);
                return Result.retry();
            }

            StringBuilder body = new StringBuilder();
            try (BufferedReader reader = new BufferedReader(
                    new InputStreamReader(conn.getInputStream(), StandardCharsets.UTF_8)
            )) {
                String line;
                while ((line = reader.readLine()) != null) {
                    body.append(line);
                }
            }

            JSONObject root = new JSONObject(body.toString());
            JSONObject data = root.optJSONObject("data");
            JSONArray items = data != null ? data.optJSONArray("items") : null;
            if (items == null || items.length() == 0) {
                return Result.success();
            }

            long newest = lastId;
            for (int i = 0; i < items.length(); i++) {
                JSONObject item = items.optJSONObject(i);
                if (item == null) continue;
                long id = item.optLong("id", 0L);
                if (id > 0L && id <= lastId) continue;
                if (id > newest) newest = id;
                String severity = item.optString("severity", "info");
                String title = item.optString("title", "CoinSent 提醒");
                String msgBody = item.optString("body", "");
                String route = AlertForegroundService.resolveAlertRoute(
                        item.optString("route", ""),
                        item.optString("category", "")
                );
                AlertForegroundService.postAlertNotification(ctx, id, severity, title, msgBody, route);
            }
            if (newest > lastId) {
                SecureTokenStore.setLastAlertId(ctx, newest);
            }
            return Result.success();
        } catch (Exception ex) {
            NativeLogBuffer.log(ctx, TAG, "watchdog error: " + ex.getMessage());
            return Result.retry();
        } finally {
            if (conn != null) {
                try {
                    conn.disconnect();
                } catch (Exception ignored) {
                }
            }
        }
    }
}
