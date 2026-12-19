use std::sync::Arc;

use acid_cat_core::cli::cli_main;
use rustarrr_app::surfaces::cli_options;
use rustarrr_app::{AppContext, build_app};

#[tokio::main]
async fn main() {
    let app = build_app().unwrap_or_else(|problems| {
        eprintln!("rustarrr catalog failed validation: {problems:?}");
        std::process::exit(5);
    });
    let context = Arc::new(AppContext::new());
    cli_main(app, context, cli_options()).await;
}
