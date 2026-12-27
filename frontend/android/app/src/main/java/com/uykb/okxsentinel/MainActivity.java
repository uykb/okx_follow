package com.uykb.okxsentinel;

import android.content.Intent;
import android.content.pm.ApplicationInfo;
import android.content.res.Configuration;
import android.graphics.Color;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.view.View;
import android.view.Window;
import android.view.WindowManager;
import android.webkit.WebView;

import androidx.core.graphics.Insets;
import androidx.core.splashscreen.SplashScreen;
import androidx.core.view.ViewCompat;
import androidx.core.view.WindowCompat;
import androidx.core.view.WindowInsetsCompat;
import androidx.core.view.WindowInsetsControllerCompat;

import com.getcapacitor.BridgeActivity;

public class MainActivity extends BridgeActivity {
    @Override
    protected void onCreate(Bundle savedInstanceState) {
        NativeLogBuffer.installCrashHandler(getApplicationContext());
        SplashScreen.installSplashScreen(this);
        registerPlugin(AlertBridgePlugin.class);
        super.onCreate(savedInstanceState);
        WebView.setWebContentsDebuggingEnabled(
                (getApplicationInfo().flags & ApplicationInfo.FLAG_DEBUGGABLE) != 0
        );

        boolean isDark = (getResources().getConfiguration().uiMode
                & Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES;
        int bgColor = Color.parseColor(isDark ? "#0b0e11" : "#f7f8fa");

        Window window = getWindow();
        if (window != null) {
            if (SecureTokenStore.isPrivacyScreenEnabled(this)) {
                window.addFlags(WindowManager.LayoutParams.FLAG_SECURE);
            } else {
                window.clearFlags(WindowManager.LayoutParams.FLAG_SECURE);
            }
            window.getDecorView().setBackgroundColor(bgColor);
            WindowInsetsControllerCompat controller =
                    WindowCompat.getInsetsController(window, window.getDecorView());
            controller.setAppearanceLightStatusBars(!isDark);
            controller.setAppearanceLightNavigationBars(!isDark);
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.VANILLA_ICE_CREAM) {
                window.setStatusBarColor(bgColor);
                window.setNavigationBarColor(bgColor);
            }
        }

        View contentView = findViewById(android.R.id.content);
        if (contentView != null) {
            ViewCompat.setOnApplyWindowInsetsListener(contentView, (view, windowInsets) -> {
                Insets insets = windowInsets.getInsets(
                        WindowInsetsCompat.Type.systemBars()
                                | WindowInsetsCompat.Type.displayCutout()
                                | WindowInsetsCompat.Type.ime()
                );
                view.setPadding(insets.left, insets.top, insets.right, insets.bottom);
                return WindowInsetsCompat.CONSUMED;
            });
            ViewCompat.requestApplyInsets(contentView);
        }

        handleRouteIntent(getIntent());
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        handleRouteIntent(intent);
    }

    private void handleRouteIntent(Intent intent) {
        if (intent == null) {
            return;
        }
        String extraRoute = intent.getStringExtra(AlertForegroundService.EXTRA_ROUTE);
        if (extraRoute != null && !extraRoute.trim().isEmpty()) {
            intent.removeExtra(AlertForegroundService.EXTRA_ROUTE);
            AlertBridgePlugin.deliverPendingRoute(extraRoute);
            return;
        }

        if (Intent.ACTION_VIEW.equals(intent.getAction())) {
            Uri data = intent.getData();
            String scheme = getString(R.string.custom_url_scheme);
            if (data != null && data.getScheme() != null && data.getScheme().equalsIgnoreCase(scheme)) {
                String route = extractDeepLinkRoute(data);
                intent.setData(null);
                if (route != null) {
                    AlertBridgePlugin.deliverPendingRoute(route);
                }
            }
        }
    }

    private String extractDeepLinkRoute(Uri data) {
        String host = data.getHost();
        String path = data.getPath();
        String query = data.getEncodedQuery();

        StringBuilder route = new StringBuilder();
        if (host != null && !host.isEmpty()) {
            route.append('/').append(host);
        }
        if (path != null && !path.isEmpty() && !"/".equals(path)) {
            if (!path.startsWith("/")) {
                route.append('/');
            }
            route.append(path);
        }
        if (route.length() == 0) {
            route.append('/');
        }
        if (query != null && !query.isEmpty()) {
            route.append('?').append(query);
        }
        String result = route.toString();
        return result.startsWith("//") ? null : result;
    }
}
