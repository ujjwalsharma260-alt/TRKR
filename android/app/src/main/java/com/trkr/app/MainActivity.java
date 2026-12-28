package com.trkr.app;

import android.app.NativeActivity;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.view.View;
import android.view.Window;
import android.view.WindowManager;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.time.OffsetDateTime;
import java.time.format.DateTimeFormatter;
import java.util.Locale;
import java.util.concurrent.atomic.AtomicReference;

/**
 * Main activity that hosts the Slint NativeActivity UI and exposes a thin JNI
 * bridge for file system access, clock queries, and backup/restore through the
 * system save/share and document pickers.
 */
public class MainActivity extends NativeActivity {

    private static final int REQ_BACKUP = 1001;
    private static final int REQ_RESTORE = 1002;
    private static final long MAX_BACKUP_BYTES = 16L * 1024 * 1024 + 1;

    private final Object ioLock = new Object();
    private final AtomicReference<String> pendingResult = new AtomicReference<>(null);
    private String pendingBackupJson = null;

    private Handler mainHandler;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        mainHandler = new Handler(Looper.getMainLooper());

        // Make status/nav bars translucent so Slint paints behind them.
        Window window = getWindow();
        if (window != null) {
            window.addFlags(
                WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS |
                WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN |
                WindowManager.LayoutParams.FLAG_FULLSCREEN
            );
        }
    }

    // ========================================================================
    // JNI-exposed helpers
    // ========================================================================

    /** Absolute path of the app's private files directory. */
    public String trkrFilesDir() {
        return getFilesDir().getAbsolutePath();
    }

    /** Local date/time as YYYY-MM-DDTHH:MM (no seconds). */
    public String trkrNowInfo() {
        return java.time.LocalDateTime.now()
                .format(DateTimeFormatter.ofPattern("yyyy-MM-dd'T'HH:mm", Locale.US));
    }

    /** Current time as an ISO-8601 timestamp with offset (for backup filenames/metadata). */
    public String trkrNowStamp() {
        return OffsetDateTime.now().format(DateTimeFormatter.ISO_OFFSET_DATE_TIME);
    }

    /** Open the system "save as" sheet for writing a backup JSON file. */
    public void trkrBackup(String json, String suggestedName) {
        pendingBackupJson = json;
        runOnUiThread(() -> {
            Intent intent = new Intent(Intent.ACTION_CREATE_DOCUMENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            intent.setType("application/json");
            intent.putExtra(Intent.EXTRA_TITLE, suggestedName);
            intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
            intent.addFlags(Intent.FLAG_GRANT_WRITE_URI_PERMISSION);
            startActivityForResult(intent, REQ_BACKUP);
        });
    }

    /** Retrieve any pending backup result, clearing it. Returns null while in progress. */
    public String takeBackupResult() {
        synchronized (ioLock) {
            String r = pendingResult.getAndSet(null);
            return r != null ? r : null;
        }
    }

    /** Open the system document picker to select a backup file to restore. */
    public void trkrRestore() {
        runOnUiThread(() -> {
            Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            intent.setType("*/*");
            intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
            startActivityForResult(intent, REQ_RESTORE);
        });
    }

    /** Retrieve any pending restore result, clearing it. Returns null while in progress. */
    public String takeRestoreResult() {
        synchronized (ioLock) {
            String r = pendingResult.getAndSet(null);
            return r != null ? r : null;
        }
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);

        if (requestCode == REQ_BACKUP || requestCode == REQ_RESTORE) {
            if (resultCode == RESULT_CANCELED || data == null || data.getData() == null) {
                setPending("cancelled\n");
                pendingBackupJson = null;
                return;
            }

            Uri uri = data.getData();

            if (requestCode == REQ_BACKUP) {
                new Thread(() -> {
                    try {
                        writeJsonToUri(uri, pendingBackupJson);
                        setPending("ok\n");
                    } catch (Exception e) {
                        setPending("error\n" + e.getMessage());
                    } finally {
                        pendingBackupJson = null;
                    }
                }).start();
            } else {
                new Thread(() -> {
                    try {
                        String json = readJsonFromUri(uri);
                        setPending("ok\n" + json);
                    } catch (Exception e) {
                        setPending("error\n" + e.getMessage());
                    }
                }).start();
            }
        }
    }

    // ========================================================================
    // Internal helpers
    // ========================================================================

    private void setPending(String value) {
        synchronized (ioLock) {
            pendingResult.set(value);
        }
    }

    private void writeJsonToUri(Uri uri, String json) throws Exception {
        try (OutputStream out = getContentResolver().openOutputStream(uri)) {
            if (out == null) {
                throw new Exception("Could not open output stream for backup.");
            }
            out.write(json.getBytes(StandardCharsets.UTF_8));
        }
    }

    private String readJsonFromUri(Uri uri) throws Exception {
        try (InputStream in = getContentResolver().openInputStream(uri);
             BufferedReader reader = new BufferedReader(new InputStreamReader(in, StandardCharsets.UTF_8))) {
            StringBuilder sb = new StringBuilder();
            String line;
            long total = 0;
            while ((line = reader.readLine()) != null) {
                total += line.getBytes(StandardCharsets.UTF_8).length + 1;
                if (total > MAX_BACKUP_BYTES) {
                    throw new Exception("This file is too large to be a TRKR backup (the limit is 16 MB).");
                }
                sb.append(line).append('\n');
            }
            return sb.toString();
        }
    }
}
