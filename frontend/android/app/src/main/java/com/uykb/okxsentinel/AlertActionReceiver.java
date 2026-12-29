package com.uykb.okxsentinel;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

import androidx.core.app.NotificationManagerCompat;

import java.net.HttpURLConnection;
import java.net.URL;

/**
 * Handles quick action buttons from Android notifications and the desktop AppWidget.
 */
public class AlertActionReceiver extends BroadcastReceiver {
    private static final String TAG = "AlertActionReceiver";

    public static final String ACTION_PAUSE_COPYTRADE = "com.uykb.okxsentinel.action.PAUSE_COPYTRADE";
    public static final String ACTION_ACK_ALERT = "com.uykb.okxsentinel.action.ACK_ALERT";
    public static final String EXTRA_ALERT_ID = "extra_alert_id";
    public static final String EXTRA_NOTIFY_ID = "extra_notify_id";

    @Override
    public void onReceive(Context context, Intent intent) {
        if (context == null || intent == null || intent.getAction() == null) {
            return;
        }
        String action = intent.getAction();
        long alertId = intent.getLongExtra(EXTRA_ALERT_ID, 0L);
        int notifyId = intent.getIntExtra(EXTRA_NOTIFY_ID, 0);

        if (notifyId > 0) {
            try {
                NotificationManagerCompat.from(context).cancel(notifyId);
            } catch (Exception ignored) {
            }
        }

        final PendingResult result = goAsync();
        final Context appCtx = context.getApplicationContext();
        new Thread(() -> {
            try {
                String apiBase = SecureTokenStore.getApiBase(appCtx);
                String token = SecureTokenStore.getToken(appCtx);
                if (apiBase.isEmpty() || token == null || token.isEmpty()) {
                    NativeLogBuffer.log(appCtx, TAG, "skip action (missing auth): " + action);
                    return;
                }

                if (ACTION_PAUSE_COPYTRADE.equals(action)) {
                    int code = postEmptyWithRenew(appCtx, apiBase, "/api/v1/copytrade/risk/pause", token);
                    NativeLogBuffer.log(appCtx, TAG, "pause copytrade HTTP " + code);
                    if (code >= 200 && code < 300) {
                        SentinelWidgetProvider.refreshAll(appCtx);
                        AlertForegroundService.postAlertNotification(
                                appCtx,
                                9095L,
                                "info",
                                "已暂停跟单",
                                "仅拦截新开/加仓",
                                "/copytrade"
                        );
                    }
                } else if (ACTION_ACK_ALERT.equals(action) && alertId > 0L) {
                    int code = postEmptyWithRenew(appCtx, apiBase, "/api/v1/alerts/" + alertId + "/ack", token);
                    NativeLogBuffer.log(appCtx, TAG, "ack alert " + alertId + " HTTP " + code);
                }
            } catch (Exception ex) {
                NativeLogBuffer.log(appCtx, TAG, "action error: " + ex.getMessage());
            } finally {
                result.finish();
            }
        }, "okx-alert-action").start();
    }

    private int postEmptyWithRenew(Context appCtx, String apiBase, String path, String token) throws Exception {
        int code = postEmpty(apiBase + path, token);
        if (code == HttpURLConnection.HTTP_UNAUTHORIZED) {
            DeviceKeyStore.RenewResult renewed = DeviceKeyStore.silentRenewToken(appCtx, token);
            if (renewed.status == DeviceKeyStore.RenewStatus.SUCCESS && renewed.token != null && !renewed.token.isEmpty()) {
                NativeLogBuffer.log(appCtx, TAG, "Retrying action after silent token renewal: " + path);
                code = postEmpty(apiBase + path, renewed.token);
            }
        }
        return code;
    }

    private int postEmpty(String urlStr, String token) throws Exception {
        HttpURLConnection conn = null;
        try {
            conn = (HttpURLConnection) new URL(urlStr).openConnection();
            conn.setRequestMethod("POST");
            conn.setDoOutput(false);
            conn.setRequestProperty("Authorization", "Bearer " + token);
            conn.setRequestProperty("Accept", "application/json");
            conn.setConnectTimeout(8000);
            conn.setReadTimeout(8000);
            conn.setUseCaches(false);
            return conn.getResponseCode();
        } finally {
            if (conn != null) {
                conn.disconnect();
            }
        }
    }
}
