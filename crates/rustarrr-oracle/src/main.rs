use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use rustarrr_oracle::collector::{CollectorConfig, collect_all};
use rustarrr_oracle::diff::format_human_summary;
use rustarrr_oracle::{default_fixtures_dir, privacy, run_offline_diff};

#[derive(Debug, Parser)]
#[command(
    name = "rustarrr-oracle",
    about = "Live oracle collector and offline differential parity harness"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    Collect {
        #[arg(long)]
        out: Option<PathBuf>,
    },
    Diff {
        #[arg(long)]
        fixtures: Option<PathBuf>,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value_t = 15)]
        max_buckets: usize,
        #[arg(long, default_value_t = 3)]
        samples_per_bucket: usize,
    },
    CheckPrivacy {
        #[arg(long)]
        fixtures: Option<PathBuf>,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();

    let result = match cli.command {
        Command::Collect { out } => run_collect(out).await,
        Command::Diff {
            fixtures,
            json,
            max_buckets,
            samples_per_bucket,
        } => run_diff(fixtures, json, max_buckets, samples_per_bucket),
        Command::CheckPrivacy { fixtures } => run_check_privacy(fixtures),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn run_collect(out: Option<PathBuf>) -> Result<(), Box<dyn std::error::Error>> {
    let config = CollectorConfig::from_env()?;
    let out_dir = out.unwrap_or_else(default_fixtures_dir);
    let summary = collect_all(&config, &out_dir).await?;

    println!(
        "Collected oracle fixtures into {}:\n  Radarr {}: {} cases ({} live feed, {} synthetic)\n  Sonarr {}: {} cases ({} live feed, {} synthetic)\n  Prowlarr {}: feed source\n  Policy fixtures: {} custom formats, {} quality profiles, {} scoring cases",
        out_dir.display(),
        summary.radarr_version,
        summary.radarr_cases,
        summary.radarr_live,
        summary.radarr_synthetic,
        summary.sonarr_version,
        summary.sonarr_cases,
        summary.sonarr_live,
        summary.sonarr_synthetic,
        summary.prowlarr_version,
        summary.custom_formats,
        summary.quality_profiles,
        summary.policy_scoring_cases,
    );
    Ok(())
}

fn run_diff(
    fixtures: Option<PathBuf>,
    json: bool,
    max_buckets: usize,
    samples_per_bucket: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    let fixtures_dir = fixtures.unwrap_or_else(default_fixtures_dir);
    let report = run_offline_diff(&fixtures_dir, max_buckets, samples_per_bucket)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", format_human_summary(&report));
    }
    Ok(())
}

fn run_check_privacy(fixtures: Option<PathBuf>) -> Result<(), Box<dyn std::error::Error>> {
    let fixtures_dir = fixtures.unwrap_or_else(default_fixtures_dir);
    let mut total_files = 0usize;
    let mut total_violations = 0usize;

    for name in [
        "radarr_parse_corpus.json",
        "sonarr_parse_corpus.json",
        "policy_scoring_fixtures.json",
    ] {
        let path = fixtures_dir.join(name);
        let text = std::fs::read_to_string(&path)?;
        let violations = privacy::scan_text(&text, &[]);
        total_files += 1;
        for v in &violations {
            eprintln!("{name}: {v}");
        }
        total_violations += violations.len();
    }

    if total_violations > 0 {
        return Err(format!("found {total_violations} privacy violation(s)").into());
    }

    println!("Privacy check passed: {total_files} fixture file(s), 0 violations");
    Ok(())
}
