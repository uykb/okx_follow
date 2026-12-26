package com.uykb.okxsentinel;

import android.content.Context;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.os.Build;
import android.os.PowerManager;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.InputStreamReader;
import java.io.PrintWriter;
import java.io.RandomAccessFile;
import java.io.StringWriter;
import java.nio.charset.StandardCharsets;
import java.text.SimpleDateFormat;
import java.util.ArrayDeque;
import java.util.Date;
import java.util.Locale;
import java.util.TimeZone;
import java.util.regex.Pattern;

/**
 * Bounded thread-safe ring buffer for native diagnostics and uncaught crash persistence.
 * Stores rotated files under cache/diagnostics/ and redacts accidental bearer tokens.
 */
public final class NativeLogBuffer {
    private static final int MAX_ENTRIES = 200;
    private static final long MAX_LOG_BYTES = 64L * 1024L;
    private static final long KEEP_LOG_BYTES = 32L * 1024L;
    private static final long MAX_CRASH_BYTES = 64L * 1024L;
    private static final long KEEP_CRASH_BYTES = 32L * 1024L;
    private static final int CRASH_TAIL_BYTES = 8 * 1024;
    private static final String DIAGNOSTICS_DIR = "diagnostics";
    private static final String NATIVE_LOG_FILE = "native.log";
    private static final String CRASH_LOG_FILE = "crash.log";
    private static final String CRASH_HEADER_PREFIX = "=== CRASH ";

    private static final Pattern BEARER_PATTERN =
            Pattern.compile("(?i)Bearer\\s+[A-Za-z0-9._\\-~+/]+=*");

    private static final Object LOCK = new Object();
    private static final ArrayDeque<String> RING_BUFFER = new ArrayDeque<>(MAX_ENTRIES);
    private static final SimpleDateFormat TIMESTAMP_FORMAT = createTimestampFormat();

    private static volatile Context sAppContext = null;
    private static volatile boolean sInitialized = false;
    private static volatile boolean sCrashHandlerInstalled = false;

    private NativeLogBuffer() {
    }

    private static SimpleDateFormat createTimestampFormat() {
        SimpleDateFormat fmt = new SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss.SSS'Z'", Locale.US);
        fmt.setTimeZone(TimeZone.getTimeZone("UTC"));
        return fmt;
    }

    public static void init(Context context) {
        if (context == null) {
            return;
        }
        Context appContext = context.getApplicationContext();
        synchronized (LOCK) {
            sAppContext = appContext;
            if (!sInitialized) {
                sInitialized = true;
                loadTailLocked(new File(getDiagnosticsDir(appContext), NATIVE_LOG_FILE));
            }
        }
    }

    public static File getDiagnosticsDir(Context context) {
        File dir = new File(context.getApplicationContext().getCacheDir(), DIAGNOSTICS_DIR);
        if (!dir.exists()) {
            //noinspection ResultOfMethodCallIgnored
            dir.mkdirs();
        }
        return dir;
    }

    public static void installCrashHandler(Context context) {
        if (context == null) {
            return;
        }
        init(context);
        synchronized (LOCK) {
            if (sCrashHandlerInstalled) {
                return;
            }
            sCrashHandlerInstalled = true;
            final Context appContext = sAppContext;
            final Thread.UncaughtExceptionHandler previousHandler =
                    Thread.getDefaultUncaughtExceptionHandler();
            Thread.setDefaultUncaughtExceptionHandler((thread, throwable) -> {
                try {
                    recordCrash(appContext, thread, throwable);
                } catch (Throwable ignored) {
                } finally {
                    if (previousHandler != null) {
                        previousHandler.uncaughtException(thread, throwable);
                    }
                }
            });
        }
    }

    public static void log(String tag, String message) {
        log(sAppContext, tag, message);
    }

    public static void log(Context context, String tag, String message) {
        if (context != null) {
            init(context);
        }
        String safeTag = (tag != null && !tag.isEmpty()) ? tag : "Native";
        String safeMsg = sanitize(message != null ? message : "");
        synchronized (LOCK) {
            String timestamp = TIMESTAMP_FORMAT.format(new Date());
            String entry = timestamp + " [" + safeTag + "] " + safeMsg;
            if (RING_BUFFER.size() >= MAX_ENTRIES) {
                RING_BUFFER.removeFirst();
            }
            RING_BUFFER.addLast(entry);
            Context appContext = sAppContext;
            if (appContext != null) {
                appendFileLocked(
                        new File(getDiagnosticsDir(appContext), NATIVE_LOG_FILE),
                        entry + "\n",
                        MAX_LOG_BYTES,
                        KEEP_LOG_BYTES,
                        false
                );
            }
        }
    }

    public static int getLogLineCount() {
        synchronized (LOCK) {
            return RING_BUFFER.size();
        }
    }

    public static int getCrashCount(Context context) {
        if (context == null) {
            return 0;
        }
        File crashFile = new File(getDiagnosticsDir(context), CRASH_LOG_FILE);
        if (!crashFile.exists() || crashFile.length() == 0L) {
            return 0;
        }
        int markerCount = 0;
        boolean hasNonEmptyLine = false;
        synchronized (LOCK) {
            try (BufferedReader reader = new BufferedReader(
                    new InputStreamReader(new FileInputStream(crashFile), StandardCharsets.UTF_8)
            )) {
                String line;
                while ((line = reader.readLine()) != null) {
                    if (!line.isEmpty()) {
                        hasNonEmptyLine = true;
                    }
                    if (line.startsWith(CRASH_HEADER_PREFIX)) {
                        markerCount++;
                    }
                }
            } catch (Exception ignored) {
                return 0;
            }
        }
        if (markerCount > 0) {
            return markerCount;
        }
        return hasNonEmptyLine ? 1 : 0;
    }

    public static String buildDiagnosticsReport(Context context) {
        Context appContext = context.getApplicationContext();
        init(appContext);

        String pkg = appContext.getPackageName();
        String versionName = "";
        long versionCode = 0L;
        try {
            PackageInfo info = appContext.getPackageManager().getPackageInfo(pkg, 0);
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

        boolean ignoringBattery = isIgnoringBatteryOptimizations(appContext);
        boolean serviceEnabled = SecureTokenStore.isEnabled(appContext);
        boolean serviceRunning = AlertForegroundService.isRunning();
        int lastHttpCode = AlertForegroundService.getLastHttpCode();
        String lastError = sanitize(AlertForegroundService.getLastError());
        long lastAlertId = SecureTokenStore.getLastAlertId(appContext);
        int crashCount = getCrashCount(appContext);

        String generatedAt;
        StringBuilder recentLogs = new StringBuilder();
        int logCount;
        String crashTail;
        synchronized (LOCK) {
            generatedAt = TIMESTAMP_FORMAT.format(new Date());
            logCount = RING_BUFFER.size();
            for (String line : RING_BUFFER) {
                recentLogs.append(sanitize(line)).append('\n');
            }
            crashTail = readFileTailLocked(
                    new File(getDiagnosticsDir(appContext), CRASH_LOG_FILE),
                    CRASH_TAIL_BYTES
            );
        }

        StringBuilder report = new StringBuilder(2048);
        report.append("OKX Sentinel Android Diagnostics\n");
        report.append("generatedAt: ").append(generatedAt).append('\n');
        report.append("device: ").append(Build.MANUFACTURER).append(' ').append(Build.MODEL).append('\n');
        report.append("android: ").append(Build.VERSION.RELEASE)
                .append(" (SDK ").append(Build.VERSION.SDK_INT).append(")\n");
        report.append("app: ").append(pkg)
                .append(" v").append(versionName)
                .append(" (").append(versionCode).append(")\n");
        report.append("ignoringBatteryOptimizations: ").append(ignoringBattery).append('\n');
        report.append("service.enabled: ").append(serviceEnabled).append('\n');
        report.append("service.running: ").append(serviceRunning).append('\n');
        report.append("service.lastHttpCode: ").append(lastHttpCode).append('\n');
        report.append("service.lastError: ").append(lastError.isEmpty() ? "(none)" : lastError).append('\n');
        report.append("service.lastAlertId: ").append(lastAlertId).append('\n');
        report.append("crashCount: ").append(crashCount).append('\n');
        report.append("logLines: ").append(logCount).append('\n');

        report.append("\n--- Crash Log Tail ---\n");
        if (crashTail.isEmpty()) {
            report.append("(none)\n");
        } else {
            report.append(sanitize(crashTail));
            if (!crashTail.endsWith("\n")) {
                report.append('\n');
            }
        }

        report.append("\n--- Recent Native Logs ---\n");
        if (recentLogs.length() == 0) {
            report.append("(none)\n");
        } else {
            report.append(recentLogs);
        }

        return report.toString();
    }

    private static void recordCrash(Context appContext, Thread thread, Throwable throwable) {
        StringWriter sw = new StringWriter();
        PrintWriter pw = new PrintWriter(sw);
        if (throwable != null) {
            throwable.printStackTrace(pw);
        } else {
            pw.println("Unknown fatal throwable");
        }
        pw.flush();

        String threadName = thread != null ? thread.getName() : "unknown";
        String summary = throwable != null
                ? throwable.getClass().getSimpleName() + ": " + sanitize(String.valueOf(throwable.getMessage()))
                : "Unknown crash";

        synchronized (LOCK) {
            String timestamp = TIMESTAMP_FORMAT.format(new Date());
            String entry = CRASH_HEADER_PREFIX + timestamp + " thread=" + threadName + " ===\n"
                    + sanitize(sw.toString()) + "\n";
            if (appContext != null) {
                File dir = getDiagnosticsDir(appContext);
                appendFileLocked(
                        new File(dir, CRASH_LOG_FILE),
                        entry,
                        MAX_CRASH_BYTES,
                        KEEP_CRASH_BYTES,
                        true
                );
                String logEntry = timestamp + " [Crash] thread=" + threadName + " " + summary;
                if (RING_BUFFER.size() >= MAX_ENTRIES) {
                    RING_BUFFER.removeFirst();
                }
                RING_BUFFER.addLast(logEntry);
                appendFileLocked(
                        new File(dir, NATIVE_LOG_FILE),
                        logEntry + "\n",
                        MAX_LOG_BYTES,
                        KEEP_LOG_BYTES,
                        false
                );
            }
        }
    }

    private static void loadTailLocked(File file) {
        if (!file.exists() || file.length() == 0L) {
            return;
        }
        String tail = readFileTailLocked(file, (int) MAX_LOG_BYTES);
        if (tail.isEmpty()) {
            return;
        }
        String[] lines = tail.split("\\r?\\n");
        for (String line : lines) {
            if (line.isEmpty()) {
                continue;
            }
            if (RING_BUFFER.size() >= MAX_ENTRIES) {
                RING_BUFFER.removeFirst();
            }
            RING_BUFFER.addLast(sanitize(line));
        }
    }

    private static void appendFileLocked(
            File file,
            String content,
            long maxBytes,
            long keepBytes,
            boolean alignToCrashHeader
    ) {
        try {
            File parent = file.getParentFile();
            if (parent != null && !parent.exists()) {
                //noinspection ResultOfMethodCallIgnored
                parent.mkdirs();
            }
            byte[] bytes = content.getBytes(StandardCharsets.UTF_8);
            try (FileOutputStream fos = new FileOutputStream(file, true)) {
                fos.write(bytes);
                fos.flush();
            }
            if (file.length() > maxBytes) {
                truncateFileLocked(file, keepBytes, alignToCrashHeader);
            }
        } catch (Exception ignored) {
        }
    }

    private static void truncateFileLocked(File file, long keepBytes, boolean alignToCrashHeader) {
        try {
            String tail = readFileTailLocked(file, (int) keepBytes);
            if (alignToCrashHeader) {
                int headerIndex = tail.indexOf(CRASH_HEADER_PREFIX);
                if (headerIndex > 0) {
                    tail = tail.substring(headerIndex);
                }
            } else {
                int newlineIndex = tail.indexOf('\n');
                if (newlineIndex >= 0 && newlineIndex + 1 < tail.length()) {
                    tail = tail.substring(newlineIndex + 1);
                }
            }
            try (FileOutputStream fos = new FileOutputStream(file, false)) {
                fos.write(tail.getBytes(StandardCharsets.UTF_8));
                fos.flush();
            }
        } catch (Exception ignored) {
        }
    }

    private static String readFileTailLocked(File file, int maxBytes) {
        if (!file.exists() || file.length() == 0L || maxBytes <= 0) {
            return "";
        }
        try (RandomAccessFile raf = new RandomAccessFile(file, "r")) {
            long fileLen = raf.length();
            int readLen = (int) Math.min(fileLen, maxBytes);
            long startPos = fileLen - readLen;
            raf.seek(startPos);
            byte[] buffer = new byte[readLen];
            raf.readFully(buffer);
            String text = new String(buffer, StandardCharsets.UTF_8);
            if (startPos > 0L) {
                int newlineIndex = text.indexOf('\n');
                if (newlineIndex >= 0 && newlineIndex + 1 < text.length()) {
                    text = text.substring(newlineIndex + 1);
                }
            }
            return text;
        } catch (Exception ignored) {
            return "";
        }
    }

    private static boolean isIgnoringBatteryOptimizations(Context context) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.M) {
            return true;
        }
        try {
            PowerManager pm = context.getSystemService(PowerManager.class);
            return pm != null && pm.isIgnoringBatteryOptimizations(context.getPackageName());
        } catch (Exception ex) {
            return false;
        }
    }

    private static String sanitize(String value) {
        if (value == null || value.isEmpty()) {
            return "";
        }
        return BEARER_PATTERN.matcher(value).replaceAll("Bearer [REDACTED]");
    }
}
