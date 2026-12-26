package com.uykb.okxsentinel;

import android.Manifest;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.graphics.Color;
import android.os.Build;
import android.view.Window;

import androidx.core.content.ContextCompat;
import androidx.core.view.WindowCompat;
import androidx.core.view.WindowInsetsControllerCompat;

import com.getcapacitor.JSObject;
import com.getcapacitor.PermissionState;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.annotation.CapacitorPlugin;
import com.getcapacitor.annotation.Permission;
import com.getcapacitor.annotation.PermissionCallback;

@CapacitorPlugin(
        name = "AlertBridge",
        permissions = {
                @Permission(
                        alias = "notifications",
                        strings = {Manifest.permission.POST_NOTIFICATIONS}
                )
        }
)
public class AlertBridgePlugin extends Plugin {

    @PluginMethod
    public void setSystemBarTheme(PluginCall call) {
        boolean dark = call.getBoolean("dark", false);
        int bgColor = Color.parseColor(dark ? "#0b0e11" : "#f7f8fa");
        if (getActivity() != null) {
            getActivity().runOnUiThread(() -> {
                Window window = getActivity().getWindow();
                if (window == null) {
                    return;
                }
                window.getDecorView().setBackgroundColor(bgColor);
                WindowInsetsControllerCompat controller =
                        WindowCompat.getInsetsController(window, window.getDecorView());
                controller.setAppearanceLightStatusBars(!dark);
                controller.setAppearanceLightNavigationBars(!dark);
                if (Build.VERSION.SDK_INT < Build.VERSION_CODES.VANILLA_ICE_CREAM) {
                    window.setStatusBarColor(bgColor);
                    window.setNavigationBarColor(bgColor);
                }
            });
        }
        JSObject ret = new JSObject();
        ret.put("ok", true);
        call.resolve(ret);
    }

    @PluginMethod
    public void startAlertService(PluginCall call) {
        String apiBase = call.getString("apiBase", "");
        String token = call.getString("token", "");
        if (apiBase == null) apiBase = "";
        if (token == null) token = "";
        apiBase = apiBase.trim();
        while (apiBase.endsWith("/")) {
            apiBase = apiBase.substring(0, apiBase.length() - 1);
        }
        token = token.trim();

        if (apiBase.isEmpty() || token.isEmpty()) {
            call.reject("apiBase and token are required");
            return;
        }

        SharedPreferences prefs = getContext()
                .getSharedPreferences(AlertForegroundService.PREFS_NAME, Context.MODE_PRIVATE);
        prefs.edit()
                .putString(AlertForegroundService.KEY_API_BASE, apiBase)
                .putString(AlertForegroundService.KEY_AUTH_TOKEN, token)
                .putBoolean(AlertForegroundService.KEY_ENABLED, true)
                .apply();

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
                && getPermissionState("notifications") != PermissionState.GRANTED) {
            requestPermissionForAlias("notifications", call, "notificationsPermsCallback");
            return;
        }

        launchService(call);
    }

    @PermissionCallback
    private void notificationsPermsCallback(PluginCall call) {
        if (getPermissionState("notifications") == PermissionState.GRANTED) {
            launchService(call);
            return;
        }
        JSObject ret = new JSObject();
        ret.put("running", false);
        ret.put("permissionGranted", false);
        call.resolve(ret);
    }

    private void launchService(PluginCall call) {
        try {
            Context ctx = getContext();
            Intent intent = new Intent(ctx, AlertForegroundService.class);
            intent.setAction(AlertForegroundService.ACTION_START);
            ContextCompat.startForegroundService(ctx, intent);

            JSObject ret = new JSObject();
            ret.put("running", true);
            ret.put("permissionGranted", hasNotificationPermission());
            call.resolve(ret);
        } catch (Exception ex) {
            call.reject("Failed to start alert service: " + ex.getMessage(), ex);
        }
    }

    @PluginMethod
    public void stopAlertService(PluginCall call) {
        Context ctx = getContext();
        SharedPreferences prefs = ctx.getSharedPreferences(
                AlertForegroundService.PREFS_NAME,
                Context.MODE_PRIVATE
        );
        prefs.edit().putBoolean(AlertForegroundService.KEY_ENABLED, false).apply();

        try {
            Intent intent = new Intent(ctx, AlertForegroundService.class);
            intent.setAction(AlertForegroundService.ACTION_STOP);
            ctx.stopService(intent);
        } catch (Exception ignored) {
        }

        JSObject ret = new JSObject();
        ret.put("running", false);
        call.resolve(ret);
    }

    @PluginMethod
    public void getAlertStatus(PluginCall call) {
        SharedPreferences prefs = getContext()
                .getSharedPreferences(AlertForegroundService.PREFS_NAME, Context.MODE_PRIVATE);
        JSObject ret = new JSObject();
        ret.put("enabled", prefs.getBoolean(AlertForegroundService.KEY_ENABLED, true));
        ret.put("running", AlertForegroundService.isRunning());
        ret.put("permissionGranted", hasNotificationPermission());
        ret.put("lastAlertId", prefs.getLong(AlertForegroundService.KEY_LAST_ALERT_ID, 0L));
        call.resolve(ret);
    }

    private boolean hasNotificationPermission() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
            return true;
        }
        return ContextCompat.checkSelfPermission(
                getContext(),
                Manifest.permission.POST_NOTIFICATIONS
        ) == PackageManager.PERMISSION_GRANTED;
    }
}
