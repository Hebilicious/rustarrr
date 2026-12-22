use std::collections::BTreeMap;
use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use schematic::schema::SchemaGenerator;
use schematic::schema::json_schema::{JsonSchemaOptions, JsonSchemaRenderer};
use schematic::{
    Config, ConfigLoader, HandlerError, ParseEnvResult, Schema, SchemaBuilder, Schematic,
    ValidateError, ValidateResult,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use thiserror::Error;
use url::Url;

const KNOWN_ENV_VARS: &[&str] = &[
    "RUSTARRR_CONFIG",
    "RUSTARRR_SHADOW_MODE",
    "RUSTARRR_API_TOKEN",
    "RUSTARRR_DB_URL",
    "RUSTARRR_DB_PATH",
    "RUSTARRR_DB_NAMESPACE",
    "RUSTARRR_DB_NAME",
    "RUSTARRR_DB_TOKEN",
    "RUSTARRR_DB_USER",
    "RUSTARRR_DB_PASS",
    "RUSTARRR_LIBRARY_ROOT",
    "RUSTARRR_DOWNLOAD_ROOT",
    "RUSTARRR_JELLYFIN_PROVIDER_ID_TAGS",
    "RUSTARRR_JELLYFIN_URL",
    "RUSTARRR_JELLYFIN_API_KEY",
    "RADARR_URL",
    "RADARR_API_KEY",
    "SONARR_URL",
    "SONARR_API_KEY",
    "PROWLARR_URL",
    "PROWLARR_API_KEY",
    "BAZARR_URL",
    "BAZARR_API_KEY",
    "RUSTARRR_META_PROXY",
    "RUSTARRR_ANILIST_URL",
    "RUSTARRR_ANILIST_TOKEN",
    "RUSTARRR_TMDB_API_KEY",
    "RUSTARRR_TVDB_API_KEY",
    "RUSTARRR_RADARR_PROXY_URL",
    "RUSTARRR_SKYHOOK_URL",
    "RUSTARRR_CARDIGANN_CACHE_DIR",
    "RUSTARRR_REAL_DEBRID_TOKEN",
    "RUSTARRR_BITTORRENT_ENABLED",
    "RUSTARRR_BITTORRENT_LISTEN_ADDR",
    "RUSTARRR_QBIT_URL",
    "RUSTARRR_QBIT_USER",
    "RUSTARRR_QBIT_PASS",
    "RUSTARRR_DOWNLOAD_POLL_INTERVAL_SECS",
    "RUSTARRR_SUBTITLE_CACHE_DIR",
    "RUSTARRR_OPENSUBTITLES_API_KEY",
    "RUSTARRR_OPENSUBTITLES_URL",
    "RUSTARRR_SUBDL_API_KEY",
    "RUSTARRR_SUBDL_URL",
    "RUSTARRR_LLM_TRANSLATE_URL",
    "RUSTARRR_LLM_TRANSLATE_API_KEY",
    "RUSTARRR_LLM_TRANSLATE_MODEL",
    "RUSTARRR_ENABLE_SCHEDULER",
    "RUSTARRR_RSS_INTERVAL_SECS",
    "RUSTARRR_SHADOW_INTERVAL_SECS",
    "RUSTARRR_AIRED_CHECK_INTERVAL_SECS",
    "RUSTARRR_AUTO_IMPORT",
    "RUSTARRR_AUTO_SUBTITLES",
];

#[derive(Debug, Error)]
pub enum AppConfigError {
    #[error("environment variable {var} must be valid UTF-8")]
    InvalidUtf8Env { var: &'static str },
    #[error("configuration error: {0}")]
    Load(String),
    #[error("schema generation error: {0}")]
    Schema(String),
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SecretValue(String);

impl SecretValue {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }
}

impl From<String> for SecretValue {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl FromStr for SecretValue {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self(s.to_owned()))
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl Schematic for SecretValue {
    fn build_schema(schema: SchemaBuilder) -> Schema {
        String::build_schema(schema)
    }
}

pub fn redact_url_for_debug(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Ok(mut parsed) = Url::parse(trimmed) else {
        return "[REDACTED_URL]".to_owned();
    };
    let has_creds = !parsed.username().is_empty() || parsed.password().is_some();
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    parsed.set_query(None);
    parsed.set_fragment(None);
    if has_creds {
        format!("[REDACTED_CREDENTIALS]@{}", parsed.as_str())
    } else {
        parsed.to_string()
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RedactedUrl(String);

impl RedactedUrl {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        self.0.trim()
    }

    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }
}

impl From<String> for RedactedUrl {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl FromStr for RedactedUrl {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self(s.to_owned()))
    }
}

impl fmt::Debug for RedactedUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&redact_url_for_debug(&self.0))
    }
}

impl Schematic for RedactedUrl {
    fn build_schema(schema: SchemaBuilder) -> Schema {
        String::build_schema(schema)
    }
}

fn parse_opt_string(var: String) -> ParseEnvResult<String> {
    let trimmed = var.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    Ok(Some(trimmed.to_owned()))
}

fn parse_opt_secret(var: String) -> ParseEnvResult<SecretValue> {
    let trimmed = var.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    Ok(Some(SecretValue::new(trimmed)))
}

fn parse_opt_url(var: String) -> ParseEnvResult<RedactedUrl> {
    let trimmed = var.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    Ok(Some(RedactedUrl::new(trimmed)))
}

fn parse_opt_path(var: String) -> ParseEnvResult<PathBuf> {
    let trimmed = var.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    Ok(Some(PathBuf::from(trimmed)))
}

fn parse_colon_paths(var: String) -> ParseEnvResult<Vec<PathBuf>> {
    let paths: Vec<PathBuf> = var
        .split(':')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect();
    if paths.is_empty() {
        return Ok(None);
    }
    Ok(Some(paths))
}

pub fn parse_strict_bool_value(raw: &str) -> Result<Option<bool>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(Some(true)),
        "false" | "0" | "no" | "off" => Ok(Some(false)),
        _ => Err(format!(
            "invalid boolean value '{trimmed}' (expected true or false)"
        )),
    }
}

fn parse_shadow_mode_env(var: String) -> ParseEnvResult<bool> {
    parse_strict_bool_value(&var).map_err(|_| {
        HandlerError::new(format!(
            "invalid RUSTARRR_SHADOW_MODE value '{}' (expected true or false)",
            var.trim()
        ))
    })
}

fn parse_strict_bool(var: String) -> ParseEnvResult<bool> {
    parse_strict_bool_value(&var).map_err(HandlerError::new)
}

fn parse_opt_u64(var: String) -> ParseEnvResult<u64> {
    let trimmed = var.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    trimmed
        .parse::<u64>()
        .map(Some)
        .map_err(|err| HandlerError::new(format!("invalid unsigned integer '{trimmed}': {err}")))
}

fn validate_ws_url<D, C>(value: &RedactedUrl, _: &D, _: &C, _: bool) -> ValidateResult {
    let trimmed = value.as_str();
    let parsed = Url::parse(trimmed)
        .map_err(|err| ValidateError::new(format!("invalid websocket URL: {err}")))?;
    match parsed.scheme() {
        "ws" | "wss" if parsed.host_str().is_some() => Ok(()),
        other => Err(ValidateError::new(format!(
            "database URL must use ws:// or wss:// scheme with a host (got '{other}')"
        ))),
    }
}

fn validate_http_url<D, C>(value: &RedactedUrl, _: &D, _: &C, _: bool) -> ValidateResult {
    let trimmed = value.as_str();
    let parsed = Url::parse(trimmed)
        .map_err(|err| ValidateError::new(format!("invalid HTTP URL: {err}")))?;
    match parsed.scheme() {
        "http" | "https" if parsed.host_str().is_some() => Ok(()),
        other => Err(ValidateError::new(format!(
            "endpoint URL must use http:// or https:// scheme with a host (got '{other}')"
        ))),
    }
}

fn validate_socket_addr<D, C>(value: &str, _: &D, _: &C, _: bool) -> ValidateResult {
    let trimmed = value.trim();
    trimmed
        .parse::<SocketAddr>()
        .map(|_| ())
        .map_err(|err| ValidateError::new(format!("invalid socket address '{trimmed}': {err}")))
}

fn validate_min_one_sec<D, C>(value: &u64, _: &D, _: &C, _: bool) -> ValidateResult {
    if *value == 0 {
        return Err(ValidateError::new("interval must be at least 1 second"));
    }
    Ok(())
}

/// SurrealDB storage configuration (`surrealkv://` local path, `ws://`/`wss://` server, or in-memory default).
#[derive(Clone, Debug, PartialEq, Eq, Config)]
pub struct DatabaseConfig {
    /// Remote SurrealDB WebSocket URL (`ws://` or `wss://`).
    #[setting(
        env = "RUSTARRR_DB_URL",
        parse_env = parse_opt_url,
        validate = validate_ws_url
    )]
    pub url: Option<RedactedUrl>,

    /// Embedded SurrealKV directory path.
    #[setting(env = "RUSTARRR_DB_PATH", parse_env = parse_opt_path)]
    pub path: Option<PathBuf>,

    /// SurrealDB namespace for remote connections.
    #[setting(env = "RUSTARRR_DB_NAMESPACE", parse_env = parse_opt_string)]
    pub namespace: Option<String>,

    /// SurrealDB database name for remote connections.
    #[setting(env = "RUSTARRR_DB_NAME", parse_env = parse_opt_string)]
    pub name: Option<String>,

    /// Bearer token for remote SurrealDB authentication.
    #[setting(env = "RUSTARRR_DB_TOKEN", parse_env = parse_opt_secret)]
    pub token: Option<SecretValue>,

    /// Root username for remote SurrealDB authentication.
    #[setting(env = "RUSTARRR_DB_USER", parse_env = parse_opt_secret)]
    pub user: Option<SecretValue>,

    /// Root password for remote SurrealDB authentication.
    #[setting(env = "RUSTARRR_DB_PASS", parse_env = parse_opt_secret)]
    pub pass: Option<SecretValue>,
}

/// Media library roots, download roots, and Jellyfin folder naming options.
#[derive(Clone, Debug, PartialEq, Eq, Config)]
pub struct ImportSectionConfig {
    /// Allowed library destination root directories (colon-separated in `RUSTARRR_LIBRARY_ROOT`).
    #[setting(env = "RUSTARRR_LIBRARY_ROOT", parse_env = parse_colon_paths)]
    pub library_roots: Vec<PathBuf>,

    /// Allowed download staging/source root directories (colon-separated in `RUSTARRR_DOWNLOAD_ROOT`).
    #[setting(env = "RUSTARRR_DOWNLOAD_ROOT", parse_env = parse_colon_paths)]
    pub download_roots: Vec<PathBuf>,

    /// Append Jellyfin provider-ID tags (`[tmdbid-X]` / `[tvdbid-Y]`) to library folder names.
    #[setting(
        default = true,
        env = "RUSTARRR_JELLYFIN_PROVIDER_ID_TAGS",
        parse_env = parse_strict_bool
    )]
    pub jellyfin_provider_id_tags: bool,
}

/// Optional Jellyfin media server connection for path rescan, item lookup, and 4-place delete.
#[derive(Clone, Debug, PartialEq, Eq, Config)]
pub struct JellyfinSectionConfig {
    /// Jellyfin base URL (`http://` or `https://`).
    #[setting(
        env = "RUSTARRR_JELLYFIN_URL",
        parse_env = parse_opt_url,
        validate = validate_http_url
    )]
    pub url: Option<RedactedUrl>,

    /// Jellyfin API key.
    #[setting(env = "RUSTARRR_JELLYFIN_API_KEY", parse_env = parse_opt_secret)]
    pub api_key: Option<SecretValue>,
}

/// Read-only Radarr endpoint for migration and shadow-mode comparison.
#[derive(Clone, Debug, PartialEq, Eq, Config)]
pub struct RadarrLegacyConfig {
    #[setting(env = "RADARR_URL", parse_env = parse_opt_url, validate = validate_http_url)]
    pub url: Option<RedactedUrl>,

    #[setting(env = "RADARR_API_KEY", parse_env = parse_opt_secret)]
    pub api_key: Option<SecretValue>,
}

/// Read-only Sonarr endpoint for migration and shadow-mode comparison.
#[derive(Clone, Debug, PartialEq, Eq, Config)]
pub struct SonarrLegacyConfig {
    #[setting(env = "SONARR_URL", parse_env = parse_opt_url, validate = validate_http_url)]
    pub url: Option<RedactedUrl>,

    #[setting(env = "SONARR_API_KEY", parse_env = parse_opt_secret)]
    pub api_key: Option<SecretValue>,
}

/// Read-only Prowlarr endpoint for migration.
#[derive(Clone, Debug, PartialEq, Eq, Config)]
pub struct ProwlarrLegacyConfig {
    #[setting(
        env = "PROWLARR_URL",
        parse_env = parse_opt_url,
        validate = validate_http_url
    )]
    pub url: Option<RedactedUrl>,

    #[setting(env = "PROWLARR_API_KEY", parse_env = parse_opt_secret)]
    pub api_key: Option<SecretValue>,
}

/// Read-only Bazarr endpoint for migration.
#[derive(Clone, Debug, PartialEq, Eq, Config)]
pub struct BazarrLegacyConfig {
    #[setting(env = "BAZARR_URL", parse_env = parse_opt_url, validate = validate_http_url)]
    pub url: Option<RedactedUrl>,

    #[setting(env = "BAZARR_API_KEY", parse_env = parse_opt_secret)]
    pub api_key: Option<SecretValue>,
}

/// Legacy `*arr` read-only endpoints used by `migrate.import` and shadow mode.
#[derive(Clone, Debug, PartialEq, Eq, Config)]
pub struct LegacySourcesConfig {
    #[setting(nested)]
    pub radarr: RadarrLegacyConfig,

    #[setting(nested)]
    pub sonarr: SonarrLegacyConfig,

    #[setting(nested)]
    pub prowlarr: ProwlarrLegacyConfig,

    #[setting(nested)]
    pub bazarr: BazarrLegacyConfig,
}

/// Metadata providers and proxy configuration.
#[derive(Clone, Debug, PartialEq, Eq, Config)]
pub struct MetadataSectionConfig {
    /// Enable default metadata proxies (Radarr proxy, SkyHook, AniList, Fribb, XEM).
    #[setting(
        default = false,
        env = "RUSTARRR_META_PROXY",
        parse_env = parse_strict_bool
    )]
    pub use_proxy: bool,

    /// Custom AniList GraphQL endpoint URL.
    #[setting(
        env = "RUSTARRR_ANILIST_URL",
        parse_env = parse_opt_url,
        validate = validate_http_url
    )]
    pub anilist_url: Option<RedactedUrl>,

    /// Optional AniList bearer access token.
    #[setting(env = "RUSTARRR_ANILIST_TOKEN", parse_env = parse_opt_secret)]
    pub anilist_token: Option<SecretValue>,

    /// Optional TMDB API key.
    #[setting(env = "RUSTARRR_TMDB_API_KEY", parse_env = parse_opt_secret)]
    pub tmdb_api_key: Option<SecretValue>,

    /// Optional TVDB API key.
    #[setting(env = "RUSTARRR_TVDB_API_KEY", parse_env = parse_opt_secret)]
    pub tvdb_api_key: Option<SecretValue>,

    /// Optional custom Radarr metadata proxy base URL.
    #[setting(
        env = "RUSTARRR_RADARR_PROXY_URL",
        parse_env = parse_opt_url,
        validate = validate_http_url
    )]
    pub radarr_proxy_url: Option<RedactedUrl>,

    /// Optional custom SkyHook metadata proxy base URL.
    #[setting(
        env = "RUSTARRR_SKYHOOK_URL",
        parse_env = parse_opt_url,
        validate = validate_http_url
    )]
    pub skyhook_url: Option<RedactedUrl>,
}

/// Indexer definition cache settings.
#[derive(Clone, Debug, PartialEq, Eq, Config)]
pub struct IndexersSectionConfig {
    /// Local cache directory for fetched Cardigann v12 YAML definitions.
    #[setting(env = "RUSTARRR_CARDIGANN_CACHE_DIR", parse_env = parse_opt_path)]
    pub cardigann_cache_dir: Option<PathBuf>,
}

/// Download client credentials, built-in BitTorrent settings, and polling interval.
#[derive(Clone, Debug, PartialEq, Eq, Config)]
pub struct DownloadsSectionConfig {
    /// Real-Debrid API bearer token.
    #[setting(env = "RUSTARRR_REAL_DEBRID_TOKEN", parse_env = parse_opt_secret)]
    pub real_debrid_token: Option<SecretValue>,

    /// Enable the built-in `librqbit` BitTorrent client.
    #[setting(
        default = false,
        env = "RUSTARRR_BITTORRENT_ENABLED",
        parse_env = parse_strict_bool
    )]
    pub bittorrent_enabled: bool,

    /// Optional socket address (`ip:port`) for built-in BitTorrent listener.
    #[setting(
        env = "RUSTARRR_BITTORRENT_LISTEN_ADDR",
        parse_env = parse_opt_string,
        validate = validate_socket_addr
    )]
    pub bittorrent_listen_addr: Option<String>,

    /// Optional external qBittorrent Web API base URL.
    #[setting(
        env = "RUSTARRR_QBIT_URL",
        parse_env = parse_opt_url,
        validate = validate_http_url
    )]
    pub qbittorrent_url: Option<RedactedUrl>,

    /// Optional external qBittorrent username.
    #[setting(env = "RUSTARRR_QBIT_USER", parse_env = parse_opt_secret)]
    pub qbittorrent_user: Option<SecretValue>,

    /// Optional external qBittorrent password.
    #[setting(env = "RUSTARRR_QBIT_PASS", parse_env = parse_opt_secret)]
    pub qbittorrent_pass: Option<SecretValue>,

    /// Download status polling interval in seconds.
    #[setting(
        default = 5,
        env = "RUSTARRR_DOWNLOAD_POLL_INTERVAL_SECS",
        parse_env = parse_opt_u64,
        validate = validate_min_one_sec
    )]
    pub poll_interval_secs: u64,
}

/// Subtitle providers, cache directory, and optional LLM translation fallback.
#[derive(Clone, Debug, PartialEq, Eq, Config)]
pub struct SubtitlesSectionConfig {
    /// Disk cache directory for extracted embedded reference subtitles.
    #[setting(env = "RUSTARRR_SUBTITLE_CACHE_DIR", parse_env = parse_opt_path)]
    pub cache_dir: Option<PathBuf>,

    /// OpenSubtitles REST API key.
    #[setting(env = "RUSTARRR_OPENSUBTITLES_API_KEY", parse_env = parse_opt_secret)]
    pub opensubtitles_api_key: Option<SecretValue>,

    /// OpenSubtitles REST API base URL.
    #[setting(
        env = "RUSTARRR_OPENSUBTITLES_URL",
        parse_env = parse_opt_url,
        validate = validate_http_url
    )]
    pub opensubtitles_url: Option<RedactedUrl>,

    /// SubDL API key.
    #[setting(env = "RUSTARRR_SUBDL_API_KEY", parse_env = parse_opt_secret)]
    pub subdl_api_key: Option<SecretValue>,

    /// SubDL API base URL.
    #[setting(
        env = "RUSTARRR_SUBDL_URL",
        parse_env = parse_opt_url,
        validate = validate_http_url
    )]
    pub subdl_url: Option<RedactedUrl>,

    /// OpenAI-compatible LLM translation endpoint URL.
    #[setting(
        env = "RUSTARRR_LLM_TRANSLATE_URL",
        parse_env = parse_opt_url,
        validate = validate_http_url
    )]
    pub llm_translate_url: Option<RedactedUrl>,

    /// API key for the LLM translation endpoint.
    #[setting(env = "RUSTARRR_LLM_TRANSLATE_API_KEY", parse_env = parse_opt_secret)]
    pub llm_translate_api_key: Option<SecretValue>,

    /// Model name for LLM subtitle translation (defaults to `gpt-4o-mini`).
    #[setting(env = "RUSTARRR_LLM_TRANSLATE_MODEL", parse_env = parse_opt_string)]
    pub llm_translate_model: Option<String>,
}

/// Autonomous daemon background loop intervals and toggles.
#[derive(Clone, Debug, PartialEq, Eq, Config)]
pub struct DaemonSectionConfig {
    /// Enable autonomous background loops inside `daemon.serve`.
    #[setting(
        default = true,
        env = "RUSTARRR_ENABLE_SCHEDULER",
        parse_env = parse_strict_bool
    )]
    pub enable_scheduler: bool,

    /// Periodic RSS feed sync interval in seconds (default 900s = 15m).
    #[setting(
        default = 900,
        env = "RUSTARRR_RSS_INTERVAL_SECS",
        parse_env = parse_opt_u64,
        validate = validate_min_one_sec
    )]
    pub rss_interval_secs: u64,

    /// Periodic shadow evaluation cycle interval in seconds when `shadow_mode` is true (default 900s = 15m).
    #[setting(
        default = 900,
        env = "RUSTARRR_SHADOW_INTERVAL_SECS",
        parse_env = parse_opt_u64,
        validate = validate_min_one_sec
    )]
    pub shadow_interval_secs: u64,

    /// Periodic aired-episode scan interval in seconds (default 1800s = 30m).
    #[setting(
        default = 1800,
        env = "RUSTARRR_AIRED_CHECK_INTERVAL_SECS",
        parse_env = parse_opt_u64,
        validate = validate_min_one_sec
    )]
    pub aired_check_interval_secs: u64,

    /// Automatically import completed downloads into the media library.
    #[setting(
        default = true,
        env = "RUSTARRR_AUTO_IMPORT",
        parse_env = parse_strict_bool
    )]
    pub auto_import: bool,

    /// Automatically ensure required subtitles after import to emit `library.ready`.
    #[setting(
        default = true,
        env = "RUSTARRR_AUTO_SUBTITLES",
        parse_env = parse_strict_bool
    )]
    pub auto_subtitles: bool,
}

/// Top-level layered configuration for `rustarrr`.
#[derive(Clone, Debug, PartialEq, Eq, Config)]
pub struct RustarrrConfig {
    /// Run in read-only shadow mode beside legacy `*arr` apps (disables mutating capabilities).
    #[setting(
        default = false,
        env = "RUSTARRR_SHADOW_MODE",
        parse_env = parse_shadow_mode_env
    )]
    pub shadow_mode: bool,

    /// Optional bearer token granted local-operator scopes on HTTP, MCP, and Cap'n Proto surfaces.
    #[setting(env = "RUSTARRR_API_TOKEN", parse_env = parse_opt_secret)]
    pub api_token: Option<SecretValue>,

    #[setting(nested)]
    pub database: DatabaseConfig,

    #[setting(nested)]
    pub import: ImportSectionConfig,

    #[setting(nested)]
    pub jellyfin: JellyfinSectionConfig,

    #[setting(nested)]
    pub legacy: LegacySourcesConfig,

    #[setting(nested)]
    pub metadata: MetadataSectionConfig,

    #[setting(nested)]
    pub indexers: IndexersSectionConfig,

    #[setting(nested)]
    pub downloads: DownloadsSectionConfig,

    #[setting(nested)]
    pub subtitles: SubtitlesSectionConfig,

    #[setting(nested)]
    pub daemon: DaemonSectionConfig,
}

fn check_known_env_utf8() -> Result<(), AppConfigError> {
    for &var in KNOWN_ENV_VARS {
        if let Some(raw) = std::env::var_os(var)
            && raw.into_string().is_err()
        {
            return Err(AppConfigError::InvalidUtf8Env { var });
        }
    }
    Ok(())
}

impl RustarrrConfig {
    pub fn load(config_path: Option<&Path>) -> Result<Self, AppConfigError> {
        check_known_env_utf8()?;

        let resolved_path: Option<PathBuf> = match config_path {
            Some(path) => Some(path.to_path_buf()),
            None => std::env::var("RUSTARRR_CONFIG")
                .ok()
                .map(|raw| raw.trim().to_owned())
                .filter(|raw| !raw.is_empty())
                .map(PathBuf::from),
        };

        let mut loader = ConfigLoader::<Self>::new();
        if let Some(path) = resolved_path {
            loader
                .file(path)
                .map_err(|err| AppConfigError::Load(err.to_full_string()))?;
        }

        loader
            .load()
            .map(|result| result.config)
            .map_err(|err| AppConfigError::Load(err.to_full_string()))
    }

    pub fn load_from_str(content: &str, filename: &str) -> Result<Self, AppConfigError> {
        check_known_env_utf8()?;
        let mut loader = ConfigLoader::<Self>::new();
        loader
            .code(content, filename)
            .map_err(|err| AppConfigError::Load(err.to_full_string()))?;
        loader
            .load()
            .map(|result| result.config)
            .map_err(|err| AppConfigError::Load(err.to_full_string()))
    }
}

fn canonicalize_json(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<String, Value> = map
                .into_iter()
                .map(|(k, v)| (k, canonicalize_json(v)))
                .collect();
            let mut out = Map::with_capacity(sorted.len());
            for (k, v) in sorted {
                out.insert(k, v);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canonicalize_json).collect()),
        other => other,
    }
}

pub fn render_config_schema() -> Result<String, AppConfigError> {
    let mut generator = SchemaGenerator::default();
    generator.add::<RustarrrConfig>();
    let raw = generator
        .render(JsonSchemaRenderer::new(JsonSchemaOptions::default()))
        .map_err(|err| AppConfigError::Schema(err.to_string()))?;
    let parsed: Value =
        serde_json::from_str(&raw).map_err(|err| AppConfigError::Schema(err.to_string()))?;
    let canonical = canonicalize_json(parsed);
    let mut formatted = serde_json::to_string_pretty(&canonical)
        .map_err(|err| AppConfigError::Schema(err.to_string()))?;
    formatted.push('\n');
    Ok(formatted)
}
