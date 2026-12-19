use std::collections::HashSet;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use indexmap::IndexMap;
use reqwest::Method;
use reqwest::header::{COOKIE, HeaderMap, HeaderName, HeaderValue};
use rustarrr_domain::{ExtensionError, Indexer, IndexerQuery, IndexerRelease};
use tokio::sync::Mutex;
use url::Url;

use crate::cardigann::categories::map_torznab_categories_to_site;
use crate::cardigann::extract::{
    ResponseKind, check_html_errors, extract_html_single, extract_releases,
};
use crate::cardigann::filters::apply_filters;
use crate::cardigann::schema::{CardigannDefinition, LoginDef, SearchPath};
use crate::cardigann::template::{TemplateContext, render_template};
use crate::http::{
    HttpClient, HttpResponse, check_http_status, is_magnet_uri, redact_url, resolve_relative_url,
};
use crate::solver::{FlareSolverrClient, is_cloudflare_challenge};

#[derive(Debug, Clone)]
pub struct CardigannOptions {
    pub site_link_override: Option<String>,
    pub settings: IndexMap<String, String>,
    pub solver_url: Option<String>,
    pub timeout: Duration,
}

impl Default for CardigannOptions {
    fn default() -> Self {
        Self {
            site_link_override: None,
            settings: IndexMap::new(),
            solver_url: None,
            timeout: Duration::from_secs(15),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LoginState {
    NotRequired,
    LoggedOut,
    Authenticated { cookie_header: Option<String> },
}

pub struct CardigannIndexer {
    definition: CardigannDefinition,
    sitelink: String,
    config: IndexMap<String, String>,
    http: HttpClient,
    solver: Option<FlareSolverrClient>,
    login_state: Mutex<LoginState>,
}

impl CardigannIndexer {
    pub fn new(
        definition: CardigannDefinition,
        options: CardigannOptions,
    ) -> Result<Self, ExtensionError> {
        let sitelink = options
            .site_link_override
            .or_else(|| definition.links.first().cloned())
            .ok_or_else(|| ExtensionError::InvalidInput {
                message: format!("cardigann definition '{}' has no links", definition.id),
            })?;
        let sitelink = if sitelink.ends_with('/') {
            sitelink
        } else {
            format!("{sitelink}/")
        };

        let mut config = definition.default_config();
        for (k, v) in options.settings {
            config.insert(k, v);
        }
        config.insert("sitelink".to_owned(), sitelink.clone());

        let http = HttpClient::new(options.timeout)?;
        let solver = options
            .solver_url
            .map(|url| FlareSolverrClient::new(url, http.clone()));

        let initial_login = if definition.login.is_some() {
            LoginState::LoggedOut
        } else {
            LoginState::NotRequired
        };

        Ok(Self {
            definition,
            sitelink,
            config,
            http,
            solver,
            login_state: Mutex::new(initial_login),
        })
    }

    pub fn definition(&self) -> &CardigannDefinition {
        &self.definition
    }

    pub async fn resolve_download_page(
        &self,
        details_url: &str,
    ) -> Result<Option<String>, ExtensionError> {
        let Some(download) = &self.definition.download else {
            return Ok(None);
        };
        if download.selectors.is_empty() {
            return Ok(None);
        }
        let ctx = self.base_context(None);
        let headers = self.render_headers(&download.headers, &ctx, None)?;
        let resp = self
            .send_request(Method::GET, details_url, headers.as_ref(), None, true)
            .await?;
        check_http_status(&resp, &self.definition.id)?;
        let now = Utc::now();

        for block in &download.selectors {
            if let Some(val) = extract_html_single(&resp.body, block, &ctx, now)
                && !val.trim().is_empty()
            {
                if is_magnet_uri(&val) {
                    return Ok(Some(val));
                }
                if let Ok(resolved) = resolve_relative_url(&self.sitelink, &val) {
                    return Ok(Some(resolved));
                }
            }
        }
        Ok(None)
    }

    async fn ensure_logged_in(&self) -> Result<Option<String>, ExtensionError> {
        let mut guard = self.login_state.lock().await;
        match &*guard {
            LoginState::NotRequired => return Ok(None),
            LoginState::Authenticated { cookie_header } => return Ok(cookie_header.clone()),
            LoginState::LoggedOut => {}
        }

        let Some(login) = &self.definition.login else {
            *guard = LoginState::NotRequired;
            return Ok(None);
        };

        let cookie_header = self.perform_login(login).await?;
        *guard = LoginState::Authenticated {
            cookie_header: cookie_header.clone(),
        };
        Ok(cookie_header)
    }

    async fn invalidate_login(&self) {
        let mut guard = self.login_state.lock().await;
        if matches!(*guard, LoginState::Authenticated { .. }) {
            *guard = LoginState::LoggedOut;
        }
    }

    async fn perform_login(&self, login: &LoginDef) -> Result<Option<String>, ExtensionError> {
        let ctx = self.base_context(None);
        let method = login
            .method
            .as_deref()
            .unwrap_or("post")
            .to_ascii_lowercase();

        let mut cookie_header = None;

        match method.as_str() {
            "cookie" => {
                if let Some(cookie) = self.config.get("cookie").filter(|c| !c.trim().is_empty()) {
                    cookie_header = Some(cookie.trim().to_owned());
                } else {
                    return Err(ExtensionError::Unauthorized {
                        message: format!(
                            "indexer '{}' requires cookie setting",
                            self.definition.id
                        ),
                    });
                }
            }
            "post" | "form" => {
                let mut form_fields: Vec<(String, String)> = Vec::new();
                if method == "form" {
                    let form_path = login.path.as_deref().unwrap_or("login");
                    let form_url = resolve_relative_url(&self.sitelink, form_path)?;
                    let page = self
                        .send_request(Method::GET, &form_url, None, None, true)
                        .await?;
                    check_http_status(&page, &self.definition.id)?;
                    let now = Utc::now();
                    for (name, sel_block) in &login.selectorinputs {
                        if let Some(val) = extract_html_single(&page.body, sel_block, &ctx, now) {
                            form_fields.push((name.clone(), val));
                        }
                    }
                }

                for (name, val) in &login.inputs {
                    form_fields.push((name.clone(), render_template(&val.as_string(), &ctx)));
                }

                let submit_path = login
                    .submitpath
                    .as_deref()
                    .or(login.path.as_deref())
                    .unwrap_or("login");
                let submit_url = resolve_relative_url(&self.sitelink, submit_path)?;
                let headers = self.render_headers(&login.headers, &ctx, None)?;
                let resp = self
                    .send_form_request(&submit_url, headers.as_ref(), &form_fields)
                    .await?;
                check_http_status(&resp, &self.definition.id)?;
                check_login_errors(&self.definition.id, login, &resp.body, &ctx)?;
            }
            "get" | "oneurl" => {
                let path = login.path.as_deref().unwrap_or("");
                let rendered_path = render_template(path, &ctx);
                let mut url = Url::parse(&resolve_relative_url(&self.sitelink, &rendered_path)?)
                    .map_err(|e| ExtensionError::InvalidInput {
                        message: format!("invalid login url: {e}"),
                    })?;
                if !login.inputs.is_empty() {
                    let mut pairs = url.query_pairs_mut();
                    for (k, v) in &login.inputs {
                        pairs.append_pair(k, &render_template(&v.as_string(), &ctx));
                    }
                }
                let headers = self.render_headers(&login.headers, &ctx, None)?;
                let resp = self
                    .send_request(Method::GET, url.as_str(), headers.as_ref(), None, true)
                    .await?;
                check_http_status(&resp, &self.definition.id)?;
                check_login_errors(&self.definition.id, login, &resp.body, &ctx)?;
            }
            _ => {}
        }

        if let Some(test) = &login.test {
            let test_url = resolve_relative_url(&self.sitelink, &test.path)?;
            let headers = self.render_headers(&login.headers, &ctx, cookie_header.as_deref())?;
            let resp = self
                .send_request(Method::GET, &test_url, headers.as_ref(), None, true)
                .await?;
            check_http_status(&resp, &self.definition.id)?;
            if let Some(sel) = &test.selector {
                let block = crate::cardigann::schema::SelectorBlock {
                    selector: Some(sel.clone()),
                    ..Default::default()
                };
                if extract_html_single(&resp.body, &block, &ctx, Utc::now()).is_none() {
                    return Err(ExtensionError::Unauthorized {
                        message: format!(
                            "login verification failed for '{}' (selector '{sel}' missing)",
                            self.definition.id
                        ),
                    });
                }
            }
        }

        Ok(cookie_header)
    }

    async fn execute_search(
        &self,
        query: Option<&IndexerQuery>,
    ) -> Result<Vec<IndexerRelease>, ExtensionError> {
        let cookie_header = self.ensure_logged_in().await?;
        let now = Utc::now();
        let ctx = self.base_context(query);
        let paths = self.definition.search.effective_paths();
        if paths.is_empty() {
            return Err(ExtensionError::InvalidInput {
                message: format!(
                    "cardigann definition '{}' has no search paths",
                    self.definition.id
                ),
            });
        }

        let mut all_releases = Vec::new();
        let mut seen_keys = HashSet::new();

        for search_path in &paths {
            if !path_matches_categories(search_path, &ctx.categories) {
                continue;
            }

            let resp = self
                .fetch_search_path_with_reauth(search_path, &ctx, cookie_header.as_deref())
                .await?;

            if let Some(no_res) = search_path
                .response
                .as_ref()
                .and_then(|r| r.no_results_message.as_deref())
                && resp.body.contains(no_res)
            {
                continue;
            }

            let body = if self.definition.search.preprocessingfilters.is_empty() {
                resp.body
            } else {
                apply_filters(
                    resp.body,
                    &self.definition.search.preprocessingfilters,
                    &ctx,
                    now,
                )
            };

            let response_kind = ResponseKind::from_option(
                search_path
                    .response
                    .as_ref()
                    .map(|r| r.response_type.as_str()),
            );

            if response_kind == ResponseKind::Html {
                check_html_errors(&self.definition, &body, &ctx, now)?;
            }

            let releases = extract_releases(
                &self.definition,
                &body,
                response_kind,
                &ctx,
                &self.sitelink,
                now,
            )?;

            for release in releases {
                let dedup_key = release
                    .info_hash
                    .clone()
                    .unwrap_or_else(|| release.guid.clone());
                if seen_keys.insert(dedup_key) {
                    all_releases.push(release);
                }
            }
        }

        if let Some(limit) = query.and_then(|q| q.limit) {
            all_releases.truncate(limit as usize);
        }

        Ok(all_releases)
    }

    async fn fetch_search_path_with_reauth(
        &self,
        search_path: &SearchPath,
        ctx: &TemplateContext,
        cookie_header: Option<&str>,
    ) -> Result<HttpResponse, ExtensionError> {
        match self
            .fetch_search_path(search_path, ctx, cookie_header)
            .await
        {
            Ok(resp) if self.looks_like_login_redirect(&resp) => {
                self.invalidate_login().await;
                let fresh_cookie = self.ensure_logged_in().await?;
                let retry_resp = self
                    .fetch_search_path(search_path, ctx, fresh_cookie.as_deref())
                    .await?;
                if self.looks_like_login_redirect(&retry_resp) {
                    return Err(ExtensionError::Unauthorized {
                        message: format!(
                            "session expired and re-authentication redirected to login for '{}'",
                            self.definition.id
                        ),
                    });
                }
                Ok(retry_resp)
            }
            Ok(resp) => Ok(resp),
            Err(ExtensionError::Unauthorized { .. }) if self.definition.login.is_some() => {
                self.invalidate_login().await;
                let fresh_cookie = self.ensure_logged_in().await?;
                self.fetch_search_path(search_path, ctx, fresh_cookie.as_deref())
                    .await
            }
            Err(e) => Err(e),
        }
    }

    fn looks_like_login_redirect(&self, resp: &HttpResponse) -> bool {
        let Some(login_path) = self
            .definition
            .login
            .as_ref()
            .and_then(|l| l.path.as_deref())
            .map(|p| p.trim_start_matches('/'))
            .filter(|p| !p.is_empty())
        else {
            return false;
        };
        Url::parse(&resp.url).ok().is_some_and(|u| {
            u.path()
                .trim_start_matches('/')
                .eq_ignore_ascii_case(login_path)
        })
    }

    async fn fetch_search_path(
        &self,
        search_path: &SearchPath,
        ctx: &TemplateContext,
        cookie_header: Option<&str>,
    ) -> Result<HttpResponse, ExtensionError> {
        let rendered_path = render_template(&search_path.path, ctx);
        let full_url = resolve_relative_url(&self.sitelink, &rendered_path)?;
        let method_str = search_path
            .method
            .as_deref()
            .unwrap_or("get")
            .to_ascii_uppercase();
        let method = Method::from_bytes(method_str.as_bytes()).unwrap_or(Method::GET);
        let follow_redirects = search_path
            .followredirect
            .or(self.definition.followredirect)
            .unwrap_or(true);

        let mut merged_inputs: IndexMap<String, String> = IndexMap::new();
        if search_path.inheritinputs.unwrap_or(true) {
            for (k, v) in &self.definition.search.inputs {
                merged_inputs.insert(k.clone(), render_template(&v.as_string(), ctx));
            }
        }
        for (k, v) in &search_path.inputs {
            merged_inputs.insert(k.clone(), render_template(&v.as_string(), ctx));
        }

        let headers = self.render_headers(&self.definition.search.headers, ctx, cookie_header)?;

        let resp = if method == Method::POST {
            if let Some(raw_body) = merged_inputs.get("$raw").cloned() {
                self.send_request(
                    Method::POST,
                    &full_url,
                    headers.as_ref(),
                    Some(raw_body),
                    follow_redirects,
                )
                .await?
            } else {
                let form_pairs: Vec<(String, String)> = merged_inputs
                    .into_iter()
                    .filter(|(_, v)| self.definition.search.allow_empty_inputs || !v.is_empty())
                    .collect();
                self.send_form_request(&full_url, headers.as_ref(), &form_pairs)
                    .await?
            }
        } else {
            let mut url = Url::parse(&full_url).map_err(|e| ExtensionError::InvalidInput {
                message: format!("invalid search url '{}': {e}", redact_url(&full_url)),
            })?;
            let raw_query = merged_inputs.shift_remove("$raw");
            let query_items: Vec<(String, String)> = merged_inputs
                .into_iter()
                .filter(|(_, v)| self.definition.search.allow_empty_inputs || !v.is_empty())
                .collect();
            if !query_items.is_empty() {
                let mut pairs = url.query_pairs_mut();
                for (k, v) in query_items {
                    pairs.append_pair(&k, &v);
                }
            }
            let mut target_url = url.to_string();
            if let Some(raw) = raw_query.filter(|s| !s.is_empty()) {
                let sep = if target_url.contains('?') { "&" } else { "?" };
                target_url.push_str(sep);
                target_url.push_str(raw.trim_start_matches(['?', '&']));
            }

            self.send_request(
                method,
                &target_url,
                headers.as_ref(),
                None,
                follow_redirects,
            )
            .await?
        };

        check_http_status(&resp, &self.definition.id)?;
        Ok(resp)
    }

    async fn send_form_request(
        &self,
        url: &str,
        headers: Option<&HeaderMap>,
        form: &[(String, String)],
    ) -> Result<HttpResponse, ExtensionError> {
        match &self.solver {
            Some(solver) => solver.post_form(url, headers, form).await,
            None => {
                let resp = self.http.post_form(url, headers, form).await?;
                if is_cloudflare_challenge(resp.status, &resp.headers, &resp.body) {
                    return Err(ExtensionError::Unavailable {
                        message: "cloudflare challenge (no solver configured)".to_owned(),
                    });
                }
                Ok(resp)
            }
        }
    }

    async fn send_request(
        &self,
        method: Method,
        url: &str,
        headers: Option<&HeaderMap>,
        body: Option<String>,
        follow_redirects: bool,
    ) -> Result<HttpResponse, ExtensionError> {
        match &self.solver {
            Some(solver) => {
                solver
                    .fetch(method, url, headers, body, follow_redirects)
                    .await
            }
            None => {
                let resp = self
                    .http
                    .request(method, url, headers, body, follow_redirects)
                    .await?;
                if is_cloudflare_challenge(resp.status, &resp.headers, &resp.body) {
                    return Err(ExtensionError::Unavailable {
                        message: "cloudflare challenge (no solver configured)".to_owned(),
                    });
                }
                Ok(resp)
            }
        }
    }

    fn render_headers(
        &self,
        raw_headers: &IndexMap<String, Vec<String>>,
        ctx: &TemplateContext,
        cookie_header: Option<&str>,
    ) -> Result<Option<HeaderMap>, ExtensionError> {
        if raw_headers.is_empty() && cookie_header.is_none() {
            return Ok(None);
        }
        let mut map = HeaderMap::new();
        for (name, values) in raw_headers {
            let hdr_name = HeaderName::from_bytes(name.as_bytes()).map_err(|e| {
                ExtensionError::InvalidInput {
                    message: format!("invalid header name '{name}': {e}"),
                }
            })?;
            for value in values {
                let rendered = render_template(value, ctx);
                let hdr_val =
                    HeaderValue::from_str(&rendered).map_err(|e| ExtensionError::InvalidInput {
                        message: format!("invalid header value for '{name}': {e}"),
                    })?;
                map.append(hdr_name.clone(), hdr_val);
            }
        }
        if let Some(cookie) = cookie_header
            && !cookie.is_empty()
        {
            let hdr_val =
                HeaderValue::from_str(cookie).map_err(|e| ExtensionError::InvalidInput {
                    message: format!("invalid cookie header: {e}"),
                })?;
            map.insert(COOKIE, hdr_val);
        }
        Ok(Some(map))
    }

    fn base_context(&self, query: Option<&IndexerQuery>) -> TemplateContext {
        let now = Utc::now();
        let raw_keywords = query
            .and_then(|q| q.text.as_deref())
            .map(str::trim)
            .unwrap_or("")
            .to_owned();

        let imdb_id = query
            .and_then(|q| q.imdb_id.as_deref())
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let imdb_id_short = imdb_id.strip_prefix("tt").unwrap_or(&imdb_id).to_owned();

        let categories = query
            .map(|q| map_torznab_categories_to_site(&self.definition.caps, &q.categories))
            .unwrap_or_default();

        let mut ctx = TemplateContext {
            keywords: raw_keywords.clone(),
            raw_keywords,
            imdb_id,
            imdb_id_short,
            tmdb_id: query
                .and_then(|q| q.tmdb_id)
                .map(|v| v.to_string())
                .unwrap_or_default(),
            tvdb_id: query
                .and_then(|q| q.tvdb_id)
                .map(|v| v.to_string())
                .unwrap_or_default(),
            season: query
                .and_then(|q| q.season)
                .map(|v| v.to_string())
                .unwrap_or_default(),
            ep: query
                .and_then(|q| q.episode)
                .map(|v| v.to_string())
                .unwrap_or_default(),
            year: String::new(),
            categories,
            config: self.config.clone(),
            result: IndexMap::new(),
            dot: None,
        };

        if !ctx.keywords.is_empty() && !self.definition.search.keywordsfilters.is_empty() {
            ctx.keywords = apply_filters(
                ctx.keywords.clone(),
                &self.definition.search.keywordsfilters,
                &ctx,
                now,
            )
            .trim()
            .to_owned();
        }

        ctx
    }
}

#[async_trait]
impl Indexer for CardigannIndexer {
    fn id(&self) -> &str {
        &self.definition.id
    }

    async fn search(&self, query: &IndexerQuery) -> Result<Vec<IndexerRelease>, ExtensionError> {
        self.execute_search(Some(query)).await
    }

    async fn feed(&self) -> Result<Vec<IndexerRelease>, ExtensionError> {
        self.execute_search(None).await
    }

    async fn test(&self) -> Result<(), ExtensionError> {
        let _ = self.execute_search(None).await?;
        Ok(())
    }
}

fn path_matches_categories(path: &SearchPath, query_site_cats: &[String]) -> bool {
    if path.categories.is_empty() || query_site_cats.is_empty() {
        return true;
    }
    let path_cats: Vec<String> = path
        .categories
        .iter()
        .map(crate::cardigann::schema::Scalar::as_string)
        .collect();
    query_site_cats.iter().any(|qc| {
        path_cats
            .iter()
            .any(|pc| pc.eq_ignore_ascii_case(qc) || pc.trim_start_matches('!') == qc)
    })
}

fn check_login_errors(
    indexer_id: &str,
    login: &LoginDef,
    body: &str,
    ctx: &TemplateContext,
) -> Result<(), ExtensionError> {
    let now = Utc::now();
    for err in &login.error {
        let block = crate::cardigann::schema::SelectorBlock {
            selector: Some(err.selector.clone()),
            ..Default::default()
        };
        if extract_html_single(body, &block, ctx, now).is_some() {
            let msg = err
                .message
                .as_ref()
                .and_then(|m| extract_html_single(body, m, ctx, now))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("login failed for '{indexer_id}'"));
            return Err(ExtensionError::Unauthorized { message: msg });
        }
    }
    Ok(())
}
