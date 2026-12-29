use std::{
    collections::BTreeMap,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use chrono::{DateTime, NaiveDateTime, Utc};
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use hmac::{Hmac, Mac};
use reqwest::{
    header::{HeaderMap, HeaderName, HeaderValue, CONTENT_TYPE},
    Client, StatusCode, Url,
};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{Row, SqlitePool};
use tokio::sync::{Mutex, Notify, RwLock};
use tokio_util::sync::CancellationToken;

use crate::{
    config::Settings,
    config_store::{BootMode, ConfigStore},
    db::normalize_sqlite_path,
    plugins::PluginRegistry,
    services::notifier::NotifierBackend,
};

type HmacSha256 = Hmac<Sha256>;

const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";
const MIN_SQLITE_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreOutcome {
    Disabled,
    LocalExists,
    Restored {
        bytes: usize,
        sha256: String,
        etag: Option<String>,
    },
    NotFound,
    Failed(String),
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct R2BackupStatus {
    pub enabled: bool,
    pub restored_on_boot: bool,
    pub last_sync_at: Option<String>,
    pub last_sync_bytes: Option<usize>,
    pub last_sync_reason: Option<String>,
    pub last_error: Option<String>,
    pub sync_count: u64,
    pub conflict_detected: bool,
    pub remote_etag: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct R2SnapshotVersion {
    pub key: String,
    pub name: String,
    pub size_bytes: u64,
    pub last_modified: String,
    pub etag: Option<String>,
    pub compressed: bool,
}

#[derive(Default)]
struct SyncState {
    last_uploaded_fp: Option<String>,
    last_snapshot_sha256: Option<String>,
    last_etag: Option<String>,
    conflict_detected: bool,
    last_upload_instant: Option<Instant>,
    last_version_instant: Option<Instant>,
    status: R2BackupStatus,
}

fn normalize_strong_etag(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get("etag")?.to_str().ok()?.trim();
    if raw.is_empty() || raw.starts_with("W/") || raw.starts_with("w/") {
        return None;
    }
    let unquoted = raw.trim_matches('"').trim();
    if unquoted.is_empty() {
        None
    } else {
        Some(format!("\"{unquoted}\""))
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC can take key of any size");
    mac.update(msg);
    mac.finalize().into_bytes().to_vec()
}

fn is_aws_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~')
}

fn encode_s3_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        if is_aws_unreserved(b) {
            out.push(b as char);
        } else {
            out.push('%');
            let upper = format!("{b:02X}");
            out.push_str(&upper);
        }
    }
    out
}

fn encode_s3_path(raw: &str) -> String {
    let mut parts = Vec::new();
    for seg in raw.split('/') {
        if !seg.is_empty() {
            parts.push(encode_s3_segment(seg));
        }
    }
    format!("/{}", parts.join("/"))
}

pub fn build_object_url(endpoint: &str, bucket: &str, object_key: &str) -> Result<Url, String> {
    let base = endpoint.trim_end_matches('/');
    let bucket_seg = bucket.trim_matches('/');
    let key_part = object_key.trim_start_matches('/');
    if base.is_empty() || bucket_seg.is_empty() || key_part.is_empty() {
        return Err("R2 endpoint, bucket, or object key is empty".to_string());
    }
    let encoded_bucket = encode_s3_segment(bucket_seg);
    let encoded_key = key_part
        .split('/')
        .filter(|s| !s.is_empty())
        .map(encode_s3_segment)
        .collect::<Vec<_>>()
        .join("/");
    let full = format!("{base}/{encoded_bucket}/{encoded_key}");
    Url::parse(&full).map_err(|e| format!("Invalid R2 object URL '{full}': {e}"))
}

#[allow(clippy::too_many_arguments)]
pub fn build_sigv4_headers(
    method: &str,
    url: &Url,
    region: &str,
    access_key_id: &str,
    secret_access_key: &str,
    payload_sha256: &str,
    extra_headers: &[(&str, &str)],
    amz_date: &str,
) -> Result<HeaderMap, String> {
    if amz_date.len() < 8 {
        return Err("Invalid amz_date format".to_string());
    }
    let date_stamp = &amz_date[..8];
    let host_name = url
        .host_str()
        .ok_or_else(|| "R2 URL missing host".to_string())?;
    let host_header = match url.port() {
        Some(port) => format!("{host_name}:{port}"),
        None => host_name.to_string(),
    };

    let mut canonical_map: BTreeMap<String, String> = BTreeMap::new();
    canonical_map.insert("host".to_string(), host_header);
    canonical_map.insert("x-amz-content-sha256".to_string(), payload_sha256.to_string());
    canonical_map.insert("x-amz-date".to_string(), amz_date.to_string());
    for (k, v) in extra_headers {
        canonical_map.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
    }

    let canonical_headers = canonical_map
        .iter()
        .map(|(k, v)| format!("{k}:{v}\n"))
        .collect::<String>();
    let signed_headers = canonical_map
        .keys()
        .map(|k| k.as_str())
        .collect::<Vec<_>>()
        .join(";");

    let canonical_uri = encode_s3_path(url.path());
    let canonical_query = url.query().unwrap_or("");
    let canonical_request = format!(
        "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_sha256}"
    );
    let canonical_request_hash = sha256_hex(canonical_request.as_bytes());
    let credential_scope = format!("{date_stamp}/{region}/s3/aws4_request");
    let string_to_sign =
        format!("AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{canonical_request_hash}");

    let k_date = hmac_sha256(
        format!("AWS4{secret_access_key}").as_bytes(),
        date_stamp.as_bytes(),
    );
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, b"s3");
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hex::encode(hmac_sha256(&k_signing, string_to_sign.as_bytes()));

    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={access_key_id}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}"
    );

    let mut headers = HeaderMap::new();
    for (k, v) in &canonical_map {
        if k == "host" {
            continue;
        }
        let h_name = HeaderName::from_bytes(k.as_bytes())
            .map_err(|e| format!("Invalid header name '{k}': {e}"))?;
        let h_val = HeaderValue::from_str(v)
            .map_err(|e| format!("Invalid header value for '{k}': {e}"))?;
        headers.insert(h_name, h_val);
    }
    let auth_val =
        HeaderValue::from_str(&authorization).map_err(|e| format!("Invalid auth header: {e}"))?;
    headers.insert(reqwest::header::AUTHORIZATION, auth_val);
    Ok(headers)
}

fn current_amz_date() -> String {
    Utc::now().format("%Y%m%dT%H%M%SZ").to_string()
}

fn build_http_client(timeout_secs: u64) -> Client {
    crate::net::build_ipv4_http_client(|b| b.timeout(Duration::from_secs(timeout_secs)))
}

/// Restore SQLite snapshot from Cloudflare R2 when local database file is missing or empty.
pub async fn restore_if_missing(settings: &Settings, db_path: &str) -> RestoreOutcome {
    if !settings.r2_enabled() || db_path == ":memory:" {
        return RestoreOutcome::Disabled;
    }

    let target = Path::new(db_path);
    if target.exists() {
        if let Ok(meta) = std::fs::metadata(target) {
            if meta.len() > 0 {
                return RestoreOutcome::LocalExists;
            }
        }
    }

    let url = match build_object_url(
        &settings.r2_endpoint,
        &settings.r2_bucket,
        &settings.r2_object_key,
    ) {
        Ok(u) => u,
        Err(e) => return RestoreOutcome::Failed(e),
    };

    let client = build_http_client(20);
    let empty_hash = sha256_hex(&[]);
    let mut last_err = String::new();

    for attempt in 0..3u64 {
        let amz_date = current_amz_date();
        let headers = match build_sigv4_headers(
            "GET",
            &url,
            &settings.r2_region,
            &settings.r2_access_key_id,
            &settings.r2_secret_access_key,
            &empty_hash,
            &[],
            &amz_date,
        ) {
            Ok(h) => h,
            Err(e) => return RestoreOutcome::Failed(e),
        };

        match client.get(url.clone()).headers(headers).send().await {
            Ok(resp) => {
                let status = resp.status();
                if status == StatusCode::NOT_FOUND {
                    return RestoreOutcome::NotFound;
                }
                if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
                    let body_txt = resp.text().await.unwrap_or_default();
                    return RestoreOutcome::Failed(format!(
                        "R2 restore auth error HTTP {status}: {body_txt}"
                    ));
                }
                if status.is_success() {
                    let expected_sha = resp
                        .headers()
                        .get("x-amz-meta-sha256")
                        .and_then(|v| v.to_str().ok())
                        .map(|s| s.trim().to_ascii_lowercase());
                    let etag = normalize_strong_etag(resp.headers());
                    let body = match resp.bytes().await {
                        Ok(b) => b,
                        Err(e) => {
                            last_err = format!("Failed reading R2 restore body: {e}");
                            if attempt < 2 {
                                tokio::time::sleep(Duration::from_secs(attempt + 1)).await;
                                continue;
                            }
                            return RestoreOutcome::Failed(last_err);
                        }
                    };
                    let actual_raw_sha = sha256_hex(&body);
                    if let Some(exp) = expected_sha {
                        if !exp.is_empty() && exp != actual_raw_sha {
                            return RestoreOutcome::Failed(format!(
                                "SHA-256 mismatch: expected {exp}, got {actual_raw_sha}"
                            ));
                        }
                    }

                    let decompressed = if body.len() >= 2 && body[0] == 0x1f && body[1] == 0x8b {
                        match gunzip_bytes(&body) {
                            Ok(raw) => raw,
                            Err(e) => {
                                return RestoreOutcome::Failed(format!(
                                    "Failed decompressing gzipped R2 snapshot: {e}"
                                ));
                            }
                        }
                    } else {
                        body.to_vec()
                    };

                    if decompressed.len() < MIN_SQLITE_BYTES || &decompressed[..16] != SQLITE_MAGIC {
                        return RestoreOutcome::Failed(format!(
                            "Downloaded R2 object is not a valid SQLite file (len={})",
                            decompressed.len()
                        ));
                    }
                    let actual_sha = sha256_hex(&decompressed);

                    if let Some(parent) = target.parent() {
                        if !parent.as_os_str().is_empty() {
                            if let Err(e) = std::fs::create_dir_all(parent) {
                                return RestoreOutcome::Failed(format!(
                                    "Failed to create DB directory: {e}"
                                ));
                            }
                        }
                    }
                    let _ = std::fs::remove_file(format!("{db_path}-wal"));
                    let _ = std::fs::remove_file(format!("{db_path}-shm"));

                    let tmp_path = format!("{db_path}.restore.tmp");
                    if let Err(e) = std::fs::write(&tmp_path, &decompressed) {
                        return RestoreOutcome::Failed(format!(
                            "Failed writing temporary restore file: {e}"
                        ));
                    }
                    if let Err(e) = std::fs::rename(&tmp_path, target) {
                        let _ = std::fs::remove_file(&tmp_path);
                        return RestoreOutcome::Failed(format!(
                            "Failed moving restored DB into place: {e}"
                        ));
                    }
                    return RestoreOutcome::Restored {
                        bytes: decompressed.len(),
                        sha256: actual_sha,
                        etag,
                    };
                }

                let body_txt = resp.text().await.unwrap_or_default();
                last_err = format!("R2 restore HTTP {status}: {body_txt}");
                if !status.is_server_error() {
                    return RestoreOutcome::Failed(last_err);
                }
            }
            Err(e) => {
                last_err = format!("R2 restore network error: {e}");
            }
        }

        if attempt < 2 {
            tokio::time::sleep(Duration::from_secs(attempt + 1)).await;
        }
    }

    RestoreOutcome::Failed(last_err)
}

/// Deterministic SHA-256 fingerprint over Tier-1 critical state, ignoring 3s polling heartbeats.
pub async fn compute_tier1_fingerprint(pool: &SqlitePool) -> Result<String, sqlx::Error> {
    let mut hasher = Sha256::new();

    let traders = sqlx::query(
        r#"
        SELECT id, exchange, unique_code, nick_name, is_active, poll_interval, is_deleted
        FROM monitored_traders
        ORDER BY id ASC
        "#,
    )
    .fetch_all(pool)
    .await?;
    hasher.update(b"T:");
    for r in traders {
        let line = format!(
            "{}|{}|{}|{}|{}|{}|{}\n",
            r.try_get::<i64, _>("id").unwrap_or(0),
            r.try_get::<String, _>("exchange").unwrap_or_default(),
            r.try_get::<String, _>("unique_code").unwrap_or_default(),
            r.try_get::<String, _>("nick_name").unwrap_or_default(),
            r.try_get::<bool, _>("is_active").unwrap_or(false),
            r.try_get::<i64, _>("poll_interval").unwrap_or(0),
            r.try_get::<bool, _>("is_deleted").unwrap_or(false),
        );
        hasher.update(line.as_bytes());
    }

    let t_pos = sqlx::query(
        r#"
        SELECT id, trader_id, sub_pos_id, inst_id, pos_side, sub_pos_status, open_avg_px, leverage
        FROM trader_positions
        WHERE is_deleted = 0
        ORDER BY id ASC
        "#,
    )
    .fetch_all(pool)
    .await?;
    hasher.update(b"TP:");
    for r in t_pos {
        let line = format!(
            "{}|{}|{}|{}|{}|{}|{}|{}\n",
            r.try_get::<i64, _>("id").unwrap_or(0),
            r.try_get::<i64, _>("trader_id").unwrap_or(0),
            r.try_get::<String, _>("sub_pos_id").unwrap_or_default(),
            r.try_get::<String, _>("inst_id").unwrap_or_default(),
            r.try_get::<String, _>("pos_side").unwrap_or_default(),
            r.try_get::<String, _>("sub_pos_status").unwrap_or_default(),
            r.try_get::<String, _>("open_avg_px").unwrap_or_default(),
            r.try_get::<String, _>("leverage").unwrap_or_default(),
        );
        hasher.update(line.as_bytes());
    }

    let c_pos = sqlx::query(
        r#"
        SELECT id, trader_id, binance_symbol, side, status, binance_qty, open_price,
               CAST(close_price AS TEXT) AS close_price,
               CAST(realized_pnl AS TEXT) AS realized_pnl,
               pending_qty, pending_order_id, pending_status
        FROM copy_trade_positions
        WHERE is_deleted = 0
        ORDER BY id ASC
        "#,
    )
    .fetch_all(pool)
    .await?;
    hasher.update(b"CP:");
    for r in c_pos {
        let line = format!(
            "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}\n",
            r.try_get::<i64, _>("id").unwrap_or(0),
            r.try_get::<i64, _>("trader_id").unwrap_or(0),
            r.try_get::<String, _>("binance_symbol").unwrap_or_default(),
            r.try_get::<String, _>("side").unwrap_or_default(),
            r.try_get::<String, _>("status").unwrap_or_default(),
            r.try_get::<String, _>("binance_qty").unwrap_or_default(),
            r.try_get::<String, _>("open_price").unwrap_or_default(),
            r.try_get::<Option<String>, _>("close_price").ok().flatten().unwrap_or_default(),
            r.try_get::<Option<String>, _>("realized_pnl").ok().flatten().unwrap_or_default(),
            r.try_get::<Option<String>, _>("pending_qty").ok().flatten().unwrap_or_default(),
            r.try_get::<Option<String>, _>("pending_order_id").ok().flatten().unwrap_or_default(),
            r.try_get::<Option<String>, _>("pending_status").ok().flatten().unwrap_or_default(),
        );
        hasher.update(line.as_bytes());
    }

    let pendings = sqlx::query(
        r#"
        SELECT id, status, binance_order_id, filled_market_qty, filled_limit_qty, total_target_qty, pending_qty
        FROM copy_trade_pending_orders
        WHERE is_deleted = 0
        ORDER BY id ASC
        "#,
    )
    .fetch_all(pool)
    .await?;
    hasher.update(b"PO:");
    for r in pendings {
        let line = format!(
            "{}|{}|{}|{}|{}|{}|{}\n",
            r.try_get::<i64, _>("id").unwrap_or(0),
            r.try_get::<String, _>("status").unwrap_or_default(),
            r.try_get::<Option<String>, _>("binance_order_id").ok().flatten().unwrap_or_default(),
            r.try_get::<String, _>("filled_market_qty").unwrap_or_default(),
            r.try_get::<String, _>("filled_limit_qty").unwrap_or_default(),
            r.try_get::<String, _>("total_target_qty").unwrap_or_default(),
            r.try_get::<String, _>("pending_qty").unwrap_or_default(),
        );
        hasher.update(line.as_bytes());
    }

    hasher.update(b"RK:");
    let risk_rows = sqlx::query(
        r#"
        SELECT user_id, manual_paused, circuit_broken, circuit_reason, consecutive_failures, max_consecutive_failures
        FROM risk_limits
        ORDER BY user_id ASC
        "#,
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    for r in risk_rows {
        let line = format!(
            "{}|{}|{}|{}|{}|{}\n",
            r.try_get::<String, _>("user_id").unwrap_or_default(),
            r.try_get::<bool, _>("manual_paused").unwrap_or(false),
            r.try_get::<bool, _>("circuit_broken").unwrap_or(false),
            r.try_get::<Option<String>, _>("circuit_reason").ok().flatten().unwrap_or_default(),
            r.try_get::<i64, _>("consecutive_failures").unwrap_or(0),
            r.try_get::<i64, _>("max_consecutive_failures").unwrap_or(5),
        );
        hasher.update(line.as_bytes());
    }

    hasher.update(b"CR:");
    let cr_rows = sqlx::query(
        "SELECT user_id, direction_filter, symbol_whitelist, symbol_blacklist FROM copy_rules ORDER BY user_id ASC",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    for r in cr_rows {
        let line = format!(
            "{}|{}|{}|{}\n",
            r.try_get::<String, _>("user_id").unwrap_or_default(),
            r.try_get::<String, _>("direction_filter").unwrap_or_default(),
            r.try_get::<String, _>("symbol_whitelist").unwrap_or_default(),
            r.try_get::<String, _>("symbol_blacklist").unwrap_or_default(),
        );
        hasher.update(line.as_bytes());
    }

    hasher.update(b"MS:");
    let ms_rows = sqlx::query(
        r#"
        SELECT user_id, paused, state, cycle_id, initial_entry_price, current_tp_order_id, last_tp_qty, last_tp_price, grid_placed, grid_filled_count
        FROM martin_state
        ORDER BY user_id ASC
        "#,
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    for r in ms_rows {
        let line = format!(
            "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}\n",
            r.try_get::<String, _>("user_id").unwrap_or_default(),
            r.try_get::<bool, _>("paused").unwrap_or(false),
            r.try_get::<String, _>("state").unwrap_or_default(),
            r.try_get::<i64, _>("cycle_id").unwrap_or(0),
            r.try_get::<String, _>("initial_entry_price").unwrap_or_default(),
            r.try_get::<Option<String>, _>("current_tp_order_id").ok().flatten().unwrap_or_default(),
            r.try_get::<String, _>("last_tp_qty").unwrap_or_default(),
            r.try_get::<String, _>("last_tp_price").unwrap_or_default(),
            r.try_get::<bool, _>("grid_placed").unwrap_or(false),
            r.try_get::<i64, _>("grid_filled_count").unwrap_or(0),
        );
        hasher.update(line.as_bytes());
    }

    let outbox = sqlx::query(
        "SELECT id, job_type, status, attempts FROM outbox_jobs WHERE status != 'DONE' ORDER BY id ASC",
    )
    .fetch_all(pool)
    .await?;
    hasher.update(b"OB:");
    for r in outbox {
        let line = format!(
            "{}|{}|{}|{}\n",
            r.try_get::<i64, _>("id").unwrap_or(0),
            r.try_get::<String, _>("job_type").unwrap_or_default(),
            r.try_get::<String, _>("status").unwrap_or_default(),
            r.try_get::<i64, _>("attempts").unwrap_or(0),
        );
        hasher.update(line.as_bytes());
    }

    let ev_row = sqlx::query(
        "SELECT COUNT(*) AS cnt, COALESCE(MAX(id), 0) AS max_id FROM position_events WHERE is_deleted = 0",
    )
    .fetch_one(pool)
    .await?;
    let ev_line = format!(
        "EV:{}|{}\n",
        ev_row.try_get::<i64, _>("cnt").unwrap_or(0),
        ev_row.try_get::<i64, _>("max_id").unwrap_or(0),
    );
    hasher.update(ev_line.as_bytes());

    if let Ok(an_row) = sqlx::query(
        r#"
        SELECT COUNT(*) AS cnt,
               COALESCE(MAX(id), 0) AS max_id,
               COALESCE(SUM(CASE WHEN read_at IS NOT NULL THEN 1 ELSE 0 END), 0) AS read_cnt,
               COALESCE(SUM(CASE WHEN acked_at IS NOT NULL THEN 1 ELSE 0 END), 0) AS ack_cnt
        FROM app_notifications
        "#,
    )
    .fetch_one(pool)
    .await
    {
        let an_line = format!(
            "AN:{}|{}|{}|{}\n",
            an_row.try_get::<i64, _>("cnt").unwrap_or(0),
            an_row.try_get::<i64, _>("max_id").unwrap_or(0),
            an_row.try_get::<i64, _>("read_cnt").unwrap_or(0),
            an_row.try_get::<i64, _>("ack_cnt").unwrap_or(0),
        );
        hasher.update(an_line.as_bytes());
    }

    let rc_rows = sqlx::query(
        "SELECT key, version, updated_at FROM runtime_configs ORDER BY key ASC",
    )
    .fetch_all(pool)
    .await?;
    hasher.update(b"RC:");
    for r in rc_rows {
        let line = format!(
            "{}|{}|{}\n",
            r.try_get::<String, _>("key").unwrap_or_default(),
            r.try_get::<i64, _>("version").unwrap_or(0),
            r.try_get::<String, _>("updated_at").unwrap_or_default(),
        );
        hasher.update(line.as_bytes());
    }

    let slots = sqlx::query(
        r#"
        SELECT user_id, slot_id, symbol, config_json, paused, state, cycle_id, grid_placed, grid_filled_count
        FROM martin_slots
        ORDER BY user_id ASC, slot_id ASC
        "#,
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    if !slots.is_empty() {
        hasher.update(b"MS2:");
        for r in slots {
            let line = format!(
                "{}|{}|{}|{}|{}|{}|{}|{}|{}\n",
                r.try_get::<String, _>("user_id").unwrap_or_default(),
                r.try_get::<String, _>("slot_id").unwrap_or_default(),
                r.try_get::<String, _>("symbol").unwrap_or_default(),
                r.try_get::<String, _>("config_json").unwrap_or_default(),
                r.try_get::<bool, _>("paused").unwrap_or(true),
                r.try_get::<String, _>("state").unwrap_or_default(),
                r.try_get::<i64, _>("cycle_id").unwrap_or(0),
                r.try_get::<bool, _>("grid_placed").unwrap_or(false),
                r.try_get::<i64, _>("grid_filled_count").unwrap_or(0),
            );
            hasher.update(line.as_bytes());
        }
    }

    let tcr = sqlx::query(
        r#"
        SELECT user_id, trader_id, enabled, notional_multiplier, direction_filter, reverse_copy,
               take_profit_pct, stop_loss_pct, symbol_whitelist, symbol_blacklist,
               sizing_mode, copy_ratio, fixed_notional_usd, max_order_notional_usd,
               below_min_action, leverage_mode, fixed_leverage,
               invest_amount_usd, trader_ref_equity_usd, smart_scale, trader_stop_loss_usd
        FROM trader_copy_rules
        ORDER BY user_id ASC, trader_id ASC
        "#,
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    if !tcr.is_empty() {
        hasher.update(b"TCR:");
        for r in tcr {
            let line = format!(
                "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}\n",
                r.try_get::<String, _>("user_id").unwrap_or_default(),
                r.try_get::<i64, _>("trader_id").unwrap_or(0),
                r.try_get::<bool, _>("enabled").unwrap_or(true),
                r.try_get::<Option<String>, _>("notional_multiplier").ok().flatten().unwrap_or_default(),
                r.try_get::<Option<String>, _>("direction_filter").ok().flatten().unwrap_or_default(),
                r.try_get::<bool, _>("reverse_copy").unwrap_or(false),
                r.try_get::<Option<String>, _>("take_profit_pct").ok().flatten().unwrap_or_default(),
                r.try_get::<Option<String>, _>("stop_loss_pct").ok().flatten().unwrap_or_default(),
                r.try_get::<String, _>("symbol_whitelist").unwrap_or_default(),
                r.try_get::<String, _>("symbol_blacklist").unwrap_or_default(),
                r.try_get::<Option<String>, _>("sizing_mode").ok().flatten().unwrap_or_default(),
                r.try_get::<Option<String>, _>("copy_ratio").ok().flatten().unwrap_or_default(),
                r.try_get::<Option<String>, _>("fixed_notional_usd").ok().flatten().unwrap_or_default(),
                r.try_get::<Option<String>, _>("max_order_notional_usd").ok().flatten().unwrap_or_default(),
                r.try_get::<Option<String>, _>("below_min_action").ok().flatten().unwrap_or_default(),
                r.try_get::<Option<String>, _>("leverage_mode").ok().flatten().unwrap_or_default(),
                r.try_get::<Option<i64>, _>("fixed_leverage").ok().flatten().map(|v| v.to_string()).unwrap_or_default(),
                r.try_get::<Option<String>, _>("invest_amount_usd").ok().flatten().unwrap_or_default(),
                r.try_get::<Option<String>, _>("trader_ref_equity_usd").ok().flatten().unwrap_or_default(),
                r.try_get::<Option<String>, _>("smart_scale").ok().flatten().unwrap_or_default(),
                r.try_get::<Option<String>, _>("trader_stop_loss_usd").ok().flatten().unwrap_or_default(),
            );
            hasher.update(line.as_bytes());
        }
    }

    let alerts = sqlx::query(
        r#"
        SELECT id, user_id, symbol, condition, target_price, note, triggered
        FROM price_alerts
        ORDER BY id ASC
        "#,
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    if !alerts.is_empty() {
        hasher.update(b"PA:");
        for r in alerts {
            let line = format!(
                "{}|{}|{}|{}|{}|{}|{}\n",
                r.try_get::<i64, _>("id").unwrap_or(0),
                r.try_get::<String, _>("user_id").unwrap_or_default(),
                r.try_get::<String, _>("symbol").unwrap_or_default(),
                r.try_get::<String, _>("condition").unwrap_or_default(),
                r.try_get::<String, _>("target_price").unwrap_or_default(),
                r.try_get::<String, _>("note").unwrap_or_default(),
                r.try_get::<i64, _>("triggered").unwrap_or(0),
            );
            hasher.update(line.as_bytes());
        }
    }

    let users = sqlx::query(
        r#"
        SELECT id, display_name, role, status, quota_max_traders, quota_max_martin_slots, quota_max_price_alerts, quota_max_devices, updated_at
        FROM users
        ORDER BY id ASC
        "#,
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    if !users.is_empty() {
        hasher.update(b"U:");
        for r in users {
            let line = format!(
                "{}|{}|{}|{}|{}|{}|{}|{}|{}\n",
                r.try_get::<String, _>("id").unwrap_or_default(),
                r.try_get::<String, _>("display_name").unwrap_or_default(),
                r.try_get::<String, _>("role").unwrap_or_default(),
                r.try_get::<String, _>("status").unwrap_or_default(),
                r.try_get::<Option<i64>, _>("quota_max_traders").ok().flatten().unwrap_or(-1),
                r.try_get::<Option<i64>, _>("quota_max_martin_slots").ok().flatten().unwrap_or(-1),
                r.try_get::<Option<i64>, _>("quota_max_price_alerts").ok().flatten().unwrap_or(-1),
                r.try_get::<Option<i64>, _>("quota_max_devices").ok().flatten().unwrap_or(-1),
                r.try_get::<String, _>("updated_at").unwrap_or_default(),
            );
            hasher.update(line.as_bytes());
        }
    }

    let devices = sqlx::query(
        "SELECT id, user_id, fingerprint, revoked_at FROM user_devices ORDER BY id ASC",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    if !devices.is_empty() {
        hasher.update(b"UD:");
        for r in devices {
            let line = format!(
                "{}|{}|{}|{}\n",
                r.try_get::<String, _>("id").unwrap_or_default(),
                r.try_get::<String, _>("user_id").unwrap_or_default(),
                r.try_get::<String, _>("fingerprint").unwrap_or_default(),
                r.try_get::<Option<String>, _>("revoked_at").ok().flatten().unwrap_or_default(),
            );
            hasher.update(line.as_bytes());
        }
    }

    let subs = sqlx::query(
        "SELECT id, user_id, trader_id, slot_no, alias, alert_enabled, copy_enabled, is_active FROM trader_subscriptions ORDER BY id ASC",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    if !subs.is_empty() {
        hasher.update(b"TS:");
        for r in subs {
            let line = format!(
                "{}|{}|{}|{}|{}|{}|{}|{}\n",
                r.try_get::<i64, _>("id").unwrap_or(0),
                r.try_get::<String, _>("user_id").unwrap_or_default(),
                r.try_get::<i64, _>("trader_id").unwrap_or(0),
                r.try_get::<i64, _>("slot_no").unwrap_or(0),
                r.try_get::<Option<String>, _>("alias").ok().flatten().unwrap_or_default(),
                r.try_get::<i64, _>("alert_enabled").unwrap_or(0),
                r.try_get::<i64, _>("copy_enabled").unwrap_or(0),
                r.try_get::<i64, _>("is_active").unwrap_or(0),
            );
            hasher.update(line.as_bytes());
        }
    }

    let uc_rows = sqlx::query(
        "SELECT user_id, key, version, updated_at FROM user_configs ORDER BY user_id ASC, key ASC",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    if !uc_rows.is_empty() {
        hasher.update(b"UC:");
        for r in uc_rows {
            let line = format!(
                "{}|{}|{}|{}\n",
                r.try_get::<String, _>("user_id").unwrap_or_default(),
                r.try_get::<String, _>("key").unwrap_or_default(),
                r.try_get::<i64, _>("version").unwrap_or(0),
                r.try_get::<String, _>("updated_at").unwrap_or_default(),
            );
            hasher.update(line.as_bytes());
        }
    }

    let claims = sqlx::query(
        "SELECT id, user_id, venue, api_key_fingerprint, exchange_uid_fingerprint FROM exchange_account_claims ORDER BY id ASC",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    if !claims.is_empty() {
        hasher.update(b"EC:");
        for r in claims {
            let line = format!(
                "{}|{}|{}|{}|{}\n",
                r.try_get::<i64, _>("id").unwrap_or(0),
                r.try_get::<String, _>("user_id").unwrap_or_default(),
                r.try_get::<String, _>("venue").unwrap_or_default(),
                r.try_get::<String, _>("api_key_fingerprint").unwrap_or_default(),
                r.try_get::<Option<String>, _>("exchange_uid_fingerprint").ok().flatten().unwrap_or_default(),
            );
            hasher.update(line.as_bytes());
        }
    }

    Ok(hex::encode(hasher.finalize()))
}

const R2_WRITER_TAG: &str = "coinsent-backend";
const R2_ROLLING_OVERLAP_WINDOW_SECS: i64 = 300;

struct RemoteObjectMeta {
    etag: String,
    is_backend_writer: bool,
    last_modified: Option<DateTime<Utc>>,
}

fn parse_http_last_modified(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    NaiveDateTime::parse_from_str(trimmed, "%a, %d %b %Y %H:%M:%S GMT")
        .ok()
        .map(|ndt| DateTime::<Utc>::from_naive_utc_and_offset(ndt, Utc))
}

pub struct R2BackupService {
    pool: SqlitePool,
    config: Arc<ConfigStore>,
    notifier: Option<Arc<dyn NotifierBackend>>,
    plugins: Option<Arc<PluginRegistry>>,
    db_path: String,
    client: Client,
    boot_instant: Instant,
    boot_utc: DateTime<Utc>,
    sync_lock: Mutex<()>,
    state: RwLock<SyncState>,
    notify: Notify,
}

impl R2BackupService {
    pub fn new(pool: SqlitePool, settings: Settings) -> Self {
        Self::with_config(pool, Arc::new(ConfigStore::from_settings(settings)), None)
    }

    pub fn with_config(
        pool: SqlitePool,
        config: Arc<ConfigStore>,
        notifier: Option<Arc<dyn NotifierBackend>>,
    ) -> Self {
        let snap = config.snapshot();
        let db_path = normalize_sqlite_path(&snap.database_url);
        let enabled = snap.r2_enabled() && db_path != ":memory:";
        let initial_state = SyncState {
            status: R2BackupStatus {
                enabled,
                ..R2BackupStatus::default()
            },
            ..SyncState::default()
        };
        Self {
            pool,
            config,
            notifier,
            plugins: None,
            db_path,
            client: build_http_client(15),
            boot_instant: Instant::now(),
            boot_utc: Utc::now(),
            sync_lock: Mutex::new(()),
            state: RwLock::new(initial_state),
            notify: Notify::new(),
        }
    }

    pub fn with_plugins(mut self, plugins: Arc<PluginRegistry>) -> Self {
        self.plugins = Some(plugins);
        self
    }

    #[doc(hidden)]
    pub fn with_boot_time(mut self, boot_utc: DateTime<Utc>, boot_instant: Instant) -> Self {
        self.boot_utc = boot_utc;
        self.boot_instant = boot_instant;
        self
    }

    pub fn is_enabled(&self) -> bool {
        self.config.snapshot().r2_enabled() && self.db_path != ":memory:"
    }

    pub async fn mark_restored_on_boot(&self, restored: bool) {
        let mut guard = self.state.write().await;
        guard.status.restored_on_boot = restored;
    }

    pub async fn set_remote_etag(&self, etag: Option<String>) {
        let mut guard = self.state.write().await;
        guard.last_etag = etag.clone();
        guard.status.remote_etag = etag;
    }

    pub async fn seed_initial_fingerprint(&self) {
        if !self.is_enabled() {
            return;
        }
        match compute_tier1_fingerprint(&self.pool).await {
            Ok(fp) => {
                let mut st = self.state.write().await;
                st.last_uploaded_fp = Some(fp);
                st.last_upload_instant = Some(Instant::now());
            }
            Err(err) => {
                tracing::warn!(error = %err, "Failed to compute initial Tier-1 fingerprint on boot");
            }
        }
    }

    pub async fn status(&self) -> R2BackupStatus {
        let mut st = self.state.read().await.status.clone();
        st.enabled = self.is_enabled();
        st
    }

    pub fn trigger_sync(&self) {
        if self.is_enabled() {
            self.notify.notify_one();
        }
    }

    fn temp_snapshot_path(&self) -> PathBuf {
        let p = Path::new(&self.db_path);
        match p.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.join(".r2_snapshot.tmp.db"),
            _ => PathBuf::from(".r2_snapshot.tmp.db"),
        }
    }

    async fn head_remote_metadata(
        &self,
        cfg: &Settings,
        url: &Url,
    ) -> Option<RemoteObjectMeta> {
        let empty_sha = sha256_hex(&[]);
        let amz_date = current_amz_date();
        let headers = build_sigv4_headers(
            "HEAD",
            url,
            &cfg.r2_region,
            &cfg.r2_access_key_id,
            &cfg.r2_secret_access_key,
            &empty_sha,
            &[],
            &amz_date,
        )
        .ok()?;
        let resp = self.client.head(url.clone()).headers(headers).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let etag = normalize_strong_etag(resp.headers())?;
        let writer_matches = resp
            .headers()
            .get("x-amz-meta-writer")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim() == R2_WRITER_TAG)
            .unwrap_or(false);
        let sha_looks_backend = resp
            .headers()
            .get("x-amz-meta-sha256")
            .and_then(|v| v.to_str().ok())
            .map(|s| {
                let t = s.trim();
                t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit())
            })
            .unwrap_or(false);
        let last_modified = resp
            .headers()
            .get(reqwest::header::LAST_MODIFIED)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_http_last_modified);
        Some(RemoteObjectMeta {
            etag,
            is_backend_writer: writer_matches || sha_looks_backend,
            last_modified,
        })
    }

    pub async fn sync_if_needed(&self, force: bool, reason: &str) -> Result<bool, String> {
        if !self.is_enabled() {
            return Ok(false);
        }
        // Guard against overwriting or seeding R2 with an uninitialized empty database
        if self.config.boot_mode() != BootMode::Ready {
            return Ok(false);
        }

        let cfg = self.config.snapshot();
        let is_manual_force = reason == "manual_force";
        let _guard = self.sync_lock.lock().await;

        let tier1_fp = compute_tier1_fingerprint(&self.pool)
            .await
            .map_err(|e| format!("Failed to compute Tier-1 fingerprint: {e}"))?;

        let (needs_upload, last_sha, mut current_etag, conflict_active, sync_count) = {
            let st = self.state.read().await;
            let fp_changed = st.last_uploaded_fp.as_deref() != Some(tier1_fp.as_str());
            let stale = st
                .last_upload_instant
                .map(|t| t.elapsed() >= Duration::from_secs(cfg.r2_max_backup_age_sec))
                .unwrap_or(true);
            (
                force || is_manual_force || fp_changed || stale,
                st.last_snapshot_sha256.clone(),
                st.last_etag.clone(),
                st.conflict_detected,
                st.status.sync_count,
            )
        };

        if conflict_active && !is_manual_force {
            return Err("检测到 R2 数据库存在外部修改冲突 (412)，已停止自动覆写；请重启容器以加载最新库，或手动强制覆盖".to_string());
        }

        if !needs_upload {
            return Ok(false);
        }

        let tmp_path = self.temp_snapshot_path();
        if let Some(parent) = tmp_path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        let _ = std::fs::remove_file(&tmp_path);

        let tmp_str = tmp_path.to_string_lossy().replace('\'', "''");
        let vacuum_sql = format!("VACUUM INTO '{tmp_str}'");
        if let Err(e) = sqlx::query(&vacuum_sql).execute(&self.pool).await {
            let _ = std::fs::remove_file(&tmp_path);
            let err = format!("VACUUM INTO snapshot failed: {e}");
            self.record_error(&err).await;
            return Err(err);
        }

        let bytes = match std::fs::read(&tmp_path) {
            Ok(b) => b,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp_path);
                let err = format!("Failed reading snapshot temp file: {e}");
                self.record_error(&err).await;
                return Err(err);
            }
        };
        let _ = std::fs::remove_file(&tmp_path);

        if bytes.len() < MIN_SQLITE_BYTES || &bytes[..16] != SQLITE_MAGIC {
            let err = format!("Generated SQLite snapshot invalid (len={})", bytes.len());
            self.record_error(&err).await;
            return Err(err);
        }

        let snapshot_sha = sha256_hex(&bytes);
        if !force && !is_manual_force && last_sha.as_deref() == Some(snapshot_sha.as_str()) {
            let mut st = self.state.write().await;
            st.last_uploaded_fp = Some(tier1_fp);
            st.last_upload_instant = Some(Instant::now());
            return Ok(false);
        }

        let url = match build_object_url(&cfg.r2_endpoint, &cfg.r2_bucket, &cfg.r2_object_key) {
            Ok(u) => u,
            Err(e) => {
                self.record_error(&e).await;
                return Err(e);
            }
        };

        let mut last_err = String::new();
        let backoffs_ms = [500u64, 1500u64];
        let mut rolling_etag_refreshed = false;

        for attempt in 0..3usize {
            let amz_date = current_amz_date();
            let mut extra: Vec<(&str, &str)> = vec![
                ("content-type", "application/x-sqlite3"),
                ("x-amz-meta-sha256", snapshot_sha.as_str()),
                ("x-amz-meta-writer", R2_WRITER_TAG),
            ];
            if !is_manual_force {
                if let Some(ref etag) = current_etag {
                    extra.push(("if-match", etag.as_str()));
                }
            }
            let mut headers = match build_sigv4_headers(
                "PUT",
                &url,
                &cfg.r2_region,
                &cfg.r2_access_key_id,
                &cfg.r2_secret_access_key,
                &snapshot_sha,
                &extra,
                &amz_date,
            ) {
                Ok(h) => h,
                Err(e) => {
                    self.record_error(&e).await;
                    return Err(e);
                }
            };
            headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/x-sqlite3"));

            match self
                .client
                .put(url.clone())
                .headers(headers)
                .body(bytes.clone())
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    let new_etag = normalize_strong_etag(resp.headers()).or(current_etag.clone());
                    let should_version = {
                        let mut st = self.state.write().await;
                        st.last_uploaded_fp = Some(tier1_fp);
                        st.last_snapshot_sha256 = Some(snapshot_sha.clone());
                        st.last_etag = new_etag.clone();
                        st.conflict_detected = false;
                        st.last_upload_instant = Some(Instant::now());
                        st.status.last_sync_at = Some(Utc::now().to_rfc3339());
                        st.status.last_sync_bytes = Some(bytes.len());
                        st.status.last_sync_reason = Some(reason.to_string());
                        st.status.last_error = None;
                        st.status.conflict_detected = false;
                        st.status.remote_etag = new_etag;
                        st.status.sync_count += 1;
                        tracing::info!(
                            bytes = bytes.len(),
                            reason = %reason,
                            sync_count = st.status.sync_count,
                            "Uploaded SQLite snapshot to R2"
                        );
                        if let Some(ref plugins) = self.plugins {
                            if plugins.is_enabled("backup.r2_pitr") {
                                let pitr_cfg = plugins.get_config("backup.r2_pitr");
                                let min_sec = pitr_cfg
                                    .get("min_interval_sec")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(300);
                                let max_ver = pitr_cfg
                                    .get("max_versions")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(24)
                                    .clamp(1, 200) as usize;
                                let due = is_manual_force
                                    || st
                                        .last_version_instant
                                        .map(|t| t.elapsed() >= Duration::from_secs(min_sec))
                                        .unwrap_or(true);
                                if due {
                                    Some(max_ver)
                                } else {
                                    None
                                }
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    };

                    if let Some(max_versions) = should_version {
                        match self
                            .upload_versioned_snapshot(&bytes, &snapshot_sha, max_versions)
                            .await
                        {
                            Ok(ver_key) => {
                                let mut st = self.state.write().await;
                                st.last_version_instant = Some(Instant::now());
                                tracing::info!(key = %ver_key, "Archived compressed R2 PITR snapshot");
                            }
                            Err(e) => {
                                tracing::warn!(error = %e, "Failed archiving compressed R2 PITR snapshot");
                            }
                        }
                    }
                    return Ok(true);
                }
                Ok(resp) if resp.status() == StatusCode::PRECONDITION_FAILED => {
                    if !is_manual_force && !rolling_etag_refreshed && sync_count == 0 {
                        if let Some(meta) = self.head_remote_metadata(&cfg, &url).await {
                            let within_rolling_window = match meta.last_modified {
                                Some(lm) => {
                                    lm <= self.boot_utc
                                        + chrono::Duration::seconds(R2_ROLLING_OVERLAP_WINDOW_SECS)
                                }
                                None => {
                                    self.boot_instant.elapsed()
                                        <= Duration::from_secs(
                                            R2_ROLLING_OVERLAP_WINDOW_SECS as u64,
                                        )
                                }
                            };
                            if meta.is_backend_writer
                                && within_rolling_window
                                && current_etag.as_deref() != Some(meta.etag.as_str())
                            {
                                tracing::info!(
                                    old_etag = ?current_etag,
                                    new_etag = %meta.etag,
                                    remote_last_modified = ?meta.last_modified,
                                    boot_utc = %self.boot_utc,
                                    uptime_secs = self.boot_instant.elapsed().as_secs(),
                                    reason = %reason,
                                    "Refreshed R2 ETag after rolling-deploy overlap; retrying conditional PUT"
                                );
                                rolling_etag_refreshed = true;
                                current_etag = Some(meta.etag.clone());
                                let mut st = self.state.write().await;
                                st.last_etag = Some(meta.etag.clone());
                                st.status.remote_etag = Some(meta.etag);
                                continue;
                            }
                        }
                    }

                    let msg = "检测到 R2 数据库存在外部修改冲突 (HTTP 412)，已停止自动覆写以保护您的手工修改；请重启容器加载最新库，或在设置页手动强制覆盖".to_string();
                    {
                        let mut st = self.state.write().await;
                        st.conflict_detected = true;
                        st.status.conflict_detected = true;
                        st.status.last_error = Some(msg.clone());
                    }
                    tracing::error!(reason = %reason, "R2 PUT HTTP 412 Precondition Failed — external modification detected, halting auto-overwrite");
                    if let Some(ref n) = self.notifier {
                        n.send_alert_with_cooldown(
                            "r2_etag_conflict",
                            300,
                            "🚨 <b>【R2 备份冲突 - 已阻止覆盖】</b>\n检测到 Cloudflare R2 中的 <code>app.db</code> 已被外部手动修改 (HTTP 412)。\n系统已自动停止上传覆盖，保护您的修改不被冲掉；请重启 Koyeb 容器以加载最新数据库，或在设置页手动强制覆盖。",
                        )
                        .await;
                    }
                    return Err(msg);
                }
                Ok(resp) => {
                    let status = resp.status();
                    let body_txt = resp.text().await.unwrap_or_default();
                    last_err = format!("R2 PUT HTTP {status}: {body_txt}");
                    if !status.is_server_error() {
                        break;
                    }
                }
                Err(e) => {
                    last_err = format!("R2 PUT network error: {e}");
                }
            }

            if attempt < backoffs_ms.len() {
                tokio::time::sleep(Duration::from_millis(backoffs_ms[attempt])).await;
            }
        }

        self.record_error(&last_err).await;
        Err(last_err)
    }

    async fn record_error(&self, err: &str) {
        let mut st = self.state.write().await;
        st.status.last_error = Some(err.to_string());
        tracing::warn!(error = %err, "R2 backup sync error");
    }

    pub async fn upload_versioned_snapshot(
        &self,
        raw_sqlite: &[u8],
        raw_sha: &str,
        max_versions: usize,
    ) -> Result<String, String> {
        let cfg = self.config.snapshot();
        let prefix = version_prefix_for_key(&cfg.r2_object_key);
        let key = format!("{prefix}{}.db.gz", Utc::now().format("%Y%m%dT%H%M%SZ_%3f"));
        let gz_bytes = gzip_bytes(raw_sqlite)?;
        let gz_sha = sha256_hex(&gz_bytes);
        let raw_len_str = raw_sqlite.len().to_string();

        let url = build_object_url(&cfg.r2_endpoint, &cfg.r2_bucket, &key)?;
        let amz_date = current_amz_date();
        let extra = vec![
            ("content-type", "application/gzip"),
            ("x-amz-meta-sha256", gz_sha.as_str()),
            ("x-amz-meta-raw-sha256", raw_sha),
            ("x-amz-meta-raw-bytes", raw_len_str.as_str()),
        ];
        let mut headers = build_sigv4_headers(
            "PUT",
            &url,
            &cfg.r2_region,
            &cfg.r2_access_key_id,
            &cfg.r2_secret_access_key,
            &gz_sha,
            &extra,
            &amz_date,
        )?;
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/gzip"));

        let resp = self
            .client
            .put(url)
            .headers(headers)
            .body(gz_bytes)
            .send()
            .await
            .map_err(|e| format!("R2 PITR PUT network error: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body_txt = resp.text().await.unwrap_or_default();
            return Err(format!("R2 PITR PUT HTTP {status}: {body_txt}"));
        }

        // Best-effort retention pruning
        if let Ok(existing) = self.list_snapshots().await {
            if existing.len() > max_versions {
                for stale in existing.into_iter().skip(max_versions) {
                    let _ = self.delete_object(&stale.key).await;
                }
            }
        }
        Ok(key)
    }

    async fn delete_object(&self, key: &str) -> Result<(), String> {
        let cfg = self.config.snapshot();
        let url = build_object_url(&cfg.r2_endpoint, &cfg.r2_bucket, key)?;
        let empty_sha = sha256_hex(&[]);
        let amz_date = current_amz_date();
        let headers = build_sigv4_headers(
            "DELETE",
            &url,
            &cfg.r2_region,
            &cfg.r2_access_key_id,
            &cfg.r2_secret_access_key,
            &empty_sha,
            &[],
            &amz_date,
        )?;
        let resp = self
            .client
            .delete(url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| format!("R2 DELETE error: {e}"))?;
        if !resp.status().is_success() && resp.status() != StatusCode::NOT_FOUND {
            return Err(format!("R2 DELETE HTTP {}", resp.status()));
        }
        Ok(())
    }

    pub async fn list_snapshots(&self) -> Result<Vec<R2SnapshotVersion>, String> {
        if !self.is_enabled() {
            return Ok(Vec::new());
        }
        let cfg = self.config.snapshot();
        let prefix = version_prefix_for_key(&cfg.r2_object_key);
        let url = build_list_objects_url(&cfg.r2_endpoint, &cfg.r2_bucket, &prefix)?;
        let empty_sha = sha256_hex(&[]);
        let amz_date = current_amz_date();
        let headers = build_sigv4_headers(
            "GET",
            &url,
            &cfg.r2_region,
            &cfg.r2_access_key_id,
            &cfg.r2_secret_access_key,
            &empty_sha,
            &[],
            &amz_date,
        )?;
        let resp = self
            .client
            .get(url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| format!("R2 list error: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let txt = resp.text().await.unwrap_or_default();
            return Err(format!("R2 list HTTP {status}: {txt}"));
        }
        let xml = resp.text().await.map_err(|e| format!("R2 list read error: {e}"))?;
        let mut items = parse_list_objects_xml(&xml);
        items.retain(|it| it.key.ends_with(".db.gz") || it.key.ends_with(".db"));
        items.sort_by(|a, b| b.key.cmp(&a.key));
        Ok(items)
    }

    pub async fn rollback_snapshot(&self, key: &str) -> Result<Value, String> {
        if !self.is_enabled() {
            return Err("R2 backup is disabled".to_string());
        }
        let cfg = self.config.snapshot();
        let prefix = version_prefix_for_key(&cfg.r2_object_key);
        let clean_key = key.trim().trim_start_matches('/');
        if !clean_key.starts_with(&prefix) || clean_key.contains("..") {
            return Err("非法的快照版本路径".to_string());
        }

        let _guard = self.sync_lock.lock().await;
        let url = build_object_url(&cfg.r2_endpoint, &cfg.r2_bucket, clean_key)?;
        let empty_sha = sha256_hex(&[]);
        let amz_date = current_amz_date();
        let headers = build_sigv4_headers(
            "GET",
            &url,
            &cfg.r2_region,
            &cfg.r2_access_key_id,
            &cfg.r2_secret_access_key,
            &empty_sha,
            &[],
            &amz_date,
        )?;
        let resp = self
            .client
            .get(url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| format!("下载快照失败: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("下载快照失败 HTTP {}", resp.status()));
        }
        let meta_sha = resp
            .headers()
            .get("x-amz-meta-sha256")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_ascii_lowercase());
        let meta_raw_sha = resp
            .headers()
            .get("x-amz-meta-raw-sha256")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_ascii_lowercase());
        let body = resp
            .bytes()
            .await
            .map_err(|e| format!("读取快照数据失败: {e}"))?;

        if let Some(exp) = meta_sha {
            let actual = sha256_hex(&body);
            if !exp.is_empty() && exp != actual {
                return Err(format!("快照校验失败: expected {exp}, got {actual}"));
            }
        }

        let raw_bytes = if body.len() >= 2 && body[0] == 0x1f && body[1] == 0x8b {
            gunzip_bytes(&body)?
        } else {
            body.to_vec()
        };
        if raw_bytes.len() < MIN_SQLITE_BYTES || &raw_bytes[..16] != SQLITE_MAGIC {
            return Err("快照文件不是有效的 SQLite 数据库".to_string());
        }
        let raw_sha = sha256_hex(&raw_bytes);
        if let Some(exp) = meta_raw_sha {
            if !exp.is_empty() && exp != raw_sha {
                return Err(format!("解压后 SHA-256 校验失败: expected {exp}, got {raw_sha}"));
            }
        }

        let tmp_path = std::env::temp_dir().join(format!(
            "okx_pitr_restore_{}.db",
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::write(&tmp_path, &raw_bytes)
            .map_err(|e| format!("写入临时快照失败: {e}"))?;

        let tables_res = self.apply_pitr_attach_restore(&tmp_path).await;
        let _ = std::fs::remove_file(&tmp_path);
        let tables_restored = tables_res?;

        // Push restored DB back to primary R2 object
        let primary_url = build_object_url(&cfg.r2_endpoint, &cfg.r2_bucket, &cfg.r2_object_key)?;
        let amz_date_put = current_amz_date();
        let extra = vec![
            ("content-type", "application/x-sqlite3"),
            ("x-amz-meta-sha256", raw_sha.as_str()),
            ("x-amz-meta-writer", R2_WRITER_TAG),
        ];
        let mut put_headers = build_sigv4_headers(
            "PUT",
            &primary_url,
            &cfg.r2_region,
            &cfg.r2_access_key_id,
            &cfg.r2_secret_access_key,
            &raw_sha,
            &extra,
            &amz_date_put,
        )?;
        put_headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/x-sqlite3"));
        if let Ok(put_resp) = self
            .client
            .put(primary_url)
            .headers(put_headers)
            .body(raw_bytes.clone())
            .send()
            .await
        {
            if put_resp.status().is_success() {
                let new_etag = normalize_strong_etag(put_resp.headers());
                let fp = compute_tier1_fingerprint(&self.pool).await.ok();
                let mut st = self.state.write().await;
                st.last_uploaded_fp = fp;
                st.last_snapshot_sha256 = Some(raw_sha.clone());
                st.last_etag = new_etag.clone();
                st.conflict_detected = false;
                st.status.conflict_detected = false;
                st.status.remote_etag = new_etag;
                st.status.last_sync_at = Some(Utc::now().to_rfc3339());
                st.status.last_sync_bytes = Some(raw_bytes.len());
                st.status.last_sync_reason = Some("pitr_rollback".to_string());
                st.status.sync_count += 1;
            }
        }

        Ok(json!({
            "rolled_back_key": clean_key,
            "restored_bytes": raw_bytes.len(),
            "tables_restored": tables_restored,
            "sha256": raw_sha,
        }))
    }

    async fn apply_pitr_attach_restore(&self, src_path: &Path) -> Result<usize, String> {
        const TIER1_TABLES: &[&str] = &[
            "users",
            "user_devices",
            "enrollment_codes",
            "monitored_traders",
            "trader_subscriptions",
            "trader_positions",
            "copy_trade_positions",
            "copy_trade_orders",
            "copy_trade_pending_orders",
            "trader_copy_rules",
            "martin_slots",
            "martin_state",
            "martin_fills",
            "martin_alerts",
            "price_alerts",
            "runtime_configs",
            "user_configs",
            "exchange_account_claims",
            "risk_limits",
            "copy_rules",
            "position_events",
        ];

        let mut conn = self
            .pool
            .acquire()
            .await
            .map_err(|e| format!("获取数据库连接失败: {e}"))?;
        let escaped_path = src_path.to_string_lossy().replace('\'', "''");
        let attach_sql = format!("ATTACH DATABASE '{escaped_path}' AS pitr_src");
        sqlx::query(&attach_sql)
            .execute(&mut *conn)
            .await
            .map_err(|e| format!("ATTACH 快照失败: {e}"))?;

        let res = async {
            let src_tables: Vec<String> = sqlx::query_scalar(
                "SELECT name FROM pitr_src.sqlite_master WHERE type = 'table'",
            )
            .fetch_all(&mut *conn)
            .await
            .map_err(|e| format!("读取快照表结构失败: {e}"))?;

            let main_tables: Vec<String> = sqlx::query_scalar(
                "SELECT name FROM main.sqlite_master WHERE type = 'table'",
            )
            .fetch_all(&mut *conn)
            .await
            .map_err(|e| format!("读取当前表结构失败: {e}"))?;

            sqlx::query("PRAGMA foreign_keys = OFF")
                .execute(&mut *conn)
                .await
                .map_err(|e| format!("关闭外键约束失败: {e}"))?;
            sqlx::query("BEGIN IMMEDIATE")
                .execute(&mut *conn)
                .await
                .map_err(|e| format!("开启回滚事务失败: {e}"))?;

            let mut restored_count = 0usize;
            for table in TIER1_TABLES {
                let in_src = src_tables.iter().any(|t| t == table);
                let in_main = main_tables.iter().any(|t| t == table);
                if !in_src || !in_main {
                    continue;
                }
                let main_cols: Vec<String> =
                    sqlx::query(&format!("PRAGMA main.table_info(\"{table}\")"))
                        .fetch_all(&mut *conn)
                        .await
                        .map_err(|e| format!("读取 main.{table} 列信息失败: {e}"))?
                        .into_iter()
                        .filter_map(|r| r.try_get::<String, _>("name").ok())
                        .collect();
                let src_cols: Vec<String> =
                    sqlx::query(&format!("PRAGMA pitr_src.table_info(\"{table}\")"))
                        .fetch_all(&mut *conn)
                        .await
                        .map_err(|e| format!("读取 pitr_src.{table} 列信息失败: {e}"))?
                        .into_iter()
                        .filter_map(|r| r.try_get::<String, _>("name").ok())
                        .collect();
                let common: Vec<String> = main_cols
                    .into_iter()
                    .filter(|c| src_cols.iter().any(|sc| sc == c))
                    .collect();
                if common.is_empty() {
                    continue;
                }
                let col_list = common
                    .iter()
                    .map(|c| format!("\"{c}\""))
                    .collect::<Vec<_>>()
                    .join(", ");

                if let Err(e) = sqlx::query(&format!("DELETE FROM main.\"{table}\""))
                    .execute(&mut *conn)
                    .await
                {
                    let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                    let _ = sqlx::query("PRAGMA foreign_keys = ON").execute(&mut *conn).await;
                    return Err(format!("清空 main.{table} 失败: {e}"));
                }
                if let Err(e) = sqlx::query(&format!(
                    "INSERT INTO main.\"{table}\" ({col_list}) SELECT {col_list} FROM pitr_src.\"{table}\""
                ))
                .execute(&mut *conn)
                .await
                {
                    let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                    let _ = sqlx::query("PRAGMA foreign_keys = ON").execute(&mut *conn).await;
                    return Err(format!("恢复 main.{table} 失败: {e}"));
                }
                restored_count += 1;
            }

            sqlx::query("COMMIT")
                .execute(&mut *conn)
                .await
                .map_err(|e| format!("提交回滚事务失败: {e}"))?;
            let _ = sqlx::query("PRAGMA foreign_keys = ON")
                .execute(&mut *conn)
                .await;
            Ok(restored_count)
        }
        .await;

        let _ = sqlx::query("DETACH DATABASE pitr_src")
            .execute(&mut *conn)
            .await;
        res
    }

    pub fn spawn_background(
        self: &Arc<Self>,
        cancel: CancellationToken,
    ) -> Option<tokio::task::JoinHandle<()>> {
        if !self.is_enabled() {
            tracing::info!("R2 backup disabled (missing R2_* env vars / SENTINEL_BOOT or in-memory DB)");
            return None;
        }
        let svc = self.clone();
        let mut poll_secs = svc.config.snapshot().r2_sync_interval_sec.clamp(5, 300);
        let mut reload_rx = svc.config.subscribe();
        Some(tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(poll_secs));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    res = reload_rx.changed() => {
                        if res.is_err() {
                            break;
                        }
                        let next_secs = svc.config.snapshot().r2_sync_interval_sec.clamp(5, 300);
                        if next_secs != poll_secs {
                            poll_secs = next_secs;
                            interval = tokio::time::interval(Duration::from_secs(poll_secs));
                            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                            tracing::info!(r2_sync_interval_sec = poll_secs, "R2 backup sync interval updated live");
                        }
                    }
                    _ = svc.notify.notified() => {
                        tokio::select! {
                            _ = cancel.cancelled() => break,
                            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                        }
                        if let Err(e) = svc.sync_if_needed(false, "event").await {
                            tracing::warn!(error = %e, "Event-triggered R2 backup failed");
                        }
                    }
                    _ = interval.tick() => {
                        if let Err(e) = svc.sync_if_needed(false, "poll").await {
                            tracing::warn!(error = %e, "Periodic R2 backup failed");
                        }
                    }
                }
            }
        }))
    }
}

pub fn version_prefix_for_key(object_key: &str) -> String {
    let trimmed = object_key.trim().trim_start_matches('/');
    match trimmed.rsplit_once('/') {
        Some((dir, _)) if !dir.is_empty() => format!("{dir}/versions/"),
        _ => "versions/".to_string(),
    }
}

pub fn build_list_objects_url(endpoint: &str, bucket: &str, prefix: &str) -> Result<Url, String> {
    let base = endpoint.trim_end_matches('/');
    let bucket_seg = bucket.trim_matches('/');
    if base.is_empty() || bucket_seg.is_empty() {
        return Err("R2 endpoint or bucket is empty".to_string());
    }
    let encoded_bucket = encode_s3_segment(bucket_seg);
    let encoded_prefix = encode_s3_segment(prefix);
    // Keep query params sorted alphabetically for AWS SigV4 canonical query string
    let full = format!("{base}/{encoded_bucket}?list-type=2&prefix={encoded_prefix}");
    Url::parse(&full).map_err(|e| format!("Invalid R2 list URL '{full}': {e}"))
}

pub fn gzip_bytes(raw: &[u8]) -> Result<Vec<u8>, String> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(raw)
        .map_err(|e| format!("gzip compress write error: {e}"))?;
    enc.finish()
        .map_err(|e| format!("gzip compress finish error: {e}"))
}

pub fn gunzip_bytes(gz: &[u8]) -> Result<Vec<u8>, String> {
    let mut dec = GzDecoder::new(gz);
    let mut out = Vec::new();
    dec.read_to_end(&mut out)
        .map_err(|e| format!("gzip decompress error: {e}"))?;
    Ok(out)
}

fn extract_xml_tag(block: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = block.find(&open)? + open.len();
    let end = block[start..].find(&close)? + start;
    Some(block[start..end].trim().to_string())
}

fn parse_list_objects_xml(xml: &str) -> Vec<R2SnapshotVersion> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<Contents>") {
        let after_start = &rest[start + "<Contents>".len()..];
        let Some(end) = after_start.find("</Contents>") else {
            break;
        };
        let block = &after_start[..end];
        rest = &after_start[end + "</Contents>".len()..];
        let Some(key) = extract_xml_tag(block, "Key") else {
            continue;
        };
        let name = key.rsplit('/').next().unwrap_or(&key).to_string();
        let size_bytes = extract_xml_tag(block, "Size")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let last_modified = extract_xml_tag(block, "LastModified").unwrap_or_default();
        let etag = extract_xml_tag(block, "ETag")
            .map(|e| e.replace("&quot;", "\"").trim().to_string())
            .filter(|e| !e.is_empty());
        let compressed = key.ends_with(".gz");
        out.push(R2SnapshotVersion {
            key,
            name,
            size_bytes,
            last_modified,
            etag,
            compressed,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_http_last_modified_handles_imf_fixdate_and_rfc2822() {
        let imf = parse_http_last_modified("Tue, 29 Dec 2026 14:21:15 GMT").unwrap();
        let rfc2822 = parse_http_last_modified("Tue, 29 Dec 2026 14:21:15 +0000").unwrap();
        assert_eq!(imf, rfc2822);
        assert_eq!(imf.to_rfc3339(), "2026-12-29T14:21:15+00:00");
        assert!(parse_http_last_modified("not-a-date").is_none());
        assert!(parse_http_last_modified("").is_none());
    }
}
