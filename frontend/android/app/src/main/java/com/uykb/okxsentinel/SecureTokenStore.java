package com.uykb.okxsentinel;

import android.content.Context;
import android.content.SharedPreferences;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;
import android.util.Log;

import androidx.annotation.Nullable;

import java.nio.charset.StandardCharsets;
import java.security.KeyStore;
import java.util.Arrays;

import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/**
 * Single source of truth for sensitive tokens and native security/alert preferences.
 * Encrypts the auth token at rest using an Android Keystore AES-256-GCM key (minSdk 23 safe).
 */
public final class SecureTokenStore {
    private static final String TAG = "SecureTokenStore";

    private static final String ANDROID_KEYSTORE = "AndroidKeyStore";
    private static final String KEY_ALIAS = "okx_sentinel_token_key_v1";
    private static final String CIPHER_TRANSFORMATION = "AES/GCM/NoPadding";
    private static final int GCM_IV_LENGTH = 12;
    private static final int GCM_TAG_BITS = 128;

    private static final String SECURE_PREFS_NAME = "okx_secure_prefs";
    private static final String LEGACY_PREFS_NAME = "okx_alert_prefs";

    private static final String KEY_AUTH_TOKEN_ENC = "auth_token_enc";
    private static final String KEY_AUTH_TOKEN_LEGACY = "auth_token";
    private static final String KEY_API_BASE = "api_base";
    private static final String KEY_ENABLED = "enabled";
    private static final String KEY_LAST_ALERT_ID = "last_alert_id";
    private static final String KEY_BIOMETRIC_ENABLED = "biometric_enabled";
    private static final String KEY_PRIVACY_SCREEN_ENABLED = "privacy_screen_enabled";

    private static final Object LOCK = new Object();
    private static volatile boolean sMigrated = false;

    private SecureTokenStore() {
    }

    private static SharedPreferences getSecurePrefs(Context context) {
        return context.getApplicationContext()
                .getSharedPreferences(SECURE_PREFS_NAME, Context.MODE_PRIVATE);
    }

    private static SharedPreferences getLegacyPrefs(Context context) {
        return context.getApplicationContext()
                .getSharedPreferences(LEGACY_PREFS_NAME, Context.MODE_PRIVATE);
    }

    private static void migrateIfNeeded(Context context) {
        if (sMigrated) {
            return;
        }
        synchronized (LOCK) {
            if (sMigrated) {
                return;
            }
            SharedPreferences secure = getSecurePrefs(context);
            SharedPreferences legacy = getLegacyPrefs(context);
            SharedPreferences.Editor secureEditor = secure.edit();
            SharedPreferences.Editor legacyEditor = legacy.edit();
            boolean secureChanged = false;
            boolean legacyChanged = false;
            boolean migrationComplete = true;

            if (legacy.contains(KEY_AUTH_TOKEN_LEGACY)) {
                String legacyToken = legacy.getString(KEY_AUTH_TOKEN_LEGACY, "");
                String trimmed = legacyToken != null ? legacyToken.trim() : "";
                if (trimmed.isEmpty()) {
                    legacyEditor.remove(KEY_AUTH_TOKEN_LEGACY);
                    legacyChanged = true;
                } else if (secure.contains(KEY_AUTH_TOKEN_ENC)) {
                    // Secure store already holds a newer encrypted token; drop plaintext remnant.
                    legacyEditor.remove(KEY_AUTH_TOKEN_LEGACY);
                    legacyChanged = true;
                } else {
                    String encrypted = encryptLocked(trimmed);
                    if (encrypted != null) {
                        secureEditor.putString(KEY_AUTH_TOKEN_ENC, encrypted);
                        secureChanged = true;
                        legacyEditor.remove(KEY_AUTH_TOKEN_LEGACY);
                        legacyChanged = true;
                    } else {
                        Log.w(TAG, "Failed to migrate legacy auth_token into Keystore; will retry");
                        migrationComplete = false;
                    }
                }
            }

            if (legacy.contains(KEY_API_BASE)) {
                if (!secure.contains(KEY_API_BASE)) {
                    String apiBase = legacy.getString(KEY_API_BASE, "");
                    if (apiBase != null) {
                        secureEditor.putString(KEY_API_BASE, apiBase.trim());
                        secureChanged = true;
                    }
                }
                legacyEditor.remove(KEY_API_BASE);
                legacyChanged = true;
            }

            if (legacy.contains(KEY_ENABLED)) {
                if (!secure.contains(KEY_ENABLED)) {
                    secureEditor.putBoolean(KEY_ENABLED, legacy.getBoolean(KEY_ENABLED, true));
                    secureChanged = true;
                }
                legacyEditor.remove(KEY_ENABLED);
                legacyChanged = true;
            }

            if (legacy.contains(KEY_LAST_ALERT_ID)) {
                if (!secure.contains(KEY_LAST_ALERT_ID)) {
                    secureEditor.putLong(KEY_LAST_ALERT_ID, legacy.getLong(KEY_LAST_ALERT_ID, 0L));
                    secureChanged = true;
                }
                legacyEditor.remove(KEY_LAST_ALERT_ID);
                legacyChanged = true;
            }

            if (secureChanged) {
                if (!secureEditor.commit()) {
                    Log.w(TAG, "Failed to commit migrated secure prefs");
                    migrationComplete = false;
                }
            }
            if (legacyChanged && migrationComplete) {
                legacyEditor.commit();
            }

            sMigrated = migrationComplete;
        }
    }

    private static SecretKey getOrCreateSecretKeyLocked() throws Exception {
        KeyStore keyStore = KeyStore.getInstance(ANDROID_KEYSTORE);
        keyStore.load(null);
        if (keyStore.containsAlias(KEY_ALIAS)) {
            KeyStore.Entry entry = keyStore.getEntry(KEY_ALIAS, null);
            if (entry instanceof KeyStore.SecretKeyEntry) {
                return ((KeyStore.SecretKeyEntry) entry).getSecretKey();
            }
            keyStore.deleteEntry(KEY_ALIAS);
        }

        KeyGenerator keyGenerator = KeyGenerator.getInstance(
                KeyProperties.KEY_ALGORITHM_AES,
                ANDROID_KEYSTORE
        );
        KeyGenParameterSpec spec = new KeyGenParameterSpec.Builder(
                KEY_ALIAS,
                KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT
        )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .setRandomizedEncryptionRequired(true)
                .build();
        keyGenerator.init(spec);
        return keyGenerator.generateKey();
    }

    @Nullable
    private static String encryptLocked(String plaintext) {
        try {
            SecretKey key = getOrCreateSecretKeyLocked();
            Cipher cipher = Cipher.getInstance(CIPHER_TRANSFORMATION);
            cipher.init(Cipher.ENCRYPT_MODE, key);
            byte[] iv = cipher.getIV();
            if (iv == null || iv.length != GCM_IV_LENGTH) {
                throw new IllegalStateException("Unexpected GCM IV length: " + (iv == null ? -1 : iv.length));
            }
            byte[] ciphertext = cipher.doFinal(plaintext.getBytes(StandardCharsets.UTF_8));
            byte[] combined = new byte[GCM_IV_LENGTH + ciphertext.length];
            System.arraycopy(iv, 0, combined, 0, GCM_IV_LENGTH);
            System.arraycopy(ciphertext, 0, combined, GCM_IV_LENGTH, ciphertext.length);
            return Base64.encodeToString(combined, Base64.NO_WRAP);
        } catch (Exception ex) {
            Log.e(TAG, "Failed to encrypt token", ex);
            return null;
        }
    }

    private static final class DecryptResult {
        final String plaintext;
        final boolean permanentFailure;

        DecryptResult(String plaintext, boolean permanentFailure) {
            this.plaintext = plaintext;
            this.permanentFailure = permanentFailure;
        }
    }

    private static DecryptResult decryptLocked(String encoded) {
        try {
            byte[] combined = Base64.decode(encoded, Base64.NO_WRAP);
            if (combined.length <= GCM_IV_LENGTH) {
                return new DecryptResult(null, true);
            }
            byte[] iv = Arrays.copyOfRange(combined, 0, GCM_IV_LENGTH);
            byte[] ciphertext = Arrays.copyOfRange(combined, GCM_IV_LENGTH, combined.length);
            SecretKey key = getOrCreateSecretKeyLocked();
            Cipher cipher = Cipher.getInstance(CIPHER_TRANSFORMATION);
            GCMParameterSpec spec = new GCMParameterSpec(GCM_TAG_BITS, iv);
            cipher.init(Cipher.DECRYPT_MODE, key, spec);
            byte[] plaintext = cipher.doFinal(ciphertext);
            return new DecryptResult(new String(plaintext, StandardCharsets.UTF_8), false);
        } catch (IllegalArgumentException
                | javax.crypto.AEADBadTagException
                | android.security.keystore.KeyPermanentlyInvalidatedException ex) {
            Log.w(TAG, "Permanent token decryption failure: " + ex.getMessage());
            return new DecryptResult(null, true);
        } catch (Exception ex) {
            // Preserve ciphertext on transient Keystore/IPC/locked errors so next unlock can retry.
            Log.w(TAG, "Transient token decryption failure (keeping ciphertext): " + ex.getMessage());
            return new DecryptResult(null, false);
        }
    }

    public static boolean saveToken(Context context, String token) {
        migrateIfNeeded(context);
        String trimmed = token != null ? token.trim() : "";
        if (trimmed.isEmpty()) {
            clearToken(context);
            return true;
        }
        synchronized (LOCK) {
            String encrypted = encryptLocked(trimmed);
            if (encrypted == null) {
                return false;
            }
            boolean saved = getSecurePrefs(context).edit()
                    .putString(KEY_AUTH_TOKEN_ENC, encrypted)
                    .commit();
            if (saved) {
                getLegacyPrefs(context).edit().remove(KEY_AUTH_TOKEN_LEGACY).commit();
            }
            return saved;
        }
    }

    @Nullable
    public static String getToken(Context context) {
        migrateIfNeeded(context);
        synchronized (LOCK) {
            SharedPreferences prefs = getSecurePrefs(context);
            String encoded = prefs.getString(KEY_AUTH_TOKEN_ENC, null);
            if (encoded == null || encoded.isEmpty()) {
                return null;
            }
            DecryptResult res = decryptLocked(encoded);
            if (res.plaintext == null) {
                if (res.permanentFailure) {
                    // Drop permanently unreadable ciphertext so the user can re-authenticate cleanly.
                    prefs.edit().remove(KEY_AUTH_TOKEN_ENC).commit();
                }
                return null;
            }
            String trimmed = res.plaintext.trim();
            return trimmed.isEmpty() ? null : trimmed;
        }
    }

    public static void clearToken(Context context) {
        migrateIfNeeded(context);
        synchronized (LOCK) {
            getSecurePrefs(context).edit()
                    .remove(KEY_AUTH_TOKEN_ENC)
                    .putLong(KEY_LAST_ALERT_ID, 0L)
                    .commit();
            getLegacyPrefs(context).edit()
                    .remove(KEY_AUTH_TOKEN_LEGACY)
                    .remove(KEY_LAST_ALERT_ID)
                    .commit();
        }
    }

    public static void setApiBase(Context context, String apiBase) {
        migrateIfNeeded(context);
        String normalized = normalizeApiBase(apiBase);
        getSecurePrefs(context).edit().putString(KEY_API_BASE, normalized).commit();
    }

    public static String getApiBase(Context context) {
        migrateIfNeeded(context);
        String raw = getSecurePrefs(context).getString(KEY_API_BASE, "");
        return normalizeApiBase(raw);
    }

    public static void setEnabled(Context context, boolean enabled) {
        migrateIfNeeded(context);
        getSecurePrefs(context).edit().putBoolean(KEY_ENABLED, enabled).commit();
    }

    public static boolean isEnabled(Context context) {
        migrateIfNeeded(context);
        return getSecurePrefs(context).getBoolean(KEY_ENABLED, true);
    }

    public static void setLastAlertId(Context context, long alertId) {
        migrateIfNeeded(context);
        getSecurePrefs(context).edit().putLong(KEY_LAST_ALERT_ID, Math.max(0L, alertId)).apply();
    }

    public static long getLastAlertId(Context context) {
        migrateIfNeeded(context);
        return getSecurePrefs(context).getLong(KEY_LAST_ALERT_ID, 0L);
    }

    public static void setBiometricEnabled(Context context, boolean enabled) {
        migrateIfNeeded(context);
        getSecurePrefs(context).edit().putBoolean(KEY_BIOMETRIC_ENABLED, enabled).commit();
    }

    public static boolean isBiometricEnabled(Context context) {
        migrateIfNeeded(context);
        return getSecurePrefs(context).getBoolean(KEY_BIOMETRIC_ENABLED, false);
    }

    public static void setPrivacyScreenEnabled(Context context, boolean enabled) {
        migrateIfNeeded(context);
        getSecurePrefs(context).edit().putBoolean(KEY_PRIVACY_SCREEN_ENABLED, enabled).commit();
    }

    public static boolean isPrivacyScreenEnabled(Context context) {
        migrateIfNeeded(context);
        return getSecurePrefs(context).getBoolean(KEY_PRIVACY_SCREEN_ENABLED, false);
    }

    private static String normalizeApiBase(@Nullable String apiBase) {
        if (apiBase == null) {
            return "";
        }
        String normalized = apiBase.trim();
        while (normalized.endsWith("/")) {
            normalized = normalized.substring(0, normalized.length() - 1);
        }
        return normalized;
    }
}
