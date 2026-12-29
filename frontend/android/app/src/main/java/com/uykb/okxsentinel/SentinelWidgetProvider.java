package com.uykb.okxsentinel;

import android.app.PendingIntent;
import android.appwidget.AppWidgetManager;
import android.appwidget.AppWidgetProvider;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.graphics.Color;
import android.widget.RemoteViews;

import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.Locale;

/**
 * Minimal desktop status widget displaying realized PnL, active copy positions,
 * Martin grid state, and a one-tap pause action.
 */
public class SentinelWidgetProvider extends AppWidgetProvider {
    private static final String TAG = "SentinelWidget";
    public static final String ACTION_REFRESH = "com.uykb.okxsentinel.action.WIDGET_REFRESH";

    public static final class WidgetData {
        public final String statusText;
        public final int statusColor;
        public final String pnlText;
        public final int pnlColor;
        public final String copyText;
        public final String martinText;
        public final boolean paused;

        public WidgetData(
                String statusText,
                int statusColor,
                String pnlText,
                int pnlColor,
                String copyText,
                String martinText,
                boolean paused
        ) {
            this.statusText = statusText;
            this.statusColor = statusColor;
            this.pnlText = pnlText;
            this.pnlColor = pnlColor;
            this.copyText = copyText;
            this.martinText = martinText;
            this.paused = paused;
        }
    }

    public static WidgetData formatSnapshotFields(
            double realizedPnl,
            int openCount,
            boolean copyEnabled,
            boolean manualPaused,
            boolean circuitBroken,
            boolean martinPaused,
            int martinFilled,
            int martinMax
    ) {
        String statusText;
        int statusColor;
        if (circuitBroken) {
            statusText = "熔断";
            statusColor = 0xFFF6465D;
        } else if (manualPaused) {
            statusText = "暂停";
            statusColor = 0xFFF59E0B;
        } else if (copyEnabled) {
            statusText = "运行";
            statusColor = 0xFF00C076;
        } else {
            statusText = "待命";
            statusColor = 0xFF9CA3AF;
        }

        String pnlText = String.format(Locale.US, "%s%.2fU", realizedPnl >= 0.0 ? "+" : "", realizedPnl);
        int pnlColor = realizedPnl >= 0.0 ? 0xFF00C076 : 0xFFF6465D;
        String copyText = openCount + " 笔";
        String martinText = martinPaused
                ? "暂停"
                : ("L" + martinFilled + "/" + Math.max(1, martinMax));

        return new WidgetData(
                statusText,
                statusColor,
                pnlText,
                pnlColor,
                copyText,
                martinText,
                manualPaused || circuitBroken
        );
    }

    public static WidgetData parseSnapshotJson(String rawJson) {
        try {
            JSONObject root = new JSONObject(rawJson);
            JSONObject data = root.optJSONObject("data");
            if (data == null) {
                return null;
            }
            JSONObject ct = data.optJSONObject("copytrade");
            JSONObject mt = data.optJSONObject("martin");
            double pnl = ct != null ? ct.optDouble("realized_pnl", 0.0) : 0.0;
            int openCount = ct != null ? ct.optInt("open_count", 0) : 0;
            boolean enabled = ct != null && ct.optBoolean("enabled", false);
            boolean manualPaused = ct != null && ct.optBoolean("manual_paused", false);
            boolean circuitBroken = ct != null && ct.optBoolean("circuit_broken", false);
            boolean martinPaused = mt != null && mt.optBoolean("paused", true);
            int filled = mt != null ? mt.optInt("filled_levels", 0) : 0;
            int max = mt != null ? mt.optInt("max_levels", 9) : 9;
            return formatSnapshotFields(pnl, openCount, enabled, manualPaused, circuitBroken, martinPaused, filled, max);
        } catch (Exception ex) {
            return null;
        }
    }

    public static void refreshAll(Context context) {
        AppWidgetManager mgr = AppWidgetManager.getInstance(context);
        int[] ids = mgr.getAppWidgetIds(new ComponentName(context, SentinelWidgetProvider.class));
        if (ids != null && ids.length > 0) {
            Intent update = new Intent(context, SentinelWidgetProvider.class);
            update.setAction(AppWidgetManager.ACTION_APPWIDGET_UPDATE);
            update.putExtra(AppWidgetManager.EXTRA_APPWIDGET_IDS, ids);
            context.sendBroadcast(update);
        }
    }

    @Override
    public void onReceive(Context context, Intent intent) {
        super.onReceive(context, intent);
        if (intent != null && ACTION_REFRESH.equals(intent.getAction())) {
            AppWidgetManager mgr = AppWidgetManager.getInstance(context);
            int[] ids = mgr.getAppWidgetIds(new ComponentName(context, SentinelWidgetProvider.class));
            if (ids != null && ids.length > 0) {
                onUpdate(context, mgr, ids);
            }
        }
    }

    @Override
    public void onUpdate(Context context, AppWidgetManager manager, int[] appWidgetIds) {
        final Context appCtx = context.getApplicationContext();
        final PendingResult pending = goAsync();
        new Thread(() -> {
            try {
                WidgetData data = fetchSnapshot(appCtx);
                for (int id : appWidgetIds) {
                    updateWidget(appCtx, manager, id, data);
                }
            } finally {
                pending.finish();
            }
        }, "okx-widget-update").start();
    }

    private WidgetData fetchSnapshot(Context ctx) {
        String apiBase = SecureTokenStore.getApiBase(ctx);
        String token = SecureTokenStore.getToken(ctx);
        if (apiBase.isEmpty() || token == null || token.isEmpty()) {
            return null;
        }
        HttpURLConnection conn = null;
        try {
            conn = (HttpURLConnection) new URL(apiBase + "/api/v1/app/snapshot").openConnection();
            conn.setRequestMethod("GET");
            conn.setRequestProperty("Authorization", "Bearer " + token);
            conn.setRequestProperty("Accept", "application/json");
            conn.setConnectTimeout(8000);
            conn.setReadTimeout(8000);
            conn.setUseCaches(false);
            int code = conn.getResponseCode();
            if (code == HttpURLConnection.HTTP_UNAUTHORIZED) {
                DeviceKeyStore.RenewResult renew = DeviceKeyStore.silentRenewToken(ctx, token);
                if (renew.status == DeviceKeyStore.RenewStatus.SUCCESS && renew.token != null) {
                    conn.disconnect();
                    conn = (HttpURLConnection) new URL(apiBase + "/api/v1/app/snapshot").openConnection();
                    conn.setRequestMethod("GET");
                    conn.setRequestProperty("Authorization", "Bearer " + renew.token);
                    conn.setRequestProperty("Accept", "application/json");
                    conn.setConnectTimeout(8000);
                    conn.setReadTimeout(8000);
                    conn.setUseCaches(false);
                    code = conn.getResponseCode();
                }
            }
            if (code != HttpURLConnection.HTTP_OK) {
                return null;
            }
            StringBuilder sb = new StringBuilder();
            try (BufferedReader br = new BufferedReader(
                    new InputStreamReader(conn.getInputStream(), StandardCharsets.UTF_8)
            )) {
                String line;
                while ((line = br.readLine()) != null) {
                    sb.append(line);
                }
            }
            return parseSnapshotJson(sb.toString());
        } catch (Exception ex) {
            NativeLogBuffer.log(ctx, TAG, "fetch failed: " + ex.getMessage());
            return null;
        } finally {
            if (conn != null) {
                conn.disconnect();
            }
        }
    }

    private void updateWidget(Context ctx, AppWidgetManager mgr, int widgetId, WidgetData data) {
        RemoteViews views = new RemoteViews(ctx.getPackageName(), R.layout.widget_sentinel);

        Intent openApp = new Intent(ctx, MainActivity.class);
        openApp.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        PendingIntent openPi = PendingIntent.getActivity(
                ctx,
                1001,
                openApp,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
        );
        views.setOnClickPendingIntent(R.id.widget_root, openPi);

        Intent refreshIntent = new Intent(ctx, SentinelWidgetProvider.class);
        refreshIntent.setAction(ACTION_REFRESH);
        PendingIntent refreshPi = PendingIntent.getBroadcast(
                ctx,
                1002,
                refreshIntent,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
        );
        views.setOnClickPendingIntent(R.id.widget_btn_refresh, refreshPi);

        Intent pauseIntent = new Intent(ctx, AlertActionReceiver.class);
        pauseIntent.setAction(AlertActionReceiver.ACTION_PAUSE_COPYTRADE);
        PendingIntent pausePi = PendingIntent.getBroadcast(
                ctx,
                1003,
                pauseIntent,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
        );
        views.setOnClickPendingIntent(R.id.widget_btn_pause, pausePi);

        if (data != null) {
            views.setTextViewText(R.id.widget_status, data.statusText);
            views.setTextColor(R.id.widget_status, data.statusColor);
            views.setTextViewText(R.id.widget_pnl, data.pnlText);
            views.setTextColor(R.id.widget_pnl, data.pnlColor);
            views.setTextViewText(R.id.widget_copy_count, data.copyText);
            views.setTextViewText(R.id.widget_martin_state, data.martinText);
            views.setTextViewText(R.id.widget_btn_pause, data.paused ? "已暂停" : "暂停跟单");
        } else {
            views.setTextViewText(R.id.widget_status, "离线");
            views.setTextColor(R.id.widget_status, Color.parseColor("#9CA3AF"));
            views.setTextViewText(R.id.widget_pnl, "--");
            views.setTextColor(R.id.widget_pnl, Color.WHITE);
            views.setTextViewText(R.id.widget_copy_count, "--");
            views.setTextViewText(R.id.widget_martin_state, "--");
            views.setTextViewText(R.id.widget_btn_pause, "暂停跟单");
        }

        mgr.updateAppWidget(widgetId, views);
    }
}
