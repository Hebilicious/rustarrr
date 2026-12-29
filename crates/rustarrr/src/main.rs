use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use acid_cat_core::cli::run_cli_process;
use acid_cat_core::http::HttpClient;
use acid_cat_core::{Outcome, Provider};
use rustarrr::surfaces::cli_options;
use rustarrr::{AppContext, RustarrrConfig, build_app, build_forwarded_app, render_config_schema};

fn liveness_error(value: &serde_json::Value) -> Option<String> {
    if value
        .get("healthy")
        .and_then(serde_json::Value::as_bool)
        .is_none()
    {
        return Some("malformed health response".to_owned());
    }
    let issues = value
        .get("issues")
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    for issue in issues {
        let component = issue
            .get("component")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let severity = issue
            .get("severity")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if component == "event_bus" && severity == "error" {
            let cause = issue
                .get("cause")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("event_bus error");
            return Some(cause.to_owned());
        }
    }
    None
}

async fn run_healthcheck(api_url: &str) -> i32 {
    let client = match HttpClient::new(api_url.trim()) {
        Ok(client) => client,
        Err(problem) => {
            eprintln!("healthcheck invalid URL '{api_url}': {problem}");
            return 2;
        }
    };
    let result = tokio::time::timeout(
        Duration::from_secs(4),
        client.invoke("health.get", &serde_json::json!({})),
    )
    .await;
    match result {
        Ok(Outcome::Value(value)) => match liveness_error(&value) {
            None => 0,
            Some(reason) => {
                eprintln!("healthcheck unhealthy ({reason}): {value}");
                1
            }
        },
        Ok(other) => {
            eprintln!("healthcheck failed: {other:?}");
            1
        }
        Err(_) => {
            eprintln!("healthcheck timed out calling {api_url}");
            1
        }
    }
}

fn extract_config_flag(args: Vec<String>) -> Result<(Option<PathBuf>, Vec<String>), String> {
    let mut config_path = None;
    let mut remaining = Vec::with_capacity(args.len());
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--" {
            remaining.push(arg);
            remaining.extend(iter);
            break;
        }
        if arg == "--config" {
            let Some(path) = iter.next() else {
                return Err("--config requires a file path".to_owned());
            };
            if path.trim().is_empty() {
                return Err("--config path cannot be empty".to_owned());
            }
            config_path = Some(PathBuf::from(path));
            continue;
        }
        if let Some(path) = arg.strip_prefix("--config=") {
            if path.trim().is_empty() {
                return Err("--config path cannot be empty".to_owned());
            }
            config_path = Some(PathBuf::from(path));
            continue;
        }
        remaining.push(arg);
    }
    Ok((config_path, remaining))
}

#[tokio::main]
async fn main() {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if raw_args.first().map(String::as_str) == Some("--healthcheck") {
        let url = raw_args
            .get(1)
            .map(String::as_str)
            .unwrap_or("http://127.0.0.1:8080/api");
        std::process::exit(run_healthcheck(url).await);
    }
    if raw_args.first().map(String::as_str) == Some("--print-config-schema") {
        match render_config_schema() {
            Ok(schema) => {
                print!("{schema}");
                std::process::exit(0);
            }
            Err(err) => {
                eprintln!("failed to render config schema: {err}");
                std::process::exit(3);
            }
        }
    }

    let (config_path, cli_args) = extract_config_flag(raw_args).unwrap_or_else(|err| {
        eprintln!("{err}");
        std::process::exit(2);
    });

    let config = RustarrrConfig::load(config_path.as_deref()).unwrap_or_else(|err| {
        eprintln!("failed to initialize rustarrr context: {err}");
        std::process::exit(3);
    });

    let app = match std::env::var("RUSTARRR_URL") {
        Ok(url) if !url.trim().is_empty() => {
            if config.shadow_mode {
                eprintln!(
                    "RUSTARRR_URL cannot be combined with RUSTARRR_SHADOW_MODE=true (forwarded calls bypass local shadow guards)"
                );
                std::process::exit(2);
            }
            let mut client = HttpClient::new(url.trim()).unwrap_or_else(|problem| {
                eprintln!("RUSTARRR_URL: {problem}");
                std::process::exit(2);
            });
            if let Ok(token) = std::env::var("RUSTARRR_TOKEN")
                && !token.trim().is_empty()
            {
                client = client
                    .header("Authorization", &format!("Bearer {}", token.trim()))
                    .unwrap_or_else(|problem| {
                        eprintln!("RUSTARRR_TOKEN: {problem}");
                        std::process::exit(2);
                    });
            }
            let provider: Arc<dyn Provider> = Arc::new(client);
            build_forwarded_app(provider)
        }
        _ => build_app(),
    }
    .unwrap_or_else(|problems| {
        eprintln!("rustarrr catalog failed validation: {problems:?}");
        std::process::exit(5);
    });

    let context = Arc::new(
        AppContext::from_config_async(&config)
            .await
            .unwrap_or_else(|err| {
                eprintln!("failed to initialize rustarrr context: {err}");
                std::process::exit(3);
            }),
    );
    let code = run_cli_process(app, context, cli_options(), cli_args).await;
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::liveness_error;

    #[test]
    fn liveness_allows_healthy_and_external_degradations_but_fails_fatal_daemon_errors() {
        assert_eq!(
            liveness_error(&json!({ "healthy": true, "issues": [] })),
            None
        );
        assert_eq!(
            liveness_error(&json!({
                "healthy": false,
                "issues": [{
                    "component": "indexer:prowlarr:indexer:3",
                    "severity": "warning",
                    "cause": "HTTP 405"
                }]
            })),
            None
        );
        assert_eq!(
            liveness_error(&json!({
                "healthy": false,
                "issues": [{
                    "component": "indexer:prowlarr:indexer:3",
                    "severity": "error",
                    "cause": "circuit tripped after repeated HTTP 405"
                }]
            })),
            None
        );
        assert!(
            liveness_error(&json!({
                "healthy": false,
                "issues": [{
                    "component": "event_bus",
                    "severity": "error",
                    "cause": "SurrealDB LIVE SELECT event pump stopped unexpectedly"
                }]
            }))
            .is_some()
        );
        assert!(liveness_error(&json!({ "issues": [] })).is_some());
    }
}
