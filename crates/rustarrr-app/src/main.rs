use std::sync::Arc;
use std::time::Duration;

use acid_cat_core::cli::cli_main;
use acid_cat_core::http::HttpClient;
use acid_cat_core::{Outcome, Provider};
use rustarrr_app::state::shadow_mode_from_env;
use rustarrr_app::surfaces::cli_options;
use rustarrr_app::{AppContext, build_app, build_forwarded_app};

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
        Ok(Outcome::Value(value)) if value.get("healthy") == Some(&serde_json::json!(true)) => 0,
        Ok(Outcome::Value(value)) => {
            eprintln!("healthcheck unhealthy: {value}");
            1
        }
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

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--healthcheck") {
        let url = args
            .get(2)
            .map(String::as_str)
            .unwrap_or("http://127.0.0.1:8080/api");
        std::process::exit(run_healthcheck(url).await);
    }

    let shadow_mode = shadow_mode_from_env().unwrap_or_else(|err| {
        eprintln!("failed to initialize rustarrr context: {err}");
        std::process::exit(3);
    });

    let app = match std::env::var("RUSTARRR_URL") {
        Ok(url) if !url.trim().is_empty() => {
            if shadow_mode {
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
    let context = Arc::new(AppContext::from_env_async().await.unwrap_or_else(|err| {
        eprintln!("failed to initialize rustarrr context: {err}");
        std::process::exit(3);
    }));
    cli_main(app, context, cli_options()).await;
}
