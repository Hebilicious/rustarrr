use std::sync::Arc;

use acid_cat_core::Provider;
use acid_cat_core::cli::cli_main;
use acid_cat_core::http::HttpClient;
use rustarrr_app::surfaces::cli_options;
use rustarrr_app::{AppContext, build_app, build_forwarded_app};

#[tokio::main]
async fn main() {
    let app = match std::env::var("RUSTARRR_URL") {
        Ok(url) if !url.trim().is_empty() => {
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
        eprintln!("failed to initialize rustarrr store: {err}");
        std::process::exit(3);
    }));
    cli_main(app, context, cli_options()).await;
}
