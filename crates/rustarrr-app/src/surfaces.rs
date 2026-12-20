use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use acid_cat_core::capnp::{
    AuthRefusal, AuthRequest, CapnpMode, ServeOptions, Server, ServerOptions, serve as serve_capnp,
};
use acid_cat_core::cli::CliOptions;
use acid_cat_core::http::{HttpOptions, HttpSurface};
use acid_cat_core::mcp::{McpOptions, McpStdioOptions, McpSurface, serve_stdio};
use acid_cat_core::remote::{Handler, Listen, Refusal, serve_until_cancelled};
use acid_cat_core::{Application, RunResult, fail};
use http::{HeaderValue, StatusCode, header};
use tokio_util::sync::CancellationToken;

use crate::schema::{DaemonServeFailure, DaemonServeInput, DaemonServeOutput};
use crate::state::{AppContext, AuthContext};

pub const APP_NAME: &str = "rustarrr";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const TARGET_CLI: &str = "cli";
pub const TARGET_MCP: &str = "mcp";
pub const TARGET_API: &str = "api";

fn extract_bearer(parts: &http::request::Parts) -> Option<String> {
    let raw = parts.headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = raw.split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer") {
        let trimmed = token.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    None
}

fn stamp_www_authenticate(
    _parts: &http::request::Parts,
    status: StatusCode,
    _ctx: &AppContext,
    headers: &mut http::HeaderMap,
) {
    if status == StatusCode::UNAUTHORIZED {
        headers.insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
}

pub fn http_surface(
    app: Arc<Application<AppContext>>,
    context: Arc<AppContext>,
) -> HttpSurface<AppContext> {
    HttpSurface::with_request_context(
        app,
        move |parts: &http::request::Parts| {
            let token = extract_bearer(parts);
            let ctx = context.clone();
            async move {
                let auth = ctx.authenticate_bearer(token.as_deref());
                Ok::<AppContext, Refusal>(ctx.with_auth(auth))
            }
        },
        HttpOptions {
            target: TARGET_API.to_owned(),
            base: "/api".to_owned(),
            ..HttpOptions::default()
        },
    )
    .on_response(stamp_www_authenticate)
}

pub fn mcp_surface(
    app: Arc<Application<AppContext>>,
    context: Arc<AppContext>,
) -> McpSurface<AppContext> {
    McpSurface::with_request_context(
        app,
        move |parts: &http::request::Parts| {
            let token = extract_bearer(parts);
            let ctx = context.clone();
            async move {
                let auth = ctx.authenticate_bearer(token.as_deref());
                Ok::<AppContext, Refusal>(ctx.with_auth(auth))
            }
        },
        McpOptions {
            target: TARGET_MCP.to_owned(),
            ..McpOptions::new(APP_NAME, APP_VERSION)
        },
    )
    .principal_from_context(|ctx| ctx.auth().principal.clone())
    .on_response(stamp_www_authenticate)
}

pub fn capnp_server(
    app: Arc<Application<AppContext>>,
    context: Arc<AppContext>,
) -> Arc<Server<AppContext>> {
    let auth_ctx = context;
    Server::new(
        app,
        ServerOptions {
            target: TARGET_API.to_owned(),
            context: None,
            mode: CapnpMode::Gate,
            authenticate: Some(Arc::new(move |req: AuthRequest| {
                let ctx = auth_ctx.clone();
                Box::pin(async move {
                    if req.bearer_token.trim().is_empty() {
                        return Ok(Arc::new(ctx.with_auth(AuthContext::anonymous())));
                    }
                    let auth = ctx.authenticate_bearer(Some(&req.bearer_token));
                    if auth.principal.is_none() {
                        return Err(AuthRefusal {
                            status: 401,
                            message: "Invalid bearer token.".to_owned(),
                        });
                    }
                    Ok(Arc::new(ctx.with_auth(auth)))
                })
            })),
            ..Default::default()
        },
    )
}

pub fn cli_options() -> CliOptions {
    CliOptions::new(APP_NAME, APP_VERSION)
}

pub async fn run_mcp_stdio(app: Arc<Application<AppContext>>, context: Arc<AppContext>) {
    let options = McpStdioOptions {
        target: TARGET_MCP.to_owned(),
        ..McpStdioOptions::new(APP_NAME, APP_VERSION)
    };
    serve_stdio(app, context, options).await;
}

struct ServingGuard {
    context: Arc<AppContext>,
}

impl Drop for ServingGuard {
    fn drop(&mut self) {
        self.context.clear_serving();
    }
}

pub async fn run_daemon_serve(
    app: Arc<Application<AppContext>>,
    context: Arc<AppContext>,
    input: DaemonServeInput,
    cancel: CancellationToken,
) -> RunResult<DaemonServeOutput, DaemonServeFailure> {
    let _serving_guard = ServingGuard {
        context: context.clone(),
    };
    let host_str = input.host.as_deref().unwrap_or("127.0.0.1");
    let ip: IpAddr = match host_str.parse() {
        Ok(ip) => ip,
        Err(error) => {
            return fail(DaemonServeFailure::InvalidBindAddress {
                message: format!("Invalid bind host '{host_str}': {error}"),
            });
        }
    };
    let port = input.port.unwrap_or(8080);
    let bind_addr = SocketAddr::new(ip, port);

    let capnp_listener = match input.capnp_port {
        Some(capnp_port) => {
            let capnp_addr = SocketAddr::new(ip, capnp_port);
            let server = capnp_server(app.clone(), context.clone());
            let served = serve_capnp(
                server,
                ServeOptions {
                    address: capnp_addr.to_string(),
                    ..ServeOptions::default()
                },
            )
            .await
            .map_err(|error| {
                acid_cat_core::CallFailure::new(
                    acid_cat_core::Kind::Unavailable,
                    format!("Failed to bind Cap'n Proto listener on {capnp_addr}: {error}"),
                )
            })?;
            Some(served)
        }
        None => None,
    };

    let capnp_address = capnp_listener.as_ref().map(|served| served.address.clone());
    let api = Arc::new(http_surface(app.clone(), context.clone()));
    let mcp = Arc::new(mcp_surface(app, context.clone()));
    let mcp_for_close = mcp.clone();

    let routes: Vec<(String, Arc<dyn Handler>)> =
        vec![("/api".to_owned(), api), ("/mcp".to_owned(), mcp)];

    let bound_url = Arc::new(Mutex::new(String::new()));
    let bound_url_cb = bound_url.clone();
    let capnp_for_log = capnp_address.clone();
    let notify_ctx = context.clone();

    let poll_ctx = context.clone();
    let poll_cancel = cancel.child_token();
    let poll_cancel_task = poll_cancel.clone();
    let poll_interval = context.download_poll_interval();
    let poll_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(poll_interval);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        interval.tick().await;
        loop {
            tokio::select! {
                biased;
                _ = poll_cancel_task.cancelled() => break,
                _ = interval.tick() => {
                    poll_ctx.poll_downloads_once().await;
                }
            }
        }
    });

    let result = serve_until_cancelled(Listen::Address(bind_addr), routes, &cancel, move |url| {
        if let Ok(mut guard) = bound_url_cb.lock() {
            *guard = url.to_owned();
        }
        notify_ctx.notify_serving(url.to_owned());
        eprintln!("http={url}/api mcp={url}/mcp");
        if let Some(ref addr) = capnp_for_log {
            eprintln!("capnp={addr}");
        }
    })
    .await;

    poll_cancel.cancel();
    let _ = poll_task.await;
    mcp_for_close.close().await;
    if let Some(served) = capnp_listener {
        served.close().await;
    }

    result?;

    let base_url = bound_url
        .lock()
        .map(|guard| guard.clone())
        .unwrap_or_else(|_| format!("http://{bind_addr}"));
    Ok(DaemonServeOutput {
        http_url: format!("{base_url}/api"),
        mcp_url: format!("{base_url}/mcp"),
        capnp_address,
    })
}
