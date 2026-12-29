package com.uykb.okxsentinel;

import android.content.Context;
import android.content.pm.PackageInfo;
import android.os.Build;
import android.provider.Settings;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;
import android.util.Log;

import androidx.annotation.Nullable;

import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.math.BigInteger;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.KeyPairGenerator;
import java.security.KeyStore;
import java.security.PrivateKey;
import java.security.PublicKey;
import java.security.Signature;
import java.security.interfaces.ECPublicKey;
import java.security.spec.ECGenParameterSpec;
import java.security.spec.ECPoint;

/**
 * Manages a non-exportable hardware-backed ECDSA P-256 device keypair in AndroidKeyStore
 * (without user-auth requirement so background alert services and widgets can silently renew tokens).
 */
public final class DeviceKeyStore {
    private static final String TAG = "DeviceKeyStore";
    private static final String ANDROID_KEYSTORE = "AndroidKeyStore";
    private static final String KEY_ALIAS = "okx_sentinel_device_ec_v1";
    private static final String CHALLENGE_PREFIX = "coinsent-auth-v1:";

    private static final Object KEY_LOCK = new Object();
    private static final Object RENEW_LOCK = new Object();

    private DeviceKeyStore() {
    }

    public enum RenewStatus {
        SUCCESS,
        UNAUTHORIZED,
        TRANSIENT_ERROR
    }

    public static final class RenewResult {
        public final RenewStatus status;
        @Nullable
        public final String token;
        @Nullable
        public final String error;

        private RenewResult(RenewStatus status, @Nullable String token, @Nullable String error) {
            this.status = status;
            this.token = token;
            this.error = error;
        }

        public static RenewResult success(String token) {
            return new RenewResult(RenewStatus.SUCCESS, token, null);
        }

        public static RenewResult unauthorized(String error) {
            return new RenewResult(RenewStatus.UNAUTHORIZED, null, error);
        }

        public static RenewResult transientError(String error) {
            return new RenewResult(RenewStatus.TRANSIENT_ERROR, null, error);
        }
    }

    public static boolean hasKeyPair() {
        synchronized (KEY_LOCK) {
            try {
                KeyStore ks = KeyStore.getInstance(ANDROID_KEYSTORE);
                ks.load(null);
                return ks.containsAlias(KEY_ALIAS);
            } catch (Exception ex) {
                Log.w(TAG, "Failed checking device keypair: " + ex.getMessage());
                return false;
            }
        }
    }

    private static KeyStore.PrivateKeyEntry getOrCreateEntryLocked() throws Exception {
        KeyStore ks = KeyStore.getInstance(ANDROID_KEYSTORE);
        ks.load(null);
        if (ks.containsAlias(KEY_ALIAS)) {
            KeyStore.Entry entry = ks.getEntry(KEY_ALIAS, null);
            if (entry instanceof KeyStore.PrivateKeyEntry) {
                return (KeyStore.PrivateKeyEntry) entry;
            }
            ks.deleteEntry(KEY_ALIAS);
        }

        KeyPairGenerator kpg = KeyPairGenerator.getInstance(
                KeyProperties.KEY_ALGORITHM_EC,
                ANDROID_KEYSTORE
        );
        KeyGenParameterSpec spec = new KeyGenParameterSpec.Builder(
                KEY_ALIAS,
                KeyProperties.PURPOSE_SIGN
        )
                .setAlgorithmParameterSpec(new ECGenParameterSpec("secp256r1"))
                .setDigests(KeyProperties.DIGEST_SHA256)
                .build();
        kpg.initialize(spec);
        kpg.generateKeyPair();

        KeyStore.Entry entry = ks.getEntry(KEY_ALIAS, null);
        if (!(entry instanceof KeyStore.PrivateKeyEntry)) {
            throw new IllegalStateException("Generated alias is not a PrivateKeyEntry");
        }
        return (KeyStore.PrivateKeyEntry) entry;
    }

    private static byte[] toFixed32(BigInteger value) {
        byte[] raw = value.toByteArray();
        byte[] out = new byte[32];
        if (raw.length == 32) {
            return raw;
        } else if (raw.length > 32) {
            // Strip leading 0x00 sign byte(s)
            System.arraycopy(raw, raw.length - 32, out, 0, 32);
        } else {
            // Left-pad with zero byte(s)
            System.arraycopy(raw, 0, out, 32 - raw.length, raw.length);
        }
        return out;
    }

    private static String encodeUncompressedSec1(PublicKey publicKey) {
        if (!(publicKey instanceof ECPublicKey)) {
            throw new IllegalStateException("Device key is not EC");
        }
        ECPoint w = ((ECPublicKey) publicKey).getW();
        byte[] x = toFixed32(w.getAffineX());
        byte[] y = toFixed32(w.getAffineY());
        byte[] sec1 = new byte[65];
        sec1[0] = 0x04;
        System.arraycopy(x, 0, sec1, 1, 32);
        System.arraycopy(y, 0, sec1, 33, 32);
        return Base64.encodeToString(sec1, Base64.URL_SAFE | Base64.NO_PADDING | Base64.NO_WRAP);
    }

    public static String getOrCreatePublicKeyBase64Url() throws Exception {
        synchronized (KEY_LOCK) {
            KeyStore.PrivateKeyEntry entry = getOrCreateEntryLocked();
            return encodeUncompressedSec1(entry.getCertificate().getPublicKey());
        }
    }

    public static String signChallenge(String challenge) throws Exception {
        synchronized (KEY_LOCK) {
            KeyStore.PrivateKeyEntry entry = getOrCreateEntryLocked();
            PrivateKey privateKey = entry.getPrivateKey();
            Signature signer = Signature.getInstance("SHA256withECDSA");
            signer.initSign(privateKey);
            byte[] payload = (CHALLENGE_PREFIX + challenge).getBytes(StandardCharsets.UTF_8);
            signer.update(payload);
            byte[] derSig = signer.sign();
            return Base64.encodeToString(derSig, Base64.URL_SAFE | Base64.NO_PADDING | Base64.NO_WRAP);
        }
    }

    public static void deleteKeyPair() {
        synchronized (KEY_LOCK) {
            try {
                KeyStore ks = KeyStore.getInstance(ANDROID_KEYSTORE);
                ks.load(null);
                if (ks.containsAlias(KEY_ALIAS)) {
                    ks.deleteEntry(KEY_ALIAS);
                }
            } catch (Exception ex) {
                Log.w(TAG, "Failed deleting device keypair: " + ex.getMessage());
            }
        }
    }

    private static String readAll(@Nullable InputStream is) throws Exception {
        if (is == null) return "";
        StringBuilder sb = new StringBuilder();
        try (BufferedReader br = new BufferedReader(new InputStreamReader(is, StandardCharsets.UTF_8))) {
            String line;
            while ((line = br.readLine()) != null) {
                sb.append(line);
            }
        }
        return sb.toString();
    }

    /**
     * Performs a serialized silent Challenge-Response renewal using the Android Keystore keypair.
     */
    public static RenewResult silentRenewToken(Context context, @Nullable String failedToken) {
        Context appCtx = context.getApplicationContext();
        synchronized (RENEW_LOCK) {
            // If another thread already rotated the token while we were waiting, reuse it immediately.
            String currentToken = SecureTokenStore.getToken(appCtx);
            if (currentToken != null && !currentToken.isEmpty()
                    && failedToken != null && !failedToken.isEmpty()
                    && !currentToken.equals(failedToken)) {
                return RenewResult.success(currentToken);
            }

            String apiBase = SecureTokenStore.getApiBase(appCtx);
            if (apiBase == null || apiBase.isEmpty()) {
                return RenewResult.unauthorized("Missing apiBase");
            }
            if (!hasKeyPair()) {
                return RenewResult.unauthorized("No bound device keypair");
            }

            HttpURLConnection conn = null;
            try {
                // Step 1: Request one-time challenge
                conn = (HttpURLConnection) new URL(apiBase + "/api/auth/challenge").openConnection();
                conn.setRequestMethod("POST");
                conn.setRequestProperty("Accept", "application/json");
                conn.setConnectTimeout(10000);
                conn.setReadTimeout(10000);
                conn.setUseCaches(false);
                int chCode = conn.getResponseCode();
                if (chCode == HttpURLConnection.HTTP_UNAUTHORIZED
                        || chCode == HttpURLConnection.HTTP_FORBIDDEN
                        || chCode == HttpURLConnection.HTTP_UNAVAILABLE) {
                    return RenewResult.unauthorized("Challenge HTTP " + chCode);
                }
                if (chCode != HttpURLConnection.HTTP_OK) {
                    return RenewResult.transientError("Challenge HTTP " + chCode);
                }
                String chBody = readAll(conn.getInputStream());
                conn.disconnect();
                conn = null;

                JSONObject chJson = new JSONObject(chBody);
                JSONObject chData = chJson.optJSONObject("data");
                String challenge = chData != null ? chData.optString("challenge", "") : "";
                if (challenge.isEmpty()) {
                    return RenewResult.transientError("Empty challenge");
                }

                // Step 2: Sign challenge with AndroidKeyStore ECDSA P-256 key
                String pubKey = getOrCreatePublicKeyBase64Url();
                String signature = signChallenge(challenge);

                // Step 3: Exchange signature for fresh 24h Bearer token
                String deviceModel = Build.MODEL != null && !Build.MODEL.trim().isEmpty()
                        ? (Build.MODEL.trim() + " (App)")
                        : "Android App";
                String deviceId = "";
                try {
                    String aid = Settings.Secure.getString(
                            appCtx.getContentResolver(),
                            Settings.Secure.ANDROID_ID
                    );
                    if (aid != null && !aid.trim().isEmpty()) {
                        deviceId = "android-" + aid.trim();
                    }
                } catch (Exception ignored) {
                }
                String appVersion = "";
                try {
                    PackageInfo pi = appCtx.getPackageManager()
                            .getPackageInfo(appCtx.getPackageName(), 0);
                    if (pi != null && pi.versionName != null) {
                        appVersion = pi.versionName.trim();
                    }
                } catch (Exception ignored) {
                }
                JSONObject reqBody = new JSONObject();
                reqBody.put("public_key", pubKey);
                reqBody.put("challenge", challenge);
                reqBody.put("signature", signature);
                reqBody.put("platform", "android");
                reqBody.put("device_name", deviceModel);
                if (!deviceId.isEmpty()) {
                    reqBody.put("device_id", deviceId);
                }
                if (!appVersion.isEmpty()) {
                    reqBody.put("app_version", appVersion);
                }

                conn = (HttpURLConnection) new URL(apiBase + "/api/auth/device-login").openConnection();
                conn.setRequestMethod("POST");
                conn.setRequestProperty("Content-Type", "application/json");
                conn.setRequestProperty("Accept", "application/json");
                conn.setConnectTimeout(10000);
                conn.setReadTimeout(10000);
                conn.setUseCaches(false);
                conn.setDoOutput(true);
                byte[] outBytes = reqBody.toString().getBytes(StandardCharsets.UTF_8);
                try (OutputStream os = conn.getOutputStream()) {
                    os.write(outBytes);
                    os.flush();
                }

                int loginCode = conn.getResponseCode();
                if (loginCode == HttpURLConnection.HTTP_UNAUTHORIZED
                        || loginCode == HttpURLConnection.HTTP_FORBIDDEN
                        || loginCode == HttpURLConnection.HTTP_UNAVAILABLE) {
                    return RenewResult.unauthorized("Device login HTTP " + loginCode);
                }
                if (loginCode != HttpURLConnection.HTTP_OK) {
                    return RenewResult.transientError("Device login HTTP " + loginCode);
                }

                String loginBody = readAll(conn.getInputStream());
                JSONObject loginJson = new JSONObject(loginBody);
                JSONObject loginData = loginJson.optJSONObject("data");
                String newToken = loginData != null ? loginData.optString("token", "") : "";
                if (newToken.isEmpty()) {
                    return RenewResult.transientError("Empty token in device-login response");
                }
                SecureTokenStore.saveToken(appCtx, newToken);
                NativeLogBuffer.log(appCtx, TAG, "Silently renewed session token via hardware key");
                return RenewResult.success(newToken);
            } catch (Exception ex) {
                Log.w(TAG, "Silent token renewal failed: " + ex.getMessage());
                return RenewResult.transientError(ex.getMessage());
            } finally {
                if (conn != null) {
                    conn.disconnect();
                }
            }
        }
    }
}
