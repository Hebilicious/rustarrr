use std::collections::HashMap;
use std::sync::RwLock;

use chrono::{DateTime, Utc};
use reqwest::Method;
use reqwest::header::HeaderMap;
use rustarrr_domain::ExtensionError;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::http::{HttpClient, HttpResponse, check_http_status, with_clearance_headers};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClearanceSession {
    pub cookie_header: String,
    pub user_agent: String,
    pub obtained_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClearanceState {
    Uncached,
    Active(ClearanceSession),
    Invalidated,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClearanceEvent {
    Solved(ClearanceSession),
    Refused,
}

impl ClearanceState {
    pub fn apply(self, event: ClearanceEvent) -> Self {
        match event {
            ClearanceEvent::Solved(session) => Self::Active(session),
            ClearanceEvent::Refused => Self::Invalidated,
        }
    }

    pub fn active(&self) -> Option<&ClearanceSession> {
        match self {
            Self::Active(session) => Some(session),
            Self::Uncached | Self::Invalidated => None,
        }
    }
}

#[derive(Debug, Serialize)]
struct FlareSolverrRequest<'a> {
    cmd: &'a str,
    url: &'a str,
    #[serde(rename = "maxTimeout")]
    max_timeout: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "postData")]
    post_data: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cookies: Option<Vec<FlareSolverrCookie>>,
}

#[derive(Debug, Deserialize)]
struct FlareSolverrResponse {
    status: String,
    message: Option<String>,
    solution: Option<FlareSolverrSolution>,
}

#[derive(Debug, Deserialize)]
struct FlareSolverrSolution {
    url: Option<String>,
    status: Option<u16>,
    response: Option<String>,
    cookies: Option<Vec<FlareSolverrCookie>>,
    #[serde(rename = "userAgent")]
    user_agent: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct FlareSolverrCookie {
    name: String,
    value: String,
}

pub struct FlareSolverrClient {
    solver_url: String,
    max_timeout_ms: u64,
    http: HttpClient,
    clearances: RwLock<HashMap<String, ClearanceState>>,
}

impl FlareSolverrClient {
    pub fn new(solver_url: String, http: HttpClient) -> Self {
        Self {
            solver_url: solver_url.trim_end_matches('/').to_owned(),
            max_timeout_ms: 60_000,
            http,
            clearances: RwLock::new(HashMap::new()),
        }
    }

    pub fn solver_url(&self) -> &str {
        &self.solver_url
    }

    pub fn cached_session(&self, host: &str) -> Option<ClearanceSession> {
        self.clearances
            .read()
            .ok()?
            .get(host)
            .and_then(ClearanceState::active)
            .cloned()
    }

    pub async fn fetch(
        &self,
        method: Method,
        url: &str,
        extra_headers: Option<&HeaderMap>,
        body: Option<String>,
        follow_redirects: bool,
    ) -> Result<HttpResponse, ExtensionError> {
        let host = host_key(url);
        let cached = self.cached_session(&host);

        let direct_headers = match &cached {
            Some(session) => Some(with_clearance_headers(
                extra_headers,
                &session.cookie_header,
                &session.user_agent,
            )?),
            None => extra_headers.cloned(),
        };

        let resp = self
            .http
            .request(
                method.clone(),
                url,
                direct_headers.as_ref(),
                body.clone(),
                follow_redirects,
            )
            .await?;

        if !is_cloudflare_challenge(resp.status, &resp.headers, &resp.body) {
            return Ok(resp);
        }

        self.transition(&host, ClearanceEvent::Refused);
        let (solved, session) = self
            .solve(method, url, body.as_deref(), extra_headers)
            .await?;
        self.transition(&host, ClearanceEvent::Solved(session));
        Ok(solved)
    }

    pub async fn post_form(
        &self,
        url: &str,
        extra_headers: Option<&HeaderMap>,
        form: &[(String, String)],
    ) -> Result<HttpResponse, ExtensionError> {
        let host = host_key(url);
        let cached = self.cached_session(&host);

        let direct_headers = match &cached {
            Some(session) => Some(with_clearance_headers(
                extra_headers,
                &session.cookie_header,
                &session.user_agent,
            )?),
            None => extra_headers.cloned(),
        };

        let resp = self
            .http
            .post_form(url, direct_headers.as_ref(), form)
            .await?;

        if !is_cloudflare_challenge(resp.status, &resp.headers, &resp.body) {
            return Ok(resp);
        }

        self.transition(&host, ClearanceEvent::Refused);
        let encoded = crate::http::encode_form_pairs(form);
        let (solved, session) = self
            .solve(Method::POST, url, Some(&encoded), extra_headers)
            .await?;
        self.transition(&host, ClearanceEvent::Solved(session));
        Ok(solved)
    }

    async fn solve(
        &self,
        method: Method,
        url: &str,
        body: Option<&str>,
        extra_headers: Option<&HeaderMap>,
    ) -> Result<(HttpResponse, ClearanceSession), ExtensionError> {
        let endpoint = if self.solver_url.ends_with("/v1") {
            self.solver_url.clone()
        } else {
            format!("{}/v1", self.solver_url)
        };

        let (cmd, post_data) = if method == Method::POST {
            ("request.post", body)
        } else {
            ("request.get", None)
        };

        let cookies =
            collect_solver_cookies(self.http.cookies_for_url(url).as_deref(), extra_headers);
        let payload = FlareSolverrRequest {
            cmd,
            url,
            max_timeout: self.max_timeout_ms,
            post_data,
            cookies,
        };
        let encoded = serde_json::to_string(&payload).map_err(|e| ExtensionError::Internal {
            message: format!("solver request serialize failed: {e}"),
        })?;

        let mut hdrs = HeaderMap::new();
        hdrs.insert(
            reqwest::header::CONTENT_TYPE,
            reqwest::header::HeaderValue::from_static("application/json"),
        );

        let resp = self
            .http
            .request(Method::POST, &endpoint, Some(&hdrs), Some(encoded), true)
            .await
            .map_err(|e| ExtensionError::Unavailable {
                message: format!("solver unavailable: {e}"),
            })?;

        check_http_status(&resp, "solver").map_err(|e| ExtensionError::Unavailable {
            message: format!("solver unavailable: {e}"),
        })?;

        let parsed: FlareSolverrResponse =
            serde_json::from_str(&resp.body).map_err(|e| ExtensionError::Unavailable {
                message: format!("solver invalid json response: {e}"),
            })?;

        if parsed.status != "ok" {
            return Err(ExtensionError::Unavailable {
                message: format!(
                    "solver error: {}",
                    parsed.message.unwrap_or_else(|| parsed.status.clone())
                ),
            });
        }

        let solution = parsed.solution.ok_or_else(|| ExtensionError::Unavailable {
            message: "solver response missing solution".to_owned(),
        })?;

        let cookie_header = solution
            .cookies
            .unwrap_or_default()
            .into_iter()
            .map(|c| format!("{}={}", c.name, c.value))
            .collect::<Vec<_>>()
            .join("; ");

        let user_agent = solution.user_agent.unwrap_or_default();
        let session = ClearanceSession {
            cookie_header,
            user_agent,
            obtained_at: Utc::now(),
        };

        let solved_response = HttpResponse {
            status: solution.status.unwrap_or(200),
            headers: HeaderMap::new(),
            body: solution.response.unwrap_or_default(),
            url: solution.url.unwrap_or_else(|| url.to_owned()),
        };

        Ok((solved_response, session))
    }

    fn transition(&self, host: &str, event: ClearanceEvent) {
        if let Ok(mut map) = self.clearances.write() {
            let current = map.remove(host).unwrap_or(ClearanceState::Uncached);
            map.insert(host.to_owned(), current.apply(event));
        }
    }
}

pub fn is_cloudflare_challenge(status: u16, headers: &HeaderMap, body: &str) -> bool {
    if headers
        .get("cf-mitigated")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("challenge"))
    {
        return true;
    }

    if status != 403 && status != 503 {
        return false;
    }

    let lower = body.to_ascii_lowercase();
    lower.contains("just a moment...")
        || lower.contains("cf-browser-verification")
        || lower.contains("_cf_chl_opt")
        || lower.contains("challenges.cloudflare.com")
        || lower.contains("attention required! | cloudflare")
}

fn host_key(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_else(|| url.to_owned())
}

fn collect_solver_cookies(
    jar_cookie_header: Option<&str>,
    headers: Option<&HeaderMap>,
) -> Option<Vec<FlareSolverrCookie>> {
    let mut merged: indexmap::IndexMap<String, String> = indexmap::IndexMap::new();
    let mut insert_pairs = |raw: &str| {
        for pair in raw.split(';') {
            if let Some((name, value)) = pair.trim().split_once('=') {
                let name = name.trim();
                if !name.is_empty() {
                    merged.insert(name.to_owned(), value.trim().to_owned());
                }
            }
        }
    };
    if let Some(jar_raw) = jar_cookie_header {
        insert_pairs(jar_raw);
    }
    if let Some(header_raw) = headers
        .and_then(|h| h.get(reqwest::header::COOKIE))
        .and_then(|v| v.to_str().ok())
    {
        insert_pairs(header_raw);
    }
    if merged.is_empty() {
        None
    } else {
        Some(
            merged
                .into_iter()
                .map(|(name, value)| FlareSolverrCookie { name, value })
                .collect(),
        )
    }
}
