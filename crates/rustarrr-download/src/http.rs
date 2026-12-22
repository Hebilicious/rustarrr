use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use futures::StreamExt;
use reqwest::Client;
use reqwest::header::{HeaderMap, RETRY_AFTER};
use rustarrr_domain::ExtensionError;
use tokio::io::AsyncWriteExt;
use url::Url;

static STAGING_FILE_SEQ: AtomicU64 = AtomicU64::new(0);
const MAX_MEDIA_REDIRECTS: usize = 5;

#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

pub fn redact_url(raw: &str) -> String {
    let Ok(mut parsed) = Url::parse(raw) else {
        return "<invalid-url>".to_owned();
    };
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    parsed.set_query(None);
    parsed.set_fragment(None);
    parsed.to_string()
}

pub fn validate_http_base_url(raw: &str) -> Result<Url, ExtensionError> {
    let parsed = Url::parse(raw.trim()).map_err(|e| ExtensionError::InvalidInput {
        message: format!("invalid base url: {e}"),
    })?;
    match parsed.scheme() {
        "http" | "https" => {}
        scheme => {
            return Err(ExtensionError::InvalidInput {
                message: format!("unsupported url scheme `{scheme}`"),
            });
        }
    }
    if parsed.host_str().is_none() {
        return Err(ExtensionError::InvalidInput {
            message: "base url missing host".to_owned(),
        });
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ExtensionError::InvalidInput {
            message: "base url must not embed credentials".to_owned(),
        });
    }
    Ok(parsed)
}

pub fn join_same_origin(base: &Url, path_and_query: &str) -> Result<Url, ExtensionError> {
    let normalized = path_and_query.trim();
    if normalized.contains("://") || normalized.starts_with("//") {
        return Err(ExtensionError::InvalidInput {
            message: "cross-origin path rejected".to_owned(),
        });
    }
    let joined = base
        .join(normalized)
        .map_err(|e| ExtensionError::InvalidInput {
            message: format!("failed to construct same-origin url: {e}"),
        })?;
    if !is_same_origin(base, &joined) {
        return Err(ExtensionError::InvalidInput {
            message: "resolved url violates same-origin policy".to_owned(),
        });
    }
    Ok(joined)
}

pub fn is_same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

pub fn parse_retry_after(headers: &HeaderMap) -> Option<u64> {
    let raw = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(secs) = raw.parse::<u64>() {
        return Some(secs);
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc2822(raw) {
        let delta = dt
            .with_timezone(&chrono::Utc)
            .signed_duration_since(chrono::Utc::now());
        return u64::try_from(delta.num_seconds().max(0)).ok();
    }
    None
}

pub fn sanitize_reqwest_error(err: reqwest::Error) -> ExtensionError {
    let is_timeout = err.is_timeout();
    let without_url = err.without_url();
    if is_timeout {
        ExtensionError::Unavailable {
            message: format!("http request timed out: {without_url}"),
        }
    } else {
        ExtensionError::Unavailable {
            message: format!("http request failed: {without_url}"),
        }
    }
}

pub fn sanitize_filename(raw: &str) -> String {
    let base = Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("download.bin");
    let cleaned: String = base
        .chars()
        .map(|c| match c {
            '/' | '\\' | '\0' => '_',
            _ => c,
        })
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "download.bin".to_owned()
    } else {
        cleaned
    }
}

pub fn disambiguate_filename(used_lower: &mut HashSet<String>, raw: &str) -> String {
    let safe = sanitize_filename(raw);
    if used_lower.insert(safe.to_ascii_lowercase()) {
        return safe;
    }

    let path = Path::new(&safe);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&safe);
    let ext = path.extension().and_then(|s| s.to_str());

    let mut suffix = 2usize;
    loop {
        let candidate = match ext {
            Some(e) if !e.is_empty() => format!("{stem}_{suffix}.{e}"),
            _ => format!("{stem}_{suffix}"),
        };
        if used_lower.insert(candidate.to_ascii_lowercase()) {
            return candidate;
        }
        suffix += 1;
    }
}

pub fn normalize_infohash_hex(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() == 40 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(trimmed.to_ascii_lowercase());
    }
    if trimmed.len() == 32 {
        return decode_base32_sha1_hex(trimmed);
    }
    None
}

fn decode_base32_sha1_hex(raw: &str) -> Option<String> {
    let mut bytes = [0u8; 20];
    let mut bit_buf = 0u32;
    let mut bit_len = 0u32;
    let mut out_idx = 0usize;

    for ch in raw.bytes() {
        let val = match ch {
            b'A'..=b'Z' => ch - b'A',
            b'a'..=b'z' => ch - b'a',
            b'2'..=b'7' => ch - b'2' + 26,
            _ => return None,
        };
        bit_buf = (bit_buf << 5) | u32::from(val);
        bit_len += 5;
        while bit_len >= 8 {
            bit_len -= 8;
            bytes[out_idx] = ((bit_buf >> bit_len) & 0xff) as u8;
            out_idx += 1;
        }
    }

    if out_idx != 20 || bit_len != 0 {
        return None;
    }

    let mut hex = String::with_capacity(40);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Some(hex)
}

pub fn extract_infohash_from_magnet(magnet: &str) -> Option<String> {
    let lower = magnet.to_ascii_lowercase();
    let marker = "xt=urn:btih:";
    let start = lower.find(marker)? + marker.len();
    let rest = &magnet[start..];
    let hash = rest.split('&').next()?.trim();
    normalize_infohash_hex(hash)
}

pub fn magnet_from_infohash(info_hash: &str) -> String {
    format!("magnet:?xt=urn:btih:{}", info_hash.trim())
}

pub fn build_media_redirect_policy(allow_insecure_http: bool) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_MEDIA_REDIRECTS {
            return attempt.error("too many media redirects");
        }
        let scheme = attempt.url().scheme();
        if scheme == "https" || (allow_insecure_http && scheme == "http") {
            attempt.follow()
        } else {
            let msg = format!("blocked redirect to disallowed scheme `{scheme}`");
            attempt.error(msg)
        }
    })
}

pub async fn download_to_path_atomic<F>(
    client: &Client,
    url: &str,
    dest_dir: &Path,
    filename: &str,
    allow_insecure_http: bool,
    mut on_progress: F,
) -> Result<(PathBuf, u64), ExtensionError>
where
    F: FnMut(u64, u64),
{
    let parsed = Url::parse(url).map_err(|_| ExtensionError::InvalidInput {
        message: "invalid download url".to_owned(),
    })?;
    let scheme = parsed.scheme();
    if !(scheme == "https" || (allow_insecure_http && scheme == "http")) {
        return Err(ExtensionError::InvalidInput {
            message: format!("refusing non-HTTPS media download scheme `{scheme}`"),
        });
    }

    tokio::fs::create_dir_all(dest_dir)
        .await
        .map_err(|e| ExtensionError::Internal {
            message: format!("failed to create download directory: {e}"),
        })?;

    let safe_name = sanitize_filename(filename);
    let final_path = dest_dir.join(&safe_name);
    let seq = STAGING_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp_path = dest_dir.join(format!(".{safe_name}.{}.{seq}.part", std::process::id()));

    let resp = client
        .get(parsed)
        .send()
        .await
        .map_err(sanitize_reqwest_error)?;
    let status = resp.status();
    if status == reqwest::StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS {
        return Err(ExtensionError::DmcaInfringing {
            message: "HTTP 451 downloading media file".to_owned(),
        });
    }
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err(ExtensionError::RateLimited {
            message: "HTTP 429 downloading media file".to_owned(),
            retry_after_secs: parse_retry_after(resp.headers()),
        });
    }
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(ExtensionError::Unauthorized {
            message: format!("HTTP {} downloading media file", status.as_u16()),
        });
    }
    if !status.is_success() {
        return Err(ExtensionError::Unavailable {
            message: format!("HTTP {} downloading media file", status.as_u16()),
        });
    }

    let total_bytes = resp.content_length().unwrap_or(0);
    let mut file =
        tokio::fs::File::create(&temp_path)
            .await
            .map_err(|e| ExtensionError::Internal {
                message: format!("failed to create staging file: {e}"),
            })?;

    let mut downloaded = 0u64;
    let mut stream = resp.bytes_stream();
    while let Some(chunk_res) = stream.next().await {
        let chunk = match chunk_res {
            Ok(c) => c,
            Err(e) => {
                drop(file);
                let _ = tokio::fs::remove_file(&temp_path).await;
                return Err(sanitize_reqwest_error(e));
            }
        };
        if let Err(e) = file.write_all(&chunk).await {
            drop(file);
            let _ = tokio::fs::remove_file(&temp_path).await;
            return Err(ExtensionError::Internal {
                message: format!("failed writing staging file: {e}"),
            });
        }
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        on_progress(downloaded, total_bytes.max(downloaded));
    }

    if let Err(e) = file.flush().await {
        drop(file);
        let _ = tokio::fs::remove_file(&temp_path).await;
        return Err(ExtensionError::Internal {
            message: format!("failed flushing staging file: {e}"),
        });
    }
    if let Err(e) = file.sync_all().await {
        drop(file);
        let _ = tokio::fs::remove_file(&temp_path).await;
        return Err(ExtensionError::Internal {
            message: format!("failed syncing staging file: {e}"),
        });
    }
    drop(file);

    tokio::fs::rename(&temp_path, &final_path)
        .await
        .map_err(|e| ExtensionError::Internal {
            message: format!("failed finalizing download file: {e}"),
        })?;

    Ok((final_path, downloaded))
}

pub fn progress_bps(downloaded: u64, total: u64) -> u16 {
    if total == 0 {
        return 0;
    }
    let scaled = (u128::from(downloaded).saturating_mul(10_000)) / u128::from(total);
    scaled.min(10_000) as u16
}
