package com.uykb.okxsentinel;

import android.Manifest;
import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.graphics.Color;
import android.net.Uri;
import android.os.Build;
import android.os.PowerManager;
import android.provider.Settings;
import android.view.Window;
import android.view.WindowManager;

import androidx.annotation.NonNull;
import androidx.biometric.BiometricManager;
import androidx.biometric.BiometricPrompt;
import androidx.core.content.ContextCompat;
import androidx.core.view.WindowCompat;
import androidx.core.view.WindowInsetsControllerCompat;
import androidx.fragment.app.FragmentActivity;

import com.getcapacitor.JSObject;
import com.getcapacitor.PermissionState;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.annotation.CapacitorPlugin;
import com.getcapacitor.annotation.Permission;
import com.getcapacitor.annotation.PermissionCallback;

import org.json.JSONObject;

import java.util.concurrent.atomic.AtomicBoolean;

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
    private static final String EVENT_DEEP_LINK = "deepLink";
    private static final Object ROUTE_LOCK = new Object();

    private static volatile AlertBridgePlugin sInstance = null;
    private static String sPendingRoute = null;

    @Override
    public void load() {
        super.load();
        sInstance = this;
    }

    @Override
    protected void handleOnDestroy() {
        if (sInstance == this) {
            sInstance = null;
        }
        super.handleOnDestroy();
    }

    public static void deliverPendingRoute(String rawRoute) {
        if (rawRoute == null) {
            return;
        }
        String route = rawRoute.trim();
        if (route.isEmpty() || !route.startsWith("/") || route.startsWith("//")) {
            return;
        }

        AlertBridgePlugin instance = sInstance;
        if (instance != null && instance.hasListeners(EVENT_DEEP_LINK)) {
            JSObject payload = new JSObject();
            payload.put("route", route);
            instance.notifyListeners(EVENT_DEEP_LINK, payload);
            return;
        }

        synchronized (ROUTE_LOCK) {
            sPendingRoute = route;
        }
    }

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
    public void saveSecureToken(PluginCall call) {
        String token = call.getString("token", "");
        String trimmed = token != null ? token.trim() : "";
        if (trimmed.isEmpty()) {
            call.reject("token is required");
            return;
        }
        boolean ok = SecureTokenStore.saveToken(getContext(), trimmed);
        if (!ok) {
            call.reject("Failed to encrypt and save token");
            return;
        }
        JSObject ret = new JSObject();
        ret.put("ok", true);
        call.resolve(ret);
    }

    @PluginMethod
    public void getSecureToken(PluginCall call) {
        String token = SecureTokenStore.getToken(getContext());
        JSObject ret = new JSObject();
        ret.put("token", token != null ? token : JSONObject.NULL);
        call.resolve(ret);
    }

    @PluginMethod
    public void clearSecureToken(PluginCall call) {
        SecureTokenStore.clearToken(getContext());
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

        boolean isDebuggable = (getContext().getApplicationInfo().flags & ApplicationInfo.FLAG_DEBUGGABLE) != 0;
        if (!isDebuggable && !isAllowedReleaseApiBase(apiBase)) {
            call.reject("HTTPS is required for non-debug builds");
            return;
        }

        Context ctx = getContext();
        if (!SecureTokenStore.saveToken(ctx, token)) {
            call.reject("Failed to encrypt and save token");
            return;
        }
        SecureTokenStore.setApiBase(ctx, apiBase);
        SecureTokenStore.setEnabled(ctx, true);

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
                && getPermissionState("notifications") != PermissionState.GRANTED) {
            requestPermissionForAlias("notifications", call, "notificationsPermsCallback");
            return;
        }

        launchService(call);
    }

    private boolean isAllowedReleaseApiBase(String apiBase) {
        try {
            Uri uri = Uri.parse(apiBase);
            String scheme = uri.getScheme();
            String host = uri.getHost();
            if (scheme == null || host == null || host.isEmpty()) {
                return false;
            }
            if ("https".equalsIgnoreCase(scheme)) {
                return true;
            }
            if ("http".equalsIgnoreCase(scheme)) {
                return "localhost".equalsIgnoreCase(host) || "127.0.0.1".equals(host);
            }
            return false;
        } catch (Exception ex) {
            return false;
        }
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
        SecureTokenStore.setEnabled(ctx, false);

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
        Context ctx = getContext();
        JSObject ret = new JSObject();
        ret.put("enabled", SecureTokenStore.isEnabled(ctx));
        ret.put("running", AlertForegroundService.isRunning());
        ret.put("permissionGranted", hasNotificationPermission());
        ret.put("lastAlertId", SecureTokenStore.getLastAlertId(ctx));
        ret.put("lastHttpCode", AlertForegroundService.getLastHttpCode());
        ret.put("lastError", AlertForegroundService.getLastError());
        ret.put("ignoringBatteryOptimizations", isIgnoringBatteryOptimizations());
        call.resolve(ret);
    }

    @PluginMethod
    public void setPrivacyScreen(PluginCall call) {
        boolean enabled = call.getBoolean("enabled", false);
        SecureTokenStore.setPrivacyScreenEnabled(getContext(), enabled);

        Activity activity = getActivity();
        if (activity != null) {
            activity.runOnUiThread(() -> {
                Window window = activity.getWindow();
                if (window == null) {
                    return;
                }
                if (enabled) {
                    window.addFlags(WindowManager.LayoutParams.FLAG_SECURE);
                } else {
                    window.clearFlags(WindowManager.LayoutParams.FLAG_SECURE);
                }
            });
        }

        JSObject ret = new JSObject();
        ret.put("enabled", enabled);
        call.resolve(ret);
    }

    @PluginMethod
    public void getSecurityPrefs(PluginCall call) {
        Context ctx = getContext();
        JSObject ret = new JSObject();
        ret.put("biometricAvailable", isBiometricAvailable());
        ret.put("biometricEnabled", SecureTokenStore.isBiometricEnabled(ctx));
        ret.put("privacyScreenEnabled", SecureTokenStore.isPrivacyScreenEnabled(ctx));
        call.resolve(ret);
    }

    @PluginMethod
    public void setBiometricLock(PluginCall call) {
        boolean enabled = call.getBoolean("enabled", false);
        SecureTokenStore.setBiometricEnabled(getContext(), enabled);
        JSObject ret = new JSObject();
        ret.put("enabled", enabled);
        call.resolve(ret);
    }

    @PluginMethod
    public void authenticateBiometric(PluginCall call) {
        int authenticators = getAllowedAuthenticators();
        int authStatus = BiometricManager.from(getContext()).canAuthenticate(authenticators);
        if (authStatus != BiometricManager.BIOMETRIC_SUCCESS) {
            JSObject ret = new JSObject();
            ret.put("authenticated", false);
            ret.put("reason", biometricStatusReason(authStatus));
            call.resolve(ret);
            return;
        }

        Activity activity = getActivity();
        if (!(activity instanceof FragmentActivity)) {
            JSObject ret = new JSObject();
            ret.put("authenticated", false);
            ret.put("reason", "no_activity");
            call.resolve(ret);
            return;
        }

        String title = call.getString("title", "解锁 OKX Sentinel");
        if (title == null || title.trim().isEmpty()) {
            title = "解锁 OKX Sentinel";
        }
        String subtitle = call.getString("subtitle", "");
        final String finalTitle = title.trim();
        final String finalSubtitle = subtitle != null ? subtitle.trim() : "";

        FragmentActivity fragmentActivity = (FragmentActivity) activity;
        AtomicBoolean resolved = new AtomicBoolean(false);

        fragmentActivity.runOnUiThread(() -> {
            try {
                BiometricPrompt prompt = new BiometricPrompt(
                        fragmentActivity,
                        ContextCompat.getMainExecutor(fragmentActivity),
                        new BiometricPrompt.AuthenticationCallback() {
                            @Override
                            public void onAuthenticationSucceeded(
                                    @NonNull BiometricPrompt.AuthenticationResult result
                            ) {
                                if (resolved.compareAndSet(false, true)) {
                                    JSObject ret = new JSObject();
                                    ret.put("authenticated", true);
                                    call.resolve(ret);
                                }
                            }

                            @Override
                            public void onAuthenticationError(int errorCode, @NonNull CharSequence errString) {
                                if (resolved.compareAndSet(false, true)) {
                                    JSObject ret = new JSObject();
                                    ret.put("authenticated", false);
                                    ret.put("reason", errString.length() > 0
                                            ? errString.toString()
                                            : "error_" + errorCode);
                                    call.resolve(ret);
                                }
                            }

                            @Override
                            public void onAuthenticationFailed() {
                                // Keep prompt open for retries.
                            }
                        }
                );

                BiometricPrompt.PromptInfo.Builder promptBuilder = new BiometricPrompt.PromptInfo.Builder()
                        .setTitle(finalTitle)
                        .setAllowedAuthenticators(authenticators);
                if (!finalSubtitle.isEmpty()) {
                    promptBuilder.setSubtitle(finalSubtitle);
                }
                prompt.authenticate(promptBuilder.build());
            } catch (Exception ex) {
                if (resolved.compareAndSet(false, true)) {
                    JSObject ret = new JSObject();
                    ret.put("authenticated", false);
                    ret.put("reason", ex.getMessage() != null ? ex.getMessage() : "biometric_error");
                    call.resolve(ret);
                }
            }
        });
    }

    @PluginMethod
    public void getAppInfo(PluginCall call) {
        Context ctx = getContext();
        String pkg = ctx.getPackageName();
        String versionName = "";
        long versionCode = 0L;
        try {
            PackageInfo info = ctx.getPackageManager().getPackageInfo(pkg, 0);
            if (info.versionName != null) {
                versionName = info.versionName;
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                versionCode = info.getLongVersionCode();
            } else {
                @SuppressWarnings("deprecation")
                int legacyVersionCode = info.versionCode;
                versionCode = legacyVersionCode;
            }
        } catch (PackageManager.NameNotFoundException ignored) {
        }

        JSObject ret = new JSObject();
        ret.put("versionName", versionName);
        ret.put("versionCode", versionCode);
        ret.put("packageName", pkg);
        ret.put("ignoringBatteryOptimizations", isIgnoringBatteryOptimizations());
        call.resolve(ret);
    }

    @PluginMethod
    public void openBatterySettings(PluginCall call) {
        Context ctx = getContext();
        Activity activity = getActivity();
        Context launcher = activity != null ? activity : ctx;
        boolean launched = false;

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M
                && ContextCompat.checkSelfPermission(ctx, Manifest.permission.REQUEST_IGNORE_BATTERY_OPTIMIZATIONS)
                == PackageManager.PERMISSION_GRANTED) {
            try {
                Intent directIntent = new Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS);
                directIntent.setData(Uri.parse("package:" + ctx.getPackageName()));
                if (activity == null) {
                    directIntent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                }
                launcher.startActivity(directIntent);
                launched = true;
            } catch (Exception ignored) {
            }
        }

        if (!launched) {
            try {
                Intent listIntent = new Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS);
                if (activity == null) {
                    listIntent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                }
                launcher.startActivity(listIntent);
                launched = true;
            } catch (Exception ignored) {
            }
        }

        if (!launched) {
            try {
                Intent appIntent = new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS);
                appIntent.setData(Uri.parse("package:" + ctx.getPackageName()));
                if (activity == null) {
                    appIntent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                }
                launcher.startActivity(appIntent);
                launched = true;
            } catch (Exception ignored) {
            }
        }

        JSObject ret = new JSObject();
        ret.put("ok", launched);
        call.resolve(ret);
    }

    @PluginMethod
    public void consumePendingRoute(PluginCall call) {
        String route;
        synchronized (ROUTE_LOCK) {
            route = sPendingRoute;
            sPendingRoute = null;
        }
        JSObject ret = new JSObject();
        ret.put("route", route != null ? route : JSONObject.NULL);
        call.resolve(ret);
    }

    private int getAllowedAuthenticators() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            return BiometricManager.Authenticators.BIOMETRIC_STRONG
                    | BiometricManager.Authenticators.DEVICE_CREDENTIAL;
        }
        return BiometricManager.Authenticators.BIOMETRIC_WEAK
                | BiometricManager.Authenticators.DEVICE_CREDENTIAL;
    }

    private boolean isBiometricAvailable() {
        try {
            return BiometricManager.from(getContext())
                    .canAuthenticate(getAllowedAuthenticators()) == BiometricManager.BIOMETRIC_SUCCESS;
        } catch (Exception ex) {
            return false;
        }
    }

    private String biometricStatusReason(int status) {
        switch (status) {
            case BiometricManager.BIOMETRIC_ERROR_NO_HARDWARE:
                return "no_hardware";
            case BiometricManager.BIOMETRIC_ERROR_HW_UNAVAILABLE:
                return "hw_unavailable";
            case BiometricManager.BIOMETRIC_ERROR_NONE_ENROLLED:
                return "none_enrolled";
            case BiometricManager.BIOMETRIC_ERROR_SECURITY_UPDATE_REQUIRED:
                return "security_update_required";
            case BiometricManager.BIOMETRIC_ERROR_UNSUPPORTED:
                return "unsupported";
            case BiometricManager.BIOMETRIC_STATUS_UNKNOWN:
            default:
                return "unavailable";
        }
    }

    private boolean isIgnoringBatteryOptimizations() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.M) {
            return true;
        }
        try {
            PowerManager pm = getContext().getSystemService(PowerManager.class);
            if (pm == null) {
                return false;
            }
            return pm.isIgnoringBatteryOptimizations(getContext().getPackageName());
        } catch (Exception ex) {
            return false;
        }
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
