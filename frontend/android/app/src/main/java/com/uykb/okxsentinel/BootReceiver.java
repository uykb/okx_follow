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

        try {
            if (!SecureTokenStore.isEnabled(context)) {
                return;
            }
            String apiBase = SecureTokenStore.getApiBase(context);
            String token = SecureTokenStore.getToken(context);
            if (apiBase.isEmpty() || token == null || token.isEmpty()) {
                return;
            }

            Intent serviceIntent = new Intent(context, AlertForegroundService.class);
            serviceIntent.setAction(AlertForegroundService.ACTION_START);
            ContextCompat.startForegroundService(context, serviceIntent);
        } catch (Exception ex) {
            // Android 14+ may disallow starting dataSync foreground services from BOOT_COMPLETED.
            Log.w(TAG, "Unable to restart AlertForegroundService on " + action + ": " + ex.getMessage());
        }
    }
}
