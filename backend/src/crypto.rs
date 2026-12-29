use std::fmt;

use base64::{
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD},
    Engine as _,
};
use chrono::Utc;
use ring::{
    aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN},
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use serde_json::Value;
use sqlx::{Row, SqlitePool};

pub const ENC_PREFIX: &str = "enc:v1:";
pub const KEY_CRYPTO_CHECK: &str = "crypto.key_check";
pub const KEY_PLATFORM_OKX_READ: &str = "platform.exchange.okx_read";
const KEY_CHECK_SENTINEL: &str = "coinsent-master-key-check-v1";
const FINGERPRINT_SUBKEY_DOMAIN: &[u8] = b"coinsent-fingerprint-subkey-v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCheckOutcome {
    Verified,
    Initialized,
}

#[derive(Clone)]
pub struct MasterKey {
    raw: [u8; 32],
}

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MasterKey")
            .field("raw", &"[REDACTED]")
            .finish()
    }
}

impl MasterKey {
    pub fn from_bytes(raw: [u8; 32]) -> Self {
        Self { raw }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("MASTER_ENCRYPTION_KEY cannot be empty".to_string());
        }

        let decoded = if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
            hex::decode(trimmed)
                .map_err(|e| format!("Invalid hex MASTER_ENCRYPTION_KEY: {e}"))?
        } else {
            URL_SAFE_NO_PAD
                .decode(trimmed)
                .or_else(|_| URL_SAFE.decode(trimmed))
                .or_else(|_| STANDARD_NO_PAD.decode(trimmed))
                .or_else(|_| STANDARD.decode(trimmed))
                .map_err(|e| {
                    format!(
                        "Invalid MASTER_ENCRYPTION_KEY (expected 64-char hex or base64 32-byte key): {e}"
                    )
                })?
        };

        if decoded.len() != 32 {
            return Err(format!(
                "Invalid MASTER_ENCRYPTION_KEY length: expected 32 bytes, got {}",
                decoded.len()
            ));
        }

        let mut bytes = [0u8; 32];
        bytes.copy_from_slice(&decoded);
        Ok(Self { raw: bytes })
    }

    pub fn generate_hex() -> String {
        let rng = SystemRandom::new();
        let mut bytes = [0u8; 32];
        rng.fill(&mut bytes).expect("OS RNG failed generating master key");
        hex::encode(bytes)
    }

    pub fn is_encrypted(val: &str) -> bool {
        val.starts_with(ENC_PREFIX)
    }

    fn build_aad(aad_scope: &str, aad_key: &str) -> Aad<Vec<u8>> {
        Aad::from(format!("coinsent:v1:{aad_scope}:{aad_key}").into_bytes())
    }

    fn less_safe_key(&self) -> Result<LessSafeKey, String> {
        let unbound = UnboundKey::new(&AES_256_GCM, &self.raw)
            .map_err(|_| "Failed initializing AES-256-GCM key".to_string())?;
        Ok(LessSafeKey::new(unbound))
    }

    pub fn encrypt_str(
        &self,
        aad_scope: &str,
        aad_key: &str,
        plaintext: &str,
    ) -> Result<String, String> {
        if plaintext.is_empty() {
            return Ok(String::new());
        }
        let rng = SystemRandom::new();
        let mut nonce_bytes = [0u8; NONCE_LEN];
        rng.fill(&mut nonce_bytes)
            .map_err(|_| "OS RNG failed generating AES-GCM nonce".to_string())?;

        let key = self.less_safe_key()?;
        let aad = Self::build_aad(aad_scope, aad_key);
        let mut buf = plaintext.as_bytes().to_vec();
        key.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce_bytes), aad, &mut buf)
            .map_err(|_| "AES-256-GCM encryption failed".to_string())?;

        let mut out = Vec::with_capacity(NONCE_LEN + buf.len());
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&buf);
        Ok(format!("{ENC_PREFIX}{}", URL_SAFE_NO_PAD.encode(out)))
    }

    pub fn decrypt_strict(
        &self,
        aad_scope: &str,
        aad_key: &str,
        encoded: &str,
    ) -> Result<String, String> {
        if encoded.is_empty() {
            return Ok(String::new());
        }
        let Some(b64) = encoded.strip_prefix(ENC_PREFIX) else {
            return Err("Encrypted value missing enc:v1: prefix".to_string());
        };
        let raw = URL_SAFE_NO_PAD
            .decode(b64)
            .map_err(|e| format!("Invalid encrypted payload base64: {e}"))?;
        if raw.len() < NONCE_LEN + AES_256_GCM.tag_len() {
            return Err("Encrypted payload is truncated".to_string());
        }

        let (nonce_slice, ct_slice) = raw.split_at(NONCE_LEN);
        let mut nonce_bytes = [0u8; NONCE_LEN];
        nonce_bytes.copy_from_slice(nonce_slice);

        let key = self.less_safe_key()?;
        let aad = Self::build_aad(aad_scope, aad_key);
        let mut in_out = ct_slice.to_vec();
        let plaintext = key
            .open_in_place(Nonce::assume_unique_for_key(nonce_bytes), aad, &mut in_out)
            .map_err(|_| "AES-256-GCM decryption failed (wrong key or tampered AAD/data)".to_string())?;

        String::from_utf8(plaintext.to_vec())
            .map_err(|e| format!("Decrypted payload is not valid UTF-8: {e}"))
    }

    pub fn decrypt_or_legacy_plaintext(
        &self,
        aad_scope: &str,
        aad_key: &str,
        value: &str,
    ) -> Result<String, String> {
        if Self::is_encrypted(value) {
            self.decrypt_strict(aad_scope, aad_key, value)
        } else {
            Ok(value.to_string())
        }
    }

    pub fn fingerprint(&self, domain: &str, value: &str) -> String {
        let root_key = hmac::Key::new(hmac::HMAC_SHA256, &self.raw);
        let subkey_tag = hmac::sign(&root_key, FINGERPRINT_SUBKEY_DOMAIN);
        let subkey = hmac::Key::new(hmac::HMAC_SHA256, subkey_tag.as_ref());
        let msg = format!("{domain}:{}", value.trim());
        let tag = hmac::sign(&subkey, msg.as_bytes());
        hex::encode(tag.as_ref())
    }

    /// Fail-closed verification of `runtime_configs["crypto.key_check"]`.
    pub async fn verify_or_init_key_check(
        &self,
        pool: &SqlitePool,
    ) -> Result<KeyCheckOutcome, String> {
        let existing: Option<String> =
            sqlx::query_scalar("SELECT value_json FROM runtime_configs WHERE key = ?1")
                .bind(KEY_CRYPTO_CHECK)
                .fetch_optional(pool)
                .await
                .map_err(|e| format!("Failed reading {KEY_CRYPTO_CHECK}: {e}"))?;

        if let Some(raw_val) = existing {
            let encoded = serde_json::from_str::<String>(&raw_val).unwrap_or(raw_val);
            let decrypted = self
                .decrypt_strict("system", KEY_CRYPTO_CHECK, &encoded)
                .map_err(|_| {
                    "MASTER_ENCRYPTION_KEY mismatch: cannot decrypt crypto.key_check (fail-closed)"
                        .to_string()
                })?;
            if decrypted != KEY_CHECK_SENTINEL {
                return Err(
                    "MASTER_ENCRYPTION_KEY mismatch: crypto.key_check sentinel invalid (fail-closed)"
                        .to_string(),
                );
            }
            return Ok(KeyCheckOutcome::Verified);
        }

        let encrypted_rows: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM user_configs WHERE is_encrypted = 1")
                .fetch_one(pool)
                .await
                .unwrap_or(0);
        if encrypted_rows > 0 {
            return Err(
                "Encrypted user_configs exist without crypto.key_check (fail-closed)".to_string(),
            );
        }

        let ct = self.encrypt_str("system", KEY_CRYPTO_CHECK, KEY_CHECK_SENTINEL)?;
        let value_json = serde_json::to_string(&ct)
            .map_err(|e| format!("Failed serializing {KEY_CRYPTO_CHECK}: {e}"))?;
        let now_str = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            INSERT INTO runtime_configs (key, value_json, is_secret, version, updated_by, updated_at)
            VALUES (?1, ?2, 0, 1, 'crypto_init', ?3)
            "#,
        )
        .bind(KEY_CRYPTO_CHECK)
        .bind(&value_json)
        .bind(&now_str)
        .execute(pool)
        .await
        .map_err(|e| format!("Failed storing {KEY_CRYPTO_CHECK}: {e}"))?;

        Ok(KeyCheckOutcome::Initialized)
    }

    /// Encrypts legacy plaintext exchange credentials in `runtime_configs` and copies user-scoped
    /// configs into `user_configs` for the given `owner_user_id`.
    ///
    /// For compatibility during staged migration, `runtime_configs` retains the `enc:v1:`
    /// ciphertext (zero plaintext left in SQLite or R2) so `ConfigStore` can decrypt seamlessly
    /// until per-user `/api/v1/me/*` routes take over.
    pub async fn migrate_legacy_plaintext_secrets(
        &self,
        pool: &SqlitePool,
        owner_user_id: &str,
    ) -> Result<bool, String> {
        let mut tx = pool
            .begin()
            .await
            .map_err(|e| format!("Failed starting legacy secret migration txn: {e}"))?;

        let owner_exists: Option<String> =
            sqlx::query_scalar("SELECT id FROM users WHERE id = ?1")
                .bind(owner_user_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| format!("Failed checking owner user existence: {e}"))?;
        if owner_exists.is_none() {
            return Ok(false);
        }

        let now_str = Utc::now().to_rfc3339();
        let mut mutated = false;

        // Helper for encrypting secret fields of a JSON object in-place.
        let encrypt_fields = |obj: &mut serde_json::Map<String, Value>,
                              aad_scope: &str,
                              aad_key: &str,
                              fields: &[&str]|
         -> Result<bool, String> {
            let mut changed = false;
            for field in fields {
                if let Some(Value::String(s)) = obj.get(*field) {
                    if !s.is_empty() && !Self::is_encrypted(s) {
                        let enc = self.encrypt_str(aad_scope, aad_key, s)?;
                        obj.insert((*field).to_string(), Value::String(enc));
                        changed = true;
                    }
                }
            }
            Ok(changed)
        };

        // 1. Migrate exchange.binance, exchange.okx, and exchange.hyperliquid
        let secret_configs: &[(&str, &[&str])] = &[
            ("exchange.binance", &["api_key", "secret_key"]),
            ("exchange.okx", &["api_key", "secret_key", "passphrase"]),
            ("exchange.hyperliquid", &["private_key"]),
        ];

        for &(cfg_key, fields) in secret_configs {
            let rc_row: Option<String> =
                sqlx::query_scalar("SELECT value_json FROM runtime_configs WHERE key = ?1")
                    .bind(cfg_key)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(|e| format!("Failed reading runtime_configs[{cfg_key}]: {e}"))?;

            let Some(raw_json) = rc_row else {
                continue;
            };

            let mut parsed: Value = match serde_json::from_str(&raw_json) {
                Ok(v) => v,
                Err(_) => continue,
            };

            let mut plain_okx_for_platform: Option<serde_json::Map<String, Value>> = None;
            if cfg_key == "exchange.okx" {
                if let Some(map) = parsed.as_object() {
                    let has_key = map
                        .get("api_key")
                        .and_then(|v| v.as_str())
                        .map(|s| !s.is_empty())
                        .unwrap_or(false);
                    if has_key {
                        let mut copy = map.clone();
                        for f in fields {
                            if let Some(Value::String(s)) = copy.get(*f) {
                                if Self::is_encrypted(s) {
                                    let dec = self.decrypt_or_legacy_plaintext(
                                        owner_user_id,
                                        cfg_key,
                                        s,
                                    )?;
                                    copy.insert((*f).to_string(), Value::String(dec));
                                }
                            }
                        }
                        plain_okx_for_platform = Some(copy);
                    }
                }
            }

            let changed_rc = if let Some(obj) = parsed.as_object_mut() {
                encrypt_fields(obj, owner_user_id, cfg_key, fields)?
            } else {
                false
            };

            let encrypted_json = serde_json::to_string_pretty(&parsed)
                .map_err(|e| format!("Failed serializing encrypted {cfg_key}: {e}"))?;

            if changed_rc {
                sqlx::query(
                    r#"
                    UPDATE runtime_configs
                    SET value_json = ?1, is_secret = 1, version = version + 1,
                        updated_by = 'crypto_migrate', updated_at = ?2
                    WHERE key = ?3
                    "#,
                )
                .bind(&encrypted_json)
                .bind(&now_str)
                .bind(cfg_key)
                .execute(&mut *tx)
                .await
                .map_err(|e| format!("Failed updating encrypted runtime_configs[{cfg_key}]: {e}"))?;
                mutated = true;
            }

            let uc_exists: Option<i64> = sqlx::query_scalar(
                "SELECT 1 FROM user_configs WHERE user_id = ?1 AND key = ?2",
            )
            .bind(owner_user_id)
            .bind(cfg_key)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| format!("Failed checking user_configs[{cfg_key}]: {e}"))?;
            if uc_exists.is_none() {
                sqlx::query(
                    r#"
                    INSERT INTO user_configs (user_id, key, value_json, is_encrypted, version, updated_at)
                    VALUES (?1, ?2, ?3, 1, 1, ?4)
                    "#,
                )
                .bind(owner_user_id)
                .bind(cfg_key)
                .bind(&encrypted_json)
                .bind(&now_str)
                .execute(&mut *tx)
                .await
                .map_err(|e| format!("Failed inserting user_configs[{cfg_key}]: {e}"))?;
                mutated = true;
            }

            // Seed platform.exchange.okx_read once from legacy exchange.okx if absent.
            if let Some(mut platform_obj) = plain_okx_for_platform {
                let plat_exists: Option<i64> = sqlx::query_scalar(
                    "SELECT 1 FROM runtime_configs WHERE key = ?1",
                )
                .bind(KEY_PLATFORM_OKX_READ)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| format!("Failed checking {KEY_PLATFORM_OKX_READ}: {e}"))?;
                if plat_exists.is_none() {
                    encrypt_fields(
                        &mut platform_obj,
                        "platform",
                        KEY_PLATFORM_OKX_READ,
                        fields,
                    )?;
                    let plat_json = serde_json::to_string_pretty(&Value::Object(platform_obj))
                        .map_err(|e| format!("Failed serializing {KEY_PLATFORM_OKX_READ}: {e}"))?;
                    sqlx::query(
                        r#"
                        INSERT INTO runtime_configs (key, value_json, is_secret, version, updated_by, updated_at)
                        VALUES (?1, ?2, 1, 1, 'crypto_migrate', ?3)
                        "#,
                    )
                    .bind(KEY_PLATFORM_OKX_READ)
                    .bind(&plat_json)
                    .bind(&now_str)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| format!("Failed inserting {KEY_PLATFORM_OKX_READ}: {e}"))?;
                    mutated = true;
                }
            }
        }

        // 2. Copy non-secret user-scoped configs into user_configs for owner if absent.
        for cfg_key in ["copytrade.strategy", "alert_prefs"] {
            let row = sqlx::query("SELECT value_json FROM runtime_configs WHERE key = ?1")
                .bind(cfg_key)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| format!("Failed reading runtime_configs[{cfg_key}]: {e}"))?;
            if let Some(r) = row {
                let val_json: String = r
                    .try_get("value_json")
                    .map_err(|e| format!("Failed extracting {cfg_key}: {e}"))?;
                let res = sqlx::query(
                    r#"
                    INSERT OR IGNORE INTO user_configs (user_id, key, value_json, is_encrypted, version, updated_at)
                    VALUES (?1, ?2, ?3, 0, 1, ?4)
                    "#,
                )
                .bind(owner_user_id)
                .bind(cfg_key)
                .bind(&val_json)
                .bind(&now_str)
                .execute(&mut *tx)
                .await
                .map_err(|e| format!("Failed copying {cfg_key} to user_configs: {e}"))?;
                if res.rows_affected() > 0 {
                    mutated = true;
                }
            }
        }

        tx.commit()
            .await
            .map_err(|e| format!("Failed committing legacy secret migration txn: {e}"))?;
        Ok(mutated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::create_pool;
    use tempfile::TempDir;

    fn test_key_a() -> MasterKey {
        MasterKey::parse("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
            .expect("parse key a")
    }

    fn test_key_b() -> MasterKey {
        MasterKey::parse("fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210")
            .expect("parse key b")
    }

    #[test]
    fn parse_accepts_hex_and_base64_and_rejects_invalid() {
        let hex_key = MasterKey::generate_hex();
        let parsed_hex = MasterKey::parse(&hex_key).expect("valid hex");
        let b64 = URL_SAFE_NO_PAD.encode(parsed_hex.raw);
        let parsed_b64 = MasterKey::parse(&b64).expect("valid base64url");
        assert_eq!(parsed_hex.raw, parsed_b64.raw);

        assert!(MasterKey::parse("").is_err());
        assert!(MasterKey::parse("deadbeef").is_err());
        assert!(MasterKey::parse("not-valid-base64!@#$").is_err());
        let short_b64 = URL_SAFE_NO_PAD.encode([1u8; 16]);
        assert!(MasterKey::parse(&short_b64).is_err());
    }

    #[test]
    fn encrypt_decrypt_roundtrip_aad_and_wrong_key() {
        let ka = test_key_a();
        let kb = test_key_b();
        let ct1 = ka
            .encrypt_str("user-1", "exchange.binance", "my-super-secret")
            .expect("encrypt 1");
        let ct2 = ka
            .encrypt_str("user-1", "exchange.binance", "my-super-secret")
            .expect("encrypt 2");
        assert!(MasterKey::is_encrypted(&ct1));
        assert_ne!(ct1, ct2, "each encryption must use a fresh random nonce");

        assert_eq!(
            ka.decrypt_strict("user-1", "exchange.binance", &ct1)
                .expect("decrypt"),
            "my-super-secret"
        );
        assert!(
            kb.decrypt_strict("user-1", "exchange.binance", &ct1)
                .is_err(),
            "wrong key must fail"
        );
        assert!(
            ka.decrypt_strict("user-2", "exchange.binance", &ct1)
                .is_err(),
            "cross-user AAD transplant must fail"
        );
        assert!(
            ka.decrypt_strict("user-1", "exchange.okx", &ct1).is_err(),
            "cross-key AAD transplant must fail"
        );
        assert_eq!(
            ka.encrypt_str("user-1", "exchange.binance", "").unwrap(),
            ""
        );
        assert_eq!(
            ka.decrypt_or_legacy_plaintext("user-1", "exchange.binance", "plain-val")
                .unwrap(),
            "plain-val"
        );
    }

    #[test]
    fn fingerprint_is_deterministic_and_domain_separated() {
        let ka = test_key_a();
        let kb = test_key_b();
        let f1 = ka.fingerprint("binance_key", "abc123");
        let f2 = ka.fingerprint("binance_key", " abc123 ");
        let f_okx = ka.fingerprint("okx_key", "abc123");
        let f_other = kb.fingerprint("binance_key", "abc123");
        assert_eq!(f1, f2);
        assert_ne!(f1, f_okx);
        assert_ne!(f1, f_other);
    }

    #[tokio::test]
    async fn key_check_initializes_verifies_and_fails_closed() {
        let dir = TempDir::new().expect("tempdir");
        let db_path = format!("sqlite://{}", dir.path().join("kc.db").to_string_lossy());
        let pool = create_pool(&db_path).await.expect("pool");
        let ka = test_key_a();
        let kb = test_key_b();

        assert_eq!(
            ka.verify_or_init_key_check(&pool).await.expect("init"),
            KeyCheckOutcome::Initialized
        );
        assert_eq!(
            ka.verify_or_init_key_check(&pool).await.expect("verify"),
            KeyCheckOutcome::Verified
        );
        assert!(
            kb.verify_or_init_key_check(&pool).await.is_err(),
            "wrong key must fail-closed against existing crypto.key_check"
        );
    }

    #[tokio::test]
    async fn migrate_legacy_plaintext_secrets_encrypts_runtime_and_user_configs() {
        let dir = TempDir::new().expect("tempdir");
        let db_path = format!("sqlite://{}", dir.path().join("mig.db").to_string_lossy());
        let pool = create_pool(&db_path).await.expect("pool");
        let ka = test_key_a();

        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO users (id, display_name, role, status, created_at, updated_at) VALUES ('owner', 'Owner', 'owner', 'active', ?1, ?1)",
        )
        .bind(&now)
        .execute(&pool)
        .await
        .expect("insert owner");

        sqlx::query(
            "INSERT INTO runtime_configs (key, value_json, is_secret, version, updated_by, updated_at) VALUES ('exchange.binance', ?1, 0, 1, 'test', ?2)",
        )
        .bind(serde_json::json!({ "api_key": "bn-key-1", "secret_key": "bn-sec-1", "futures_base_url": "https://fapi.binance.com" }).to_string())
        .bind(&now)
        .execute(&pool)
        .await
        .expect("insert binance");

        sqlx::query(
            "INSERT INTO runtime_configs (key, value_json, is_secret, version, updated_by, updated_at) VALUES ('exchange.okx', ?1, 0, 1, 'test', ?2)",
        )
        .bind(serde_json::json!({ "api_key": "okx-key-1", "secret_key": "okx-sec-1", "passphrase": "okx-pass-1" }).to_string())
        .bind(&now)
        .execute(&pool)
        .await
        .expect("insert okx");

        let migrated = ka
            .migrate_legacy_plaintext_secrets(&pool, "owner")
            .await
            .expect("migrate");
        assert!(migrated);

        // runtime_configs must no longer contain plaintext secrets.
        let rc_bn: String =
            sqlx::query_scalar("SELECT value_json FROM runtime_configs WHERE key = 'exchange.binance'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(!rc_bn.contains("bn-key-1"));
        assert!(!rc_bn.contains("bn-sec-1"));
        assert!(rc_bn.contains(ENC_PREFIX));

        let rc_bn_val: Value = serde_json::from_str(&rc_bn).unwrap();
        assert_eq!(
            ka.decrypt_strict("owner", "exchange.binance", rc_bn_val["api_key"].as_str().unwrap())
                .unwrap(),
            "bn-key-1"
        );

        // user_configs must have encrypted copies with is_encrypted = 1.
        let uc_bn: (String, i64) = sqlx::query_as(
            "SELECT value_json, is_encrypted FROM user_configs WHERE user_id = 'owner' AND key = 'exchange.binance'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(uc_bn.1, 1);
        assert!(!uc_bn.0.contains("bn-sec-1"));

        // platform.exchange.okx_read must be seeded with platform AAD encryption.
        let plat_okx: String = sqlx::query_scalar(
            "SELECT value_json FROM runtime_configs WHERE key = 'platform.exchange.okx_read'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        let plat_val: Value = serde_json::from_str(&plat_okx).unwrap();
        assert!(!plat_okx.contains("okx-pass-1"));
        assert_eq!(
            ka.decrypt_strict(
                "platform",
                KEY_PLATFORM_OKX_READ,
                plat_val["passphrase"].as_str().unwrap()
            )
            .unwrap(),
            "okx-pass-1"
        );

        // Second run is a no-op.
        assert!(!ka
            .migrate_legacy_plaintext_secrets(&pool, "owner")
            .await
            .expect("second migrate"));
    }
}
