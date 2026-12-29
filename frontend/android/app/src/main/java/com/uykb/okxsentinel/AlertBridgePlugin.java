package com.uykb.okxsentinel;

import android.Manifest;
import android.app.Activity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ActivityInfo;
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
import androidx.core.content.FileProvider;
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

import java.io.BufferedInputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.Locale;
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
    private static final String EVENT_AUTH_EXPIRED = "authExpired";
    private static final Object ROUTE_LOCK = new Object();
    private static final int MAX_APK_REDIRECTS = 5;
    private static final String APK_MIME_TYPE = "application/vnd.android.package-archive";
    private static final AtomicBoolean APK_DOWNLOAD_IN_PROGRESS = new AtomicBoolean(false);

    private static volatile AlertBridgePlugin sInstance = null;
    private static String sPendingRoute = null;

    @Override
    public void load() {
        super.load();
        sInstance = this;
        cleanupStaleUpdateApk();
    }

    private void cleanupStaleUpdateApk() {
        try {
            File apk = new File(new File(getContext().getCacheDir(), "updates"), "update.apk");
            if (apk.exists() && System.currentTimeMillis() - apk.lastModified() > 3600_000L) {
                //noinspection ResultOfMethodCallIgnored
                apk.delete();
            }
        } catch (Exception ignored) {
        }
    }

    public static void notifyAuthExpired() {
        AlertBridgePlugin instance = sInstance;
        if (instance != null && instance.hasListeners(EVENT_AUTH_EXPIRED)) {
            instance.notifyListeners(EVENT_AUTH_EXPIRED, new JSObject());
        }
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
    public void getDevicePublicKey(PluginCall call) {
        try {
            String pubKey = DeviceKeyStore.getOrCreatePublicKeyBase64Url();
            JSObject ret = new JSObject();
            ret.put("publicKey", pubKey);
            call.resolve(ret);
        } catch (Exception ex) {
            call.reject("Failed to access device keypair: " + ex.getMessage());
        }
    }

    @PluginMethod
    public void signDeviceChallenge(PluginCall call) {
        String challenge = call.getString("challenge", "");
        String trimmed = challenge != null ? challenge.trim() : "";
        if (trimmed.isEmpty()) {
            call.reject("challenge is required");
            return;
        }
        try {
            String pubKey = DeviceKeyStore.getOrCreatePublicKeyBase64Url();
            String signature = DeviceKeyStore.signChallenge(trimmed);
            JSObject ret = new JSObject();
            ret.put("publicKey", pubKey);
            ret.put("signature", signature);
            call.resolve(ret);
        } catch (Exception ex) {
            call.reject("Failed to sign challenge: " + ex.getMessage());
        }
    }

    @PluginMethod
    public void deleteDeviceKey(PluginCall call) {
        DeviceKeyStore.deleteKeyPair();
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

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
                && !hasNotificationPermission()
                && getPermissionState("notifications") != PermissionState.GRANTED) {
            requestPermissionForAlias("notifications", call, "notificationsPermsCallback");
            return;
        }

        SecureTokenStore.setEnabled(ctx, true);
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
        if (hasNotificationPermission()
                || getPermissionState("notifications") == PermissionState.GRANTED) {
            SecureTokenStore.setEnabled(getContext(), true);
            launchService(call);
            return;
        }
        SecureTokenStore.setEnabled(getContext(), false);
        AlertWatchdogWorker.cancel(getContext());
        JSObject ret = new JSObject();
        ret.put("running", false);
        ret.put("permissionGranted", false);
        call.resolve(ret);
    }

    private void launchService(PluginCall call) {
        try {
            Context ctx = getContext();
            AlertWatchdogWorker.schedule(ctx);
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
        AlertWatchdogWorker.cancel(ctx);

        try {
            Intent intent = new Intent(ctx, AlertForegroundService.class);
            ctx.stopService(intent);
        } catch (Exception ignored) {
        }

        JSObject ret = new JSObject();
        ret.put("running", false);
        call.resolve(ret);
    }

    @PluginMethod
    public void openExternalUrl(PluginCall call) {
        String rawUrl = call.getString("url", "");
        String url = rawUrl != null ? rawUrl.trim() : "";
        if (!(url.startsWith("https://") || url.startsWith("http://"))) {
            call.reject("Only http/https URLs are allowed");
            return;
        }
        try {
            Intent intent = new Intent(Intent.ACTION_VIEW, Uri.parse(url));
            Activity activity = getActivity();
            Context launcher = activity != null ? activity : getContext();
            if (activity == null) {
                intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            }
            launcher.startActivity(intent);
            JSObject ret = new JSObject();
            ret.put("opened", true);
            call.resolve(ret);
        } catch (Exception ex) {
            call.reject("Failed to open external URL: " + ex.getMessage(), ex);
        }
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

        String title = call.getString("title", "解锁 CoinSent");
        if (title == null || title.trim().isEmpty()) {
            title = "解锁 CoinSent";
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

        String abi = (Build.SUPPORTED_ABIS != null && Build.SUPPORTED_ABIS.length > 0)
                ? Build.SUPPORTED_ABIS[0]
                : "arm64-v8a";
        JSObject ret = new JSObject();
        ret.put("versionName", versionName);
        ret.put("versionCode", versionCode);
        ret.put("packageName", pkg);
        ret.put("abi", abi);
        ret.put("ignoringBatteryOptimizations", isIgnoringBatteryOptimizations());
        call.resolve(ret);
    }

    @PluginMethod
    public void openBatterySettings(PluginCall call) {
        String mode = call.getString("mode", "request");
        Context ctx = getContext();
        Activity activity = getActivity();
        Context launcher = activity != null ? activity : ctx;
        boolean launched = false;
        boolean usedDirectDialog = false;

        if (!"app_details".equals(mode)
                && Build.VERSION.SDK_INT >= Build.VERSION_CODES.M
                && !isIgnoringBatteryOptimizations()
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
                usedDirectDialog = true;
            } catch (Exception ex) {
                NativeLogBuffer.log(ctx, "AlertBridge", "Direct battery dialog failed: " + ex.getMessage());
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
            } catch (Exception ex) {
                NativeLogBuffer.log(ctx, "AlertBridge", "App details intent failed: " + ex.getMessage());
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
            } catch (Exception ex) {
                NativeLogBuffer.log(ctx, "AlertBridge", "Battery list intent failed: " + ex.getMessage());
            }
        }

        JSObject ret = new JSObject();
        ret.put("ok", launched);
        ret.put("usedDirectDialog", usedDirectDialog);
        ret.put("ignoringBatteryOptimizations", isIgnoringBatteryOptimizations());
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

    @PluginMethod
    public void getDiagnosticsSummary(PluginCall call) {
        Context ctx = getContext();
        NativeLogBuffer.init(ctx);
        JSObject ret = new JSObject();
        ret.put("summary", NativeLogBuffer.buildDiagnosticsReport(ctx));
        ret.put("crashCount", NativeLogBuffer.getCrashCount(ctx));
        ret.put("logLines", NativeLogBuffer.getLogLineCount());
        call.resolve(ret);
    }

    @PluginMethod
    public void exportDiagnostics(PluginCall call) {
        Context ctx = getContext();
        NativeLogBuffer.init(ctx);
        String summary = NativeLogBuffer.buildDiagnosticsReport(ctx);
        try {
            File dir = NativeLogBuffer.getDiagnosticsDir(ctx);
            File reportFile = new File(dir, "coinsent-diagnostics.txt");
            try (FileOutputStream fos = new FileOutputStream(reportFile, false)) {
                fos.write(summary.getBytes(StandardCharsets.UTF_8));
                fos.flush();
            }

            Uri uri = FileProvider.getUriForFile(
                    ctx,
                    ctx.getPackageName() + ".fileprovider",
                    reportFile
            );
            Intent sendIntent = new Intent(Intent.ACTION_SEND);
            sendIntent.setType("text/plain");
            sendIntent.putExtra(Intent.EXTRA_STREAM, uri);
            sendIntent.putExtra(Intent.EXTRA_SUBJECT, "CoinSent 诊断日志");
            sendIntent.setClipData(ClipData.newRawUri("diagnostics", uri));
            sendIntent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);

            Intent chooser = Intent.createChooser(sendIntent, "导出诊断日志");
            chooser.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
            Activity activity = getActivity();
            Context launcher = activity != null ? activity : ctx;
            if (activity == null) {
                chooser.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            }
            launcher.startActivity(chooser);

            JSObject ret = new JSObject();
            ret.put("exported", true);
            ret.put("summary", summary);
            call.resolve(ret);
        } catch (Exception ex) {
            NativeLogBuffer.log(ctx, "AlertBridge", "exportDiagnostics failed: " + ex.getMessage());
            call.reject("Failed to export diagnostics: " + ex.getMessage(), ex);
        }
    }

    @PluginMethod
    public void downloadAndInstallApk(PluginCall call) {
        Context ctx = getContext().getApplicationContext();
        String rawUrl = call.getString("apkUrl", "");
        String apkUrl = rawUrl != null ? rawUrl.trim() : "";
        String rawSha256 = call.getString("expectedSha256", "");
        String expectedSha256 = rawSha256 != null ? rawSha256.trim().toLowerCase(Locale.US) : "";
        String rawToken = call.getString("authToken", "");
        String authToken = rawToken != null ? rawToken.trim() : "";
        long rawExpectedSize = 0L;
        Object expectedSizeObj = call.getData().opt("expectedSizeBytes");
        if (expectedSizeObj instanceof Number) {
            rawExpectedSize = ((Number) expectedSizeObj).longValue();
        } else if (expectedSizeObj instanceof String) {
            try {
                rawExpectedSize = Long.parseLong(((String) expectedSizeObj).trim());
            } catch (NumberFormatException ignored) {
                rawExpectedSize = 0L;
            }
        }
        final long expectedSizeBytes = Math.max(0L, rawExpectedSize);

        if (apkUrl.isEmpty()) {
            resolveApkResult(call, false, false, "apkUrl is required");
            return;
        }

        boolean isDebuggable = (ctx.getApplicationInfo().flags & ApplicationInfo.FLAG_DEBUGGABLE) != 0;
        if (!isAllowedApkUrl(apkUrl, isDebuggable)) {
            resolveApkResult(
                    call,
                    false,
                    false,
                    isDebuggable ? "Invalid APK URL" : "HTTPS is required for APK updates"
            );
            return;
        }

        if (!isDebuggable && expectedSha256.isEmpty()) {
            resolveApkResult(call, false, false, "Release APK updates require SHA-256 checksum");
            return;
        }

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O
                && !ctx.getPackageManager().canRequestPackageInstalls()) {
            try {
                Intent permIntent = new Intent(
                        Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                        Uri.parse("package:" + ctx.getPackageName())
                );
                Activity activity = getActivity();
                Context launcher = activity != null ? activity : ctx;
                if (activity == null) {
                    permIntent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                }
                launcher.startActivity(permIntent);
            } catch (Exception ex) {
                NativeLogBuffer.log(ctx, "AlertBridge", "Failed to open unknown app sources settings: " + ex.getMessage());
            }
            resolveApkResult(call, false, true, null);
            return;
        }

        if (!APK_DOWNLOAD_IN_PROGRESS.compareAndSet(false, true)) {
            resolveApkResult(call, false, false, "APK download already in progress");
            return;
        }

        Thread worker = new Thread(() -> {
            File tempFile = null;
            try {
                File updatesDir = new File(ctx.getCacheDir(), "updates");
                if (!updatesDir.exists() && !updatesDir.mkdirs()) {
                    throw new IOException("Failed to create updates cache directory");
                }
                tempFile = new File(updatesDir, "update.apk.tmp");
                File targetFile = new File(updatesDir, "update.apk");
                if (tempFile.exists()) {
                    //noinspection ResultOfMethodCallIgnored
                    tempFile.delete();
                }

                NativeLogBuffer.log(ctx, "ApkUpdater", "Downloading APK update");
                emitApkProgress("downloading", 0L, expectedSizeBytes, 0, "正在连接下载源...");
                String actualSha256 = downloadApkFile(apkUrl, tempFile, isDebuggable, authToken, expectedSizeBytes);
                emitApkProgress("verifying", tempFile.length(), tempFile.length(), 100, "正在校验安装包 SHA-256...");
                if (!expectedSha256.isEmpty() && !expectedSha256.equals(actualSha256)) {
                    //noinspection ResultOfMethodCallIgnored
                    tempFile.delete();
                    NativeLogBuffer.log(ctx, "ApkUpdater", "SHA-256 mismatch for downloaded APK");
                    emitApkProgress("error", 0L, 0L, 0, "安装包 SHA-256 校验失败");
                    resolveApkResult(call, false, false, "APK SHA-256 verification failed");
                    return;
                }

                if (targetFile.exists() && !targetFile.delete()) {
                    throw new IOException("Failed to replace previous APK file");
                }
                if (!tempFile.renameTo(targetFile)) {
                    throw new IOException("Failed to finalize downloaded APK file");
                }
                tempFile = null;

                Uri apkUri = FileProvider.getUriForFile(
                        ctx,
                        ctx.getPackageName() + ".fileprovider",
                        targetFile
                );
                Intent installIntent = new Intent(Intent.ACTION_VIEW);
                installIntent.setDataAndType(apkUri, APK_MIME_TYPE);
                installIntent.addFlags(
                        Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_ACTIVITY_NEW_TASK
                );
                emitApkProgress("installing", targetFile.length(), targetFile.length(), 100, "系统安装程序已启动。");
                ctx.startActivity(installIntent);
                NativeLogBuffer.log(ctx, "ApkUpdater", "Launched system installer");
                resolveApkResult(call, true, false, null);
            } catch (Exception ex) {
                if (tempFile != null && tempFile.exists()) {
                    //noinspection ResultOfMethodCallIgnored
                    tempFile.delete();
                }
                String msg = ex.getMessage() != null && !ex.getMessage().isEmpty()
                        ? ex.getMessage()
                        : ex.getClass().getSimpleName();
                NativeLogBuffer.log(ctx, "ApkUpdater", "APK update failed: " + msg);
                emitApkProgress("error", 0L, 0L, 0, msg);
                resolveApkResult(call, false, false, msg);
            } finally {
                APK_DOWNLOAD_IN_PROGRESS.set(false);
            }
        }, "okx-apk-updater");
        worker.setDaemon(true);
        worker.start();
    }

    @PluginMethod
    public void setScreenOrientation(PluginCall call) {
        String rawMode = call.getString("mode", "unspecified");
        String mode = rawMode != null ? rawMode.trim().toLowerCase(Locale.ROOT) : "unspecified";
        final int orientation;
        if ("landscape".equals(mode)) {
            orientation = ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE;
        } else if ("portrait".equals(mode)) {
            orientation = ActivityInfo.SCREEN_ORIENTATION_PORTRAIT;
        } else {
            orientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED;
        }

        Activity activity = getActivity();
        if (activity != null) {
            activity.runOnUiThread(() -> activity.setRequestedOrientation(orientation));
        }

        JSObject ret = new JSObject();
        ret.put("ok", activity != null);
        call.resolve(ret);
    }

    private boolean isAllowedApkUrl(String urlText, boolean isDebuggable) {
        try {
            Uri uri = Uri.parse(urlText);
            String scheme = uri.getScheme();
            String host = uri.getHost();
            if (scheme == null || host == null || host.isEmpty()) {
                return false;
            }
            if ("https".equalsIgnoreCase(scheme)) {
                return true;
            }
            return isDebuggable && "http".equalsIgnoreCase(scheme);
        } catch (Exception ex) {
            return false;
        }
    }

    private void emitApkProgress(
            String stage,
            long downloadedBytes,
            long totalBytes,
            int percent,
            String message
    ) {
        JSObject data = new JSObject();
        data.put("stage", stage);
        data.put("downloadedBytes", downloadedBytes);
        data.put("totalBytes", totalBytes);
        data.put("percent", percent);
        if (message != null && !message.isEmpty()) {
            data.put("message", message);
        }
        notifyListeners("apkDownloadProgress", data);
    }

    static long resolveEffectiveTotalBytes(long contentLength, String headerApkSize, long expectedSizeBytes) {
        if (contentLength > 0L) {
            return contentLength;
        }
        if (headerApkSize != null && !headerApkSize.trim().isEmpty()) {
            try {
                long parsed = Long.parseLong(headerApkSize.trim());
                if (parsed > 0L) {
                    return parsed;
                }
            } catch (NumberFormatException ignored) {
                // fall through to expectedSizeBytes
            }
        }
        return Math.max(0L, expectedSizeBytes);
    }

    static int computeDownloadPercent(long downloadedBytes, long effectiveTotalBytes, boolean finished) {
        if (finished) {
            return 100;
        }
        if (effectiveTotalBytes <= 0L || downloadedBytes <= 0L) {
            return 0;
        }
        return (int) Math.min(99L, (downloadedBytes * 100L) / effectiveTotalBytes);
    }

    private String downloadApkFile(
            String initialUrl,
            File outFile,
            boolean isDebuggable,
            String authToken,
            long expectedSizeBytes
    ) throws Exception {
        String initialHost = new URL(initialUrl).getHost();
        String currentUrl = initialUrl;
        for (int redirect = 0; redirect <= MAX_APK_REDIRECTS; redirect++) {
            if (!isAllowedApkUrl(currentUrl, isDebuggable)) {
                throw new IOException("Disallowed redirect URL scheme");
            }
            URL parsedUrl = new URL(currentUrl);
            HttpURLConnection conn = (HttpURLConnection) parsedUrl.openConnection();
            try {
                conn.setRequestMethod("GET");
                conn.setConnectTimeout(15000);
                conn.setReadTimeout(60000);
                conn.setInstanceFollowRedirects(false);
                conn.setUseCaches(false);
                conn.setDoInput(true);
                conn.setRequestProperty("Accept-Encoding", "identity");
                // Attach Bearer token ONLY on the initial host (never leak across redirects to GitHub/CDN)
                if (authToken != null && !authToken.isEmpty()
                        && initialHost != null && initialHost.equalsIgnoreCase(parsedUrl.getHost())) {
                    conn.setRequestProperty("Authorization", "Bearer " + authToken);
                }

                int code = conn.getResponseCode();
                if (code == HttpURLConnection.HTTP_MOVED_PERM
                        || code == HttpURLConnection.HTTP_MOVED_TEMP
                        || code == HttpURLConnection.HTTP_SEE_OTHER
                        || code == 307
                        || code == 308) {
                    String location = conn.getHeaderField("Location");
                    if (location == null || location.trim().isEmpty()) {
                        throw new IOException("Redirect missing Location header");
                    }
                    currentUrl = new URL(parsedUrl, location.trim()).toString();
                    continue;
                }
                if (code < HttpURLConnection.HTTP_OK || code >= HttpURLConnection.HTTP_MULT_CHOICE) {
                    throw new IOException("Unexpected HTTP status: " + code);
                }

                long contentLength = Build.VERSION.SDK_INT >= Build.VERSION_CODES.N
                        ? conn.getContentLengthLong()
                        : conn.getContentLength();
                long effectiveTotal = resolveEffectiveTotalBytes(
                        contentLength,
                        conn.getHeaderField("X-APK-Size"),
                        expectedSizeBytes
                );
                if (effectiveTotal > 0L) {
                    emitApkProgress("downloading", 0L, effectiveTotal, 0, null);
                }
                MessageDigest digest = MessageDigest.getInstance("SHA-256");
                long totalBytes = 0L;
                long lastEmitMs = 0L;
                int lastEmitPct = -1;
                byte[] buffer = new byte[16 * 1024];
                try (InputStream in = new BufferedInputStream(conn.getInputStream());
                     FileOutputStream out = new FileOutputStream(outFile, false)) {
                    int read;
                    while ((read = in.read(buffer)) != -1) {
                        out.write(buffer, 0, read);
                        digest.update(buffer, 0, read);
                        totalBytes += read;

                        long now = System.currentTimeMillis();
                        int pct = computeDownloadPercent(totalBytes, effectiveTotal, false);
                        if (lastEmitMs == 0L
                                || now - lastEmitMs >= 100L
                                || (effectiveTotal > 0L && pct >= lastEmitPct + 1 && now - lastEmitMs >= 35L)) {
                            lastEmitMs = now;
                            lastEmitPct = pct;
                            long reportedTotal = effectiveTotal > 0L ? Math.max(effectiveTotal, totalBytes) : 0L;
                            emitApkProgress("downloading", totalBytes, reportedTotal, pct, null);
                        }
                    }
                    out.flush();
                }
                if (totalBytes <= 0L) {
                    throw new IOException("Downloaded APK is empty");
                }
                emitApkProgress("downloading", totalBytes, Math.max(effectiveTotal, totalBytes), 100, null);
                return bytesToHex(digest.digest());
            } finally {
                conn.disconnect();
            }
        }
        throw new IOException("Too many redirects while downloading APK");
    }

    private String bytesToHex(byte[] bytes) {
        char[] hexChars = "0123456789abcdef".toCharArray();
        char[] out = new char[bytes.length * 2];
        for (int i = 0; i < bytes.length; i++) {
            int v = bytes[i] & 0xFF;
            out[i * 2] = hexChars[v >>> 4];
            out[i * 2 + 1] = hexChars[v & 0x0F];
        }
        return new String(out);
    }

    private void resolveApkResult(
            PluginCall call,
            boolean started,
            boolean needsInstallPermission,
            String error
    ) {
        JSObject ret = new JSObject();
        ret.put("started", started);
        if (needsInstallPermission) {
            ret.put("needsInstallPermission", true);
        }
        if (error != null && !error.isEmpty()) {
            ret.put("error", error);
        }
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

    @PluginMethod
    public void readClipboard(PluginCall call) {
        Activity activity = getActivity();
        if (activity == null) {
            JSObject out = new JSObject();
            out.put("text", "");
            call.resolve(out);
            return;
        }
        activity.runOnUiThread(() -> {
            try {
                ClipboardManager cm = (ClipboardManager) activity.getSystemService(Context.CLIPBOARD_SERVICE);
                String text = "";
                if (cm != null && cm.hasPrimaryClip()) {
                    ClipData clip = cm.getPrimaryClip();
                    if (clip != null && clip.getItemCount() > 0) {
                        CharSequence cs = clip.getItemAt(0).coerceToText(activity);
                        if (cs != null) {
                            text = cs.toString();
                        }
                    }
                }
                JSObject out = new JSObject();
                out.put("text", text);
                call.resolve(out);
            } catch (Exception ex) {
                call.reject("读取剪贴板失败: " + ex.getMessage(), ex);
            }
        });
    }
}
