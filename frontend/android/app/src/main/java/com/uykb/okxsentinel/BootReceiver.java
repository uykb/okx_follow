package com.uykb.okxsentinel;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.util.Log;

import androidx.core.content.ContextCompat;

/**
 * Restarts AlertForegroundService after device reboot or app update when alert monitoring
 * is enabled and credentials are present. Guards against Android 14+ background FGS limits.
 */
public class BootReceiver extends BroadcastReceiver {
    private static final String TAG = "BootReceiver";

    @Override
    public void onReceive(Context context, Intent intent) {
        if (context == null || intent == null) {
            return;
        }
        String action = intent.getAction();
        if (!Intent.ACTION_BOOT_COMPLETED.equals(action)
                && !Intent.ACTION_MY_PACKAGE_REPLACED.equals(action)) {
            return;
        }

        NativeLogBuffer.init(context);
        try {
            if (!SecureTokenStore.isEnabled(context)) {
                return;
            }
            String apiBase = SecureTokenStore.getApiBase(context);
            String token = SecureTokenStore.getToken(context);
            if (apiBase.isEmpty() || token == null || token.isEmpty()) {
                return;
            }

            // Always schedule periodic fallback watchdog so alerts survive Android 15 FGS limits.
            AlertWatchdogWorker.schedule(context);

            Intent serviceIntent = new Intent(context, AlertForegroundService.class);
            serviceIntent.setAction(AlertForegroundService.ACTION_START);
            ContextCompat.startForegroundService(context, serviceIntent);
        } catch (Exception ex) {
            // Android 15 may disallow starting FGS from BOOT_COMPLETED; fallback to notification + WorkManager.
            Log.w(TAG, "Unable to restart AlertForegroundService on " + action + ": " + ex.getMessage());
            NativeLogBuffer.log(context, TAG, "FGS restart blocked on " + action + ": " + ex.getMessage());
            AlertForegroundService.postAlertNotification(
                    context,
                    9093L,
                    "info",
                    "设备已重启，点击恢复实时推送",
                    "系统限制开机后台长连接，点击打开应用即可恢复毫秒级提醒。",
                    "/"
            );
        }
    }
}
