use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use reqwest::Client;
use rustarrr_domain::{MediaKind, Quality, QualitySource, ReleaseType, Resolution};
use serde::Deserialize;
use tokio::sync::Semaphore;

use crate::error::OracleError;
use crate::privacy;
use crate::schema::{
    CaseOrigin, ExpectationSource, OracleApp, OracleCustomFormat, OracleCustomFormatSpec,
    OracleFormatScore, OracleParseAnswer, OracleProvenance, OracleQualityItem,
    OracleQualityProfile, ParseCorpusCase, ParseCorpusFixture, PolicyFixtures,
    PolicyFixturesProvenance, PolicyScoringCase,
};
use crate::synthetic::{
    POLICY_RADARR_PROBES, POLICY_SONARR_PROBES, RADARR_SYNTHETIC_CASES, SONARR_SYNTHETIC_CASES,
    SyntheticCase,
};

#[derive(Debug, Clone)]
pub struct CollectorConfig {
    pub radarr_url: String,
    pub radarr_api_key: String,
    pub sonarr_url: String,
    pub sonarr_api_key: String,
    pub prowlarr_url: String,
    pub prowlarr_api_key: String,
    pub max_live_movies: usize,
    pub max_live_series: usize,
    pub max_live_anime: usize,
    pub concurrency: usize,
}

impl CollectorConfig {
    pub fn from_env() -> Result<Self, OracleError> {
        Ok(Self {
            radarr_url: required_env("RADARR_URL")?,
            radarr_api_key: required_env("RADARR_API_KEY")?,
            sonarr_url: required_env("SONARR_URL")?,
            sonarr_api_key: required_env("SONARR_API_KEY")?,
            prowlarr_url: required_env("PROWLARR_URL")?,
            prowlarr_api_key: required_env("PROWLARR_API_KEY")?,
            max_live_movies: 140,
            max_live_series: 100,
            max_live_anime: 80,
            concurrency: 8,
        })
    }

    fn forbidden_literals(&self) -> Vec<String> {
        let mut out = vec![
            self.radarr_api_key.clone(),
            self.sonarr_api_key.clone(),
            self.prowlarr_api_key.clone(),
            self.radarr_url.clone(),
            self.sonarr_url.clone(),
            self.prowlarr_url.clone(),
        ];
        for url in [&self.radarr_url, &self.sonarr_url, &self.prowlarr_url] {
            if let Some(host) = extract_host(url) {
                out.push(host);
            }
        }
        out
    }
}

#[derive(Debug, Clone)]
pub struct CollectionSummary {
    pub radarr_cases: usize,
    pub radarr_live: usize,
    pub radarr_synthetic: usize,
    pub sonarr_cases: usize,
    pub sonarr_live: usize,
    pub sonarr_synthetic: usize,
    pub custom_formats: usize,
    pub quality_profiles: usize,
    pub policy_scoring_cases: usize,
    pub radarr_version: String,
    pub sonarr_version: String,
    pub prowlarr_version: String,
}

pub async fn collect_all(
    config: &CollectorConfig,
    output_dir: &Path,
) -> Result<CollectionSummary, OracleError> {
    let client = Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|source| OracleError::Http {
            endpoint: "client:init".to_owned(),
            source,
        })?;

    let radarr_status: RawSystemStatus = get_json(
        &client,
        &config.radarr_url,
        "/api/v3/system/status",
        &config.radarr_api_key,
        &[],
        "radarr:/api/v3/system/status",
    )
    .await?;
    let sonarr_status: RawSystemStatus = get_json(
        &client,
        &config.sonarr_url,
        "/api/v3/system/status",
        &config.sonarr_api_key,
        &[],
        "sonarr:/api/v3/system/status",
    )
    .await?;
    let prowlarr_status: RawSystemStatus = get_json(
        &client,
        &config.prowlarr_url,
        "/api/v1/system/status",
        &config.prowlarr_api_key,
        &[],
        "prowlarr:/api/v1/system/status",
    )
    .await?;

    let forbidden_owned = config.forbidden_literals();
    let forbidden_refs: Vec<&str> = forbidden_owned.iter().map(String::as_str).collect();

    let (movie_feed, tv_feed, anime_feed) = tokio::try_join!(
        fetch_prowlarr_titles(
            &client,
            config,
            "2000",
            config.max_live_movies,
            &forbidden_refs
        ),
        fetch_prowlarr_titles(
            &client,
            config,
            "5000",
            config.max_live_series,
            &forbidden_refs
        ),
        fetch_prowlarr_titles(
            &client,
            config,
            "5070",
            config.max_live_anime,
            &forbidden_refs
        ),
    )?;

    let radarr_inputs = build_radarr_inputs(&movie_feed, RADARR_SYNTHETIC_CASES);
    let sonarr_inputs = build_sonarr_inputs(&tv_feed, &anime_feed, SONARR_SYNTHETIC_CASES);

    let today = Utc::now().format("%Y-%m-%d").to_string();

    let radarr_cases = collect_radarr_parse_cases(&client, config, radarr_inputs).await?;
    let sonarr_cases = collect_sonarr_parse_cases(&client, config, sonarr_inputs).await?;

    let radarr_live = radarr_cases
        .iter()
        .filter(|c| c.origin == CaseOrigin::LiveFeed)
        .count();
    let radarr_synthetic = radarr_cases.len() - radarr_live;
    let sonarr_live = sonarr_cases
        .iter()
        .filter(|c| c.origin == CaseOrigin::LiveFeed)
        .count();
    let sonarr_synthetic = sonarr_cases.len() - sonarr_live;

    let radarr_fixture = ParseCorpusFixture {
        provenance: OracleProvenance {
            oracle_app: OracleApp::Radarr,
            oracle_version: radarr_status.version.clone(),
            prowlarr_version: Some(prowlarr_status.version.clone()),
            collected_date: today.clone(),
            total_cases: radarr_cases.len(),
            live_feed_cases: radarr_live,
            synthetic_cases: radarr_synthetic,
        },
        cases: radarr_cases,
    };

    let sonarr_fixture = ParseCorpusFixture {
        provenance: OracleProvenance {
            oracle_app: OracleApp::Sonarr,
            oracle_version: sonarr_status.version.clone(),
            prowlarr_version: Some(prowlarr_status.version.clone()),
            collected_date: today.clone(),
            total_cases: sonarr_cases.len(),
            live_feed_cases: sonarr_live,
            synthetic_cases: sonarr_synthetic,
        },
        cases: sonarr_cases,
    };

    let policy_fixtures = collect_policy_fixtures(
        &client,
        config,
        &radarr_status.version,
        &sonarr_status.version,
        &today,
    )
    .await?;

    let staged = [
        (
            output_dir.join("radarr_parse_corpus.json"),
            serialize_and_verify_json(
                &output_dir.join("radarr_parse_corpus.json"),
                &radarr_fixture,
                &forbidden_refs,
            )?,
        ),
        (
            output_dir.join("sonarr_parse_corpus.json"),
            serialize_and_verify_json(
                &output_dir.join("sonarr_parse_corpus.json"),
                &sonarr_fixture,
                &forbidden_refs,
            )?,
        ),
        (
            output_dir.join("policy_scoring_fixtures.json"),
            serialize_and_verify_json(
                &output_dir.join("policy_scoring_fixtures.json"),
                &policy_fixtures,
                &forbidden_refs,
            )?,
        ),
    ];

    std::fs::create_dir_all(output_dir).map_err(|source| OracleError::IoWrite {
        path: output_dir.to_path_buf(),
        source,
    })?;

    publish_staged_files(&staged)?;

    Ok(CollectionSummary {
        radarr_cases: radarr_fixture.cases.len(),
        radarr_live,
        radarr_synthetic,
        sonarr_cases: sonarr_fixture.cases.len(),
        sonarr_live,
        sonarr_synthetic,
        custom_formats: policy_fixtures.custom_formats.len(),
        quality_profiles: policy_fixtures.quality_profiles.len(),
        policy_scoring_cases: policy_fixtures.scoring_cases.len(),
        radarr_version: radarr_status.version,
        sonarr_version: sonarr_status.version,
        prowlarr_version: prowlarr_status.version,
    })
}

struct CorpusInput {
    raw_title: String,
    media_kind: MediaKind,
    origin: CaseOrigin,
    tags: Vec<String>,
}

fn build_radarr_inputs(live_titles: &[String], synthetic: &[SyntheticCase]) -> Vec<CorpusInput> {
    let mut seen = BTreeSet::new();
    let mut inputs = Vec::new();

    for case in synthetic {
        if seen.insert(case.raw_title.to_owned()) {
            inputs.push(CorpusInput {
                raw_title: case.raw_title.to_owned(),
                media_kind: case.media_kind,
                origin: CaseOrigin::SyntheticEdgeCase,
                tags: case.tags.iter().map(|t| (*t).to_owned()).collect(),
            });
        }
    }

    for title in live_titles {
        if seen.insert(title.clone()) {
            inputs.push(CorpusInput {
                raw_title: title.clone(),
                media_kind: MediaKind::Movie,
                origin: CaseOrigin::LiveFeed,
                tags: vec!["live_feed".to_owned(), "movie".to_owned()],
            });
        }
    }

    inputs.sort_by(|a, b| {
        a.origin
            .cmp(&b.origin)
            .then_with(|| a.raw_title.cmp(&b.raw_title))
    });
    inputs
}

fn build_sonarr_inputs(
    live_tv: &[String],
    live_anime: &[String],
    synthetic: &[SyntheticCase],
) -> Vec<CorpusInput> {
    let mut seen = BTreeSet::new();
    let mut inputs = Vec::new();

    for case in synthetic {
        if seen.insert(case.raw_title.to_owned()) {
            inputs.push(CorpusInput {
                raw_title: case.raw_title.to_owned(),
                media_kind: case.media_kind,
                origin: CaseOrigin::SyntheticEdgeCase,
                tags: case.tags.iter().map(|t| (*t).to_owned()).collect(),
            });
        }
    }

    for title in live_tv {
        if seen.insert(title.clone()) {
            inputs.push(CorpusInput {
                raw_title: title.clone(),
                media_kind: MediaKind::Series,
                origin: CaseOrigin::LiveFeed,
                tags: vec!["live_feed".to_owned(), "series".to_owned()],
            });
        }
    }

    for title in live_anime {
        if seen.insert(title.clone()) {
            inputs.push(CorpusInput {
                raw_title: title.clone(),
                media_kind: MediaKind::Anime,
                origin: CaseOrigin::LiveFeed,
                tags: vec!["live_feed".to_owned(), "anime".to_owned()],
            });
        }
    }

    inputs.sort_by(|a, b| {
        a.origin
            .cmp(&b.origin)
            .then_with(|| a.raw_title.cmp(&b.raw_title))
    });
    inputs
}

async fn fetch_prowlarr_titles(
    client: &Client,
    config: &CollectorConfig,
    category: &str,
    limit: usize,
    forbidden_literals: &[&str],
) -> Result<Vec<String>, OracleError> {
    let fetch_limit = (limit.saturating_mul(2)).max(limit).to_string();
    let results: Vec<RawProwlarrSearchItem> = get_json(
        client,
        &config.prowlarr_url,
        "/api/v1/search",
        &config.prowlarr_api_key,
        &[
            ("type", "search"),
            ("categories", category),
            ("limit", &fetch_limit),
        ],
        "prowlarr:/api/v1/search",
    )
    .await?;

    let mut titles = BTreeSet::new();
    for item in results {
        let cleaned = item.title.trim();
        if !cleaned.is_empty() && privacy::scan_text(cleaned, forbidden_literals).is_empty() {
            titles.insert(cleaned.to_owned());
            if titles.len() >= limit {
                break;
            }
        }
    }

    Ok(titles.into_iter().collect())
}

async fn collect_radarr_parse_cases(
    client: &Client,
    config: &CollectorConfig,
    inputs: Vec<CorpusInput>,
) -> Result<Vec<ParseCorpusCase>, OracleError> {
    let sem = Arc::new(Semaphore::new(config.concurrency.max(1)));
    let mut handles = Vec::with_capacity(inputs.len());

    for (idx, input) in inputs.into_iter().enumerate() {
        let client = client.clone();
        let base_url = config.radarr_url.clone();
        let api_key = config.radarr_api_key.clone();
        let sem = Arc::clone(&sem);

        handles.push(tokio::spawn(async move {
            let _permit = sem.acquire_owned().await.expect("semaphore open");
            let raw: RawRadarrParseResponse = get_json(
                &client,
                &base_url,
                "/api/v3/parse",
                &api_key,
                &[("title", input.raw_title.as_str())],
                "radarr:/api/v3/parse",
            )
            .await?;

            let expected = map_radarr_parse(&raw);
            Ok::<ParseCorpusCase, OracleError>(ParseCorpusCase {
                id: format!("radarr-{:04}", idx + 1),
                media_kind: input.media_kind,
                origin: input.origin,
                tags: input.tags,
                raw_title: input.raw_title,
                expected,
            })
        }));
    }

    let mut cases = Vec::with_capacity(handles.len());
    for handle in handles {
        let case = handle.await.expect("radarr parse task")?;
        cases.push(case);
    }
    cases.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(cases)
}

async fn collect_sonarr_parse_cases(
    client: &Client,
    config: &CollectorConfig,
    inputs: Vec<CorpusInput>,
) -> Result<Vec<ParseCorpusCase>, OracleError> {
    let sem = Arc::new(Semaphore::new(config.concurrency.max(1)));
    let mut handles = Vec::with_capacity(inputs.len());

    for (idx, input) in inputs.into_iter().enumerate() {
        let client = client.clone();
        let base_url = config.sonarr_url.clone();
        let api_key = config.sonarr_api_key.clone();
        let sem = Arc::clone(&sem);

        handles.push(tokio::spawn(async move {
            let _permit = sem.acquire_owned().await.expect("semaphore open");
            let raw: RawSonarrParseResponse = get_json(
                &client,
                &base_url,
                "/api/v3/parse",
                &api_key,
                &[("title", input.raw_title.as_str())],
                "sonarr:/api/v3/parse",
            )
            .await?;

            let expected = map_sonarr_parse(&raw);
            Ok::<ParseCorpusCase, OracleError>(ParseCorpusCase {
                id: format!("sonarr-{:04}", idx + 1),
                media_kind: input.media_kind,
                origin: input.origin,
                tags: input.tags,
                raw_title: input.raw_title,
                expected,
            })
        }));
    }

    let mut cases = Vec::with_capacity(handles.len());
    for handle in handles {
        let case = handle.await.expect("sonarr parse task")?;
        cases.push(case);
    }
    cases.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(cases)
}

async fn collect_policy_fixtures(
    client: &Client,
    config: &CollectorConfig,
    radarr_version: &str,
    sonarr_version: &str,
    collected_date: &str,
) -> Result<PolicyFixtures, OracleError> {
    let (radarr_cfs_raw, sonarr_cfs_raw, radarr_profiles_raw, sonarr_profiles_raw): (
        Vec<RawCustomFormat>,
        Vec<RawCustomFormat>,
        Vec<RawQualityProfile>,
        Vec<RawQualityProfile>,
    ) = tokio::try_join!(
        get_json(
            client,
            &config.radarr_url,
            "/api/v3/customformat",
            &config.radarr_api_key,
            &[],
            "radarr:/api/v3/customformat",
        ),
        get_json(
            client,
            &config.sonarr_url,
            "/api/v3/customformat",
            &config.sonarr_api_key,
            &[],
            "sonarr:/api/v3/customformat",
        ),
        get_json(
            client,
            &config.radarr_url,
            "/api/v3/qualityprofile",
            &config.radarr_api_key,
            &[],
            "radarr:/api/v3/qualityprofile",
        ),
        get_json(
            client,
            &config.sonarr_url,
            "/api/v3/qualityprofile",
            &config.sonarr_api_key,
            &[],
            "sonarr:/api/v3/qualityprofile",
        ),
    )?;

    let (radarr_cfs, radarr_cf_map) = anonymize_custom_formats(OracleApp::Radarr, radarr_cfs_raw);
    let (sonarr_cfs, sonarr_cf_map) = anonymize_custom_formats(OracleApp::Sonarr, sonarr_cfs_raw);

    let mut custom_formats: Vec<OracleCustomFormat> =
        radarr_cfs.into_iter().chain(sonarr_cfs).collect();
    custom_formats.sort_by(|a, b| a.app.cmp(&b.app).then_with(|| a.name.cmp(&b.name)));

    let radarr_profiles =
        anonymize_quality_profiles(OracleApp::Radarr, radarr_profiles_raw, &radarr_cf_map)?;
    let sonarr_profiles =
        anonymize_quality_profiles(OracleApp::Sonarr, sonarr_profiles_raw, &sonarr_cf_map)?;

    if radarr_profiles.is_empty() {
        return Err(OracleError::EmptyProfiles("radarr"));
    }
    if sonarr_profiles.is_empty() {
        return Err(OracleError::EmptyProfiles("sonarr"));
    }

    let radarr_target_profiles = select_representative_profiles(&radarr_profiles);
    let sonarr_target_profiles = select_representative_profiles(&sonarr_profiles);

    let mut quality_profiles: Vec<OracleQualityProfile> =
        radarr_profiles.into_iter().chain(sonarr_profiles).collect();
    quality_profiles.sort_by(|a, b| a.app.cmp(&b.app).then_with(|| a.name.cmp(&b.name)));

    let mut scoring_cases = Vec::new();
    let mut seq = 1usize;

    for probe in POLICY_RADARR_PROBES {
        let raw: RawRadarrParseResponse = get_json(
            client,
            &config.radarr_url,
            "/api/v3/parse",
            &config.radarr_api_key,
            &[("title", probe.raw_title)],
            "radarr:/api/v3/parse",
        )
        .await?;

        let parsed = map_radarr_parse(&raw);
        let oracle_matched = map_oracle_matched_cfs(
            OracleApp::Radarr,
            raw.custom_formats.unwrap_or_default(),
            &radarr_cf_map,
        )?;

        for profile in &radarr_target_profiles {
            scoring_cases.push(evaluate_policy_case(
                format!("policy-{seq:04}"),
                OracleApp::Radarr,
                profile,
                probe,
                &parsed,
                &oracle_matched,
            ));
            seq += 1;
        }
    }

    for probe in POLICY_SONARR_PROBES {
        let raw: RawSonarrParseResponse = get_json(
            client,
            &config.sonarr_url,
            "/api/v3/parse",
            &config.sonarr_api_key,
            &[("title", probe.raw_title)],
            "sonarr:/api/v3/parse",
        )
        .await?;

        let parsed = map_sonarr_parse(&raw);
        let oracle_matched = map_oracle_matched_cfs(
            OracleApp::Sonarr,
            raw.custom_formats.unwrap_or_default(),
            &sonarr_cf_map,
        )?;

        for profile in &sonarr_target_profiles {
            scoring_cases.push(evaluate_policy_case(
                format!("policy-{seq:04}"),
                OracleApp::Sonarr,
                profile,
                probe,
                &parsed,
                &oracle_matched,
            ));
            seq += 1;
        }
    }

    Ok(PolicyFixtures {
        provenance: PolicyFixturesProvenance {
            radarr_version: radarr_version.to_owned(),
            sonarr_version: sonarr_version.to_owned(),
            collected_date: collected_date.to_owned(),
        },
        custom_formats,
        quality_profiles,
        scoring_cases,
    })
}

fn app_label(app: OracleApp) -> &'static str {
    match app {
        OracleApp::Radarr => "radarr",
        OracleApp::Sonarr => "sonarr",
    }
}

fn map_oracle_matched_cfs(
    app: OracleApp,
    oracle_cfs: Vec<RawMatchedCustomFormat>,
    cf_name_map: &HashMap<String, String>,
) -> Result<Vec<String>, OracleError> {
    let mut matched = Vec::with_capacity(oracle_cfs.len());
    for cf in oracle_cfs {
        let anon = cf_name_map
            .get(&cf.name)
            .ok_or(OracleError::UnknownCustomFormat {
                app: app_label(app),
                context: "parse_response",
            })?;
        matched.push(anon.clone());
    }
    matched.sort();
    matched.dedup();
    Ok(matched)
}

fn select_representative_profiles(profiles: &[OracleQualityProfile]) -> Vec<OracleQualityProfile> {
    let mut selected: Vec<OracleQualityProfile> = Vec::new();
    let mut seen_names: BTreeSet<String> = BTreeSet::new();

    if let Some(most_scored) = profiles
        .iter()
        .filter(|p| p.format_scores.iter().any(|fs| fs.score != 0))
        .max_by_key(|p| p.format_scores.iter().filter(|fs| fs.score != 0).count())
    {
        seen_names.insert(most_scored.name.clone());
        selected.push(most_scored.clone());
    }

    if let Some(p_1080) = profiles
        .iter()
        .find(|p| max_allowed_resolution(&p.items) == 1080 && !seen_names.contains(&p.name))
    {
        seen_names.insert(p_1080.name.clone());
        selected.push(p_1080.clone());
    }

    if let Some(p_2160) = profiles
        .iter()
        .find(|p| max_allowed_resolution(&p.items) >= 2160 && !seen_names.contains(&p.name))
    {
        seen_names.insert(p_2160.name.clone());
        selected.push(p_2160.clone());
    }

    if selected.is_empty()
        && let Some(first) = profiles.first()
    {
        selected.push(first.clone());
    }

    selected
}

fn max_allowed_resolution(items: &[OracleQualityItem]) -> u32 {
    let mut max_res = 0;
    for item in items {
        if !item.allowed {
            continue;
        }
        if let Some(res) = item.resolution {
            max_res = max_res.max(res);
        }
        for child in &item.items {
            if let Some(res) = child.resolution {
                max_res = max_res.max(res);
            }
        }
    }
    max_res
}

fn evaluate_policy_case(
    id: String,
    app: OracleApp,
    profile: &OracleQualityProfile,
    probe: &crate::synthetic::PolicyProbe,
    parsed: &OracleParseAnswer,
    oracle_matched_custom_formats: &[String],
) -> PolicyScoringCase {
    let quality_allowed = parsed
        .oracle_quality_name
        .as_deref()
        .is_some_and(|name| is_quality_allowed(&profile.items, name));

    let expected_cf_score: i32 = oracle_matched_custom_formats
        .iter()
        .filter_map(|cf_name| {
            profile
                .format_scores
                .iter()
                .find(|fs| fs.name == *cf_name)
                .map(|fs| fs.score)
        })
        .sum();

    let mut expected_rejections = Vec::new();
    if !quality_allowed {
        expected_rejections.push("quality_not_allowed".to_owned());
    }
    if expected_cf_score < profile.min_format_score {
        expected_rejections.push("below_min_format_score".to_owned());
    }

    let expected_accepted = expected_rejections.is_empty();

    PolicyScoringCase {
        id,
        app,
        profile_name: profile.name.clone(),
        raw_title: probe.raw_title.to_owned(),
        title_original_language: probe.original_language.to_owned(),
        parsed_languages: parsed.languages.clone(),
        quality_name: parsed.oracle_quality_name.clone(),
        quality_allowed,
        oracle_matched_custom_formats: oracle_matched_custom_formats.to_vec(),
        expectation_source: ExpectationSource::DerivedFromOracleProfileRules,
        expected_cf_score,
        expected_accepted,
        expected_rejections,
    }
}

fn is_quality_allowed(items: &[OracleQualityItem], quality_name: &str) -> bool {
    for item in items {
        if item.items.is_empty() {
            if item.allowed && item.name.eq_ignore_ascii_case(quality_name) {
                return true;
            }
        } else if item.allowed
            && item
                .items
                .iter()
                .any(|child| child.name.eq_ignore_ascii_case(quality_name))
        {
            return true;
        }
    }
    false
}

fn map_radarr_parse(raw: &RawRadarrParseResponse) -> OracleParseAnswer {
    let Some(info) = &raw.parsed_movie_info else {
        return OracleParseAnswer::default();
    };

    let title = non_empty(info.primary_movie_title.as_deref())
        .or_else(|| non_empty(info.movie_title.as_deref()))
        .unwrap_or_default()
        .to_owned();
    let year = info.year.filter(|&y| y > 0);
    let (quality, oracle_quality_name) = info
        .quality
        .as_ref()
        .map(map_radarr_quality)
        .unwrap_or_default();
    let raw_langs = if !info.languages.is_empty() {
        &info.languages
    } else {
        raw.languages.as_deref().unwrap_or(&[])
    };

    OracleParseAnswer {
        parsed: true,
        title,
        year,
        season: None,
        episodes: Vec::new(),
        absolute_episodes: Vec::new(),
        release_type: ReleaseType::Movie,
        quality,
        release_group: non_empty(info.release_group.as_deref()).map(str::to_owned),
        languages: map_languages(raw_langs),
        edition: non_empty(info.edition.as_deref()).map(str::to_owned),
        oracle_quality_name,
        is_daily: false,
        is_absolute_numbering: false,
    }
}

fn map_sonarr_parse(raw: &RawSonarrParseResponse) -> OracleParseAnswer {
    let Some(info) = &raw.parsed_episode_info else {
        return OracleParseAnswer::default();
    };

    let title = info
        .series_title_info
        .as_ref()
        .and_then(|s| non_empty(s.title_without_year.as_deref()))
        .or_else(|| non_empty(info.series_title.as_deref()))
        .unwrap_or_default()
        .to_owned();
    let year = info
        .series_title_info
        .as_ref()
        .and_then(|s| s.year)
        .filter(|&y| y > 0);

    let (quality, oracle_quality_name) = info
        .quality
        .as_ref()
        .map(map_sonarr_quality)
        .unwrap_or_default();

    let raw_langs = if !info.languages.is_empty() {
        &info.languages
    } else {
        raw.languages.as_deref().unwrap_or(&[])
    };

    let mut episodes = info.episode_numbers.clone();
    episodes.sort_unstable();
    episodes.dedup();

    let mut absolute_episodes = info.absolute_episode_numbers.clone();
    absolute_episodes.sort_unstable();
    absolute_episodes.dedup();

    let season = if (info.is_absolute_numbering || info.is_daily)
        && episodes.is_empty()
        && info.season_number == 0
    {
        None
    } else {
        Some(info.season_number)
    };

    let release_type = match info
        .release_type
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "singleepisode" => ReleaseType::SingleEpisode,
        "multiepisode" => ReleaseType::MultiEpisode,
        "seasonpack" => ReleaseType::SeasonPack,
        _ => ReleaseType::Unknown,
    };

    OracleParseAnswer {
        parsed: true,
        title,
        year,
        season,
        episodes,
        absolute_episodes,
        release_type,
        quality,
        release_group: non_empty(info.release_group.as_deref()).map(str::to_owned),
        languages: map_languages(raw_langs),
        edition: None,
        oracle_quality_name,
        is_daily: info.is_daily,
        is_absolute_numbering: info.is_absolute_numbering,
    }
}

fn map_radarr_quality(raw: &RawQualityModel) -> (Quality, Option<String>) {
    let modifier = raw
        .quality
        .modifier
        .as_deref()
        .unwrap_or("none")
        .to_ascii_lowercase();
    let src_str = raw.quality.source.to_ascii_lowercase();

    let source = if modifier == "brdisk" {
        QualitySource::BrDisk
    } else if modifier == "remux" && src_str == "bluray" {
        QualitySource::BlurayRaw
    } else {
        match src_str.as_str() {
            "cam" => QualitySource::Cam,
            "telesync" => QualitySource::Telesync,
            "telecine" => QualitySource::Telecine,
            "workprint" => QualitySource::Workprint,
            "dvd" => QualitySource::Dvd,
            "tv" | "television" | "televisionraw" => QualitySource::Tv,
            "webdl" | "web" => QualitySource::WebDl,
            "webrip" => QualitySource::WebRip,
            "bluray" => QualitySource::Bluray,
            "blurayraw" => QualitySource::BlurayRaw,
            _ => QualitySource::Unknown,
        }
    };

    let quality = Quality {
        source,
        resolution: map_resolution(raw.quality.resolution),
        proper: raw.revision.version > 1 && !raw.revision.is_repack,
        repack: raw.revision.is_repack,
        real: u8::try_from(raw.revision.real).unwrap_or(u8::MAX),
    };
    (
        quality,
        non_empty(Some(&raw.quality.name)).map(str::to_owned),
    )
}

fn map_sonarr_quality(raw: &RawQualityModel) -> (Quality, Option<String>) {
    let source = match raw.quality.source.to_ascii_lowercase().as_str() {
        "television" | "televisionraw" | "tv" => QualitySource::Tv,
        "dvd" => QualitySource::Dvd,
        "web" | "webdl" => QualitySource::WebDl,
        "webrip" => QualitySource::WebRip,
        "bluray" => QualitySource::Bluray,
        "blurayraw" => QualitySource::BlurayRaw,
        _ => QualitySource::Unknown,
    };

    let quality = Quality {
        source,
        resolution: map_resolution(raw.quality.resolution),
        proper: raw.revision.version > 1 && !raw.revision.is_repack,
        repack: raw.revision.is_repack,
        real: u8::try_from(raw.revision.real).unwrap_or(u8::MAX),
    };
    (
        quality,
        non_empty(Some(&raw.quality.name)).map(str::to_owned),
    )
}

fn map_resolution(res: u32) -> Resolution {
    match res {
        480 => Resolution::Sd480,
        576 => Resolution::Sd576,
        720 => Resolution::Hd720,
        1080 => Resolution::Fhd1080,
        2160 => Resolution::Uhd2160,
        _ => Resolution::Unknown,
    }
}

fn map_languages(langs: &[RawLanguage]) -> Vec<String> {
    let mut out: Vec<String> = langs
        .iter()
        .filter(|l| l.id != 0 && !l.name.eq_ignore_ascii_case("unknown"))
        .map(|l| l.name.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    out.sort();
    out.dedup();
    out
}

const ALLOWED_CF_SPEC_FIELDS: &[&str] = &["value", "exceptLanguage", "min", "max"];

fn anonymize_custom_formats(
    app: OracleApp,
    mut raw_list: Vec<RawCustomFormat>,
) -> (Vec<OracleCustomFormat>, HashMap<String, String>) {
    raw_list.sort_by(|a, b| a.name.cmp(&b.name));
    let prefix = match app {
        OracleApp::Radarr => "radarr-cf",
        OracleApp::Sonarr => "sonarr-cf",
    };

    let mut name_map = HashMap::new();
    let mut out = Vec::with_capacity(raw_list.len());

    for (idx, mut raw) in raw_list.into_iter().enumerate() {
        let anon_name = format!("{prefix}-{:02}", idx + 1);
        name_map.insert(raw.name.clone(), anon_name.clone());

        raw.specifications.sort_by(|a, b| {
            a.implementation
                .cmp(&b.implementation)
                .then_with(|| a.name.cmp(&b.name))
        });

        let specifications: Vec<OracleCustomFormatSpec> = raw
            .specifications
            .into_iter()
            .enumerate()
            .map(|(spec_idx, spec)| {
                let mut fields = BTreeMap::new();
                for field in spec.fields {
                    if ALLOWED_CF_SPEC_FIELDS.contains(&field.name.as_str()) {
                        fields.insert(field.name, field.value);
                    }
                }
                OracleCustomFormatSpec {
                    name: format!("spec-{:02}", spec_idx + 1),
                    implementation: spec.implementation,
                    negate: spec.negate,
                    required: spec.required,
                    fields,
                }
            })
            .collect();

        out.push(OracleCustomFormat {
            app,
            name: anon_name,
            specifications,
        });
    }

    (out, name_map)
}

fn anonymize_quality_profiles(
    app: OracleApp,
    mut raw_list: Vec<RawQualityProfile>,
    cf_name_map: &HashMap<String, String>,
) -> Result<Vec<OracleQualityProfile>, OracleError> {
    raw_list.sort_by(|a, b| a.name.cmp(&b.name));
    let prefix = match app {
        OracleApp::Radarr => "radarr-profile",
        OracleApp::Sonarr => "sonarr-profile",
    };

    let mut profiles = Vec::with_capacity(raw_list.len());
    for (idx, raw) in raw_list.into_iter().enumerate() {
        let mut group_counter = 0usize;
        let mut cutoff_name = None;
        let items: Vec<OracleQualityItem> = raw
            .items
            .into_iter()
            .map(|item| map_quality_item(item, raw.cutoff, &mut group_counter, &mut cutoff_name))
            .collect();

        let mut format_scores = Vec::with_capacity(raw.format_items.len());
        for fi in raw.format_items {
            let anon = cf_name_map
                .get(&fi.name)
                .ok_or(OracleError::UnknownCustomFormat {
                    app: app_label(app),
                    context: "quality_profile",
                })?;
            format_scores.push(OracleFormatScore {
                name: anon.clone(),
                score: fi.score,
            });
        }
        format_scores.sort_by(|a, b| a.name.cmp(&b.name));

        profiles.push(OracleQualityProfile {
            app,
            name: format!("{prefix}-{:02}", idx + 1),
            upgrade_allowed: raw.upgrade_allowed,
            cutoff_name,
            min_format_score: raw.min_format_score,
            cutoff_format_score: raw.cutoff_format_score,
            items,
            format_scores,
        });
    }
    Ok(profiles)
}

fn map_quality_item(
    item: RawProfileItem,
    cutoff_id: i64,
    group_counter: &mut usize,
    cutoff_name: &mut Option<String>,
) -> OracleQualityItem {
    if let Some(q) = item.quality {
        if q.id == cutoff_id && cutoff_name.is_none() {
            *cutoff_name = Some(q.name.clone());
        }
        OracleQualityItem {
            name: q.name,
            allowed: item.allowed,
            source: Some(q.source),
            resolution: Some(q.resolution),
            modifier: q.modifier,
            items: Vec::new(),
        }
    } else {
        *group_counter += 1;
        let anon_group = format!("group-{:02}", *group_counter);
        if item.id == Some(cutoff_id) && cutoff_name.is_none() {
            *cutoff_name = Some(anon_group.clone());
        }
        OracleQualityItem {
            name: anon_group,
            allowed: item.allowed,
            source: None,
            resolution: None,
            modifier: None,
            items: item
                .items
                .into_iter()
                .map(|child| map_quality_item(child, cutoff_id, group_counter, cutoff_name))
                .collect(),
        }
    }
}

fn serialize_and_verify_json<T: serde::Serialize>(
    path: &Path,
    value: &T,
    forbidden_literals: &[&str],
) -> Result<String, OracleError> {
    let mut json = serde_json::to_string_pretty(value).map_err(|source| OracleError::Json {
        context: path.display().to_string(),
        source,
    })?;
    json.push('\n');

    let violations = privacy::scan_text(&json, forbidden_literals);
    if !violations.is_empty() {
        let summary = violations
            .iter()
            .take(5)
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        return Err(OracleError::PrivacyViolation {
            count: violations.len(),
            summary,
        });
    }

    Ok(json)
}

fn publish_staged_files(staged: &[(std::path::PathBuf, String)]) -> Result<(), OracleError> {
    let mut temp_paths = Vec::with_capacity(staged.len());
    for (path, content) in staged {
        let tmp_path = path.with_extension("json.tmp");
        if let Err(source) = std::fs::write(&tmp_path, content) {
            for created in &temp_paths {
                let _ = std::fs::remove_file(created);
            }
            return Err(OracleError::IoWrite {
                path: tmp_path,
                source,
            });
        }
        temp_paths.push(tmp_path);
    }

    let mut backups: Vec<(std::path::PathBuf, Option<std::path::PathBuf>)> =
        Vec::with_capacity(staged.len());
    for (path, _) in staged {
        if path.exists() {
            let bak_path = path.with_extension("json.bak");
            if let Err(source) = std::fs::copy(path, &bak_path) {
                for tmp in &temp_paths {
                    let _ = std::fs::remove_file(tmp);
                }
                for (_, bak) in &backups {
                    if let Some(b) = bak {
                        let _ = std::fs::remove_file(b);
                    }
                }
                return Err(OracleError::IoWrite {
                    path: bak_path,
                    source,
                });
            }
            backups.push((path.clone(), Some(bak_path)));
        } else {
            backups.push((path.clone(), None));
        }
    }

    for (idx, (path, _)) in staged.iter().enumerate() {
        if let Err(source) = std::fs::rename(&temp_paths[idx], path) {
            for remaining in &temp_paths[idx..] {
                let _ = std::fs::remove_file(remaining);
            }
            for (published_path, bak) in &backups[..idx] {
                match bak {
                    Some(bak_path) => {
                        let _ = std::fs::rename(bak_path, published_path);
                    }
                    None => {
                        let _ = std::fs::remove_file(published_path);
                    }
                }
            }
            for (_, bak) in &backups[idx..] {
                if let Some(bak_path) = bak {
                    let _ = std::fs::remove_file(bak_path);
                }
            }
            return Err(OracleError::IoWrite {
                path: path.clone(),
                source,
            });
        }
    }

    for (_, bak) in backups {
        if let Some(bak_path) = bak {
            let _ = std::fs::remove_file(bak_path);
        }
    }
    Ok(())
}

async fn get_json<T: for<'de> Deserialize<'de>>(
    client: &Client,
    base_url: &str,
    path: &str,
    api_key: &str,
    query: &[(&str, &str)],
    endpoint_label: &str,
) -> Result<T, OracleError> {
    let url = format!("{}{}", base_url.trim_end_matches('/'), path);
    let mut req = client.get(&url).header("X-Api-Key", api_key);
    if !query.is_empty() {
        req = req.query(query);
    }

    let resp = req.send().await.map_err(|source| OracleError::Http {
        endpoint: endpoint_label.to_owned(),
        source,
    })?;

    let status = resp.status();
    if !status.is_success() {
        return Err(OracleError::HttpStatus {
            endpoint: endpoint_label.to_owned(),
            status: status.as_u16(),
        });
    }

    resp.json::<T>().await.map_err(|source| OracleError::Http {
        endpoint: endpoint_label.to_owned(),
        source,
    })
}

fn required_env(name: &'static str) -> Result<String, OracleError> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .ok_or(OracleError::MissingEnv(name))
}

fn extract_host(url: &str) -> Option<String> {
    let without_scheme = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let host_port = without_scheme.split('/').next()?;
    let host = host_port.split(':').next()?.trim();
    if host.is_empty() {
        None
    } else {
        Some(host.to_owned())
    }
}

fn non_empty(s: Option<&str>) -> Option<&str> {
    s.map(str::trim).filter(|v| !v.is_empty())
}

#[derive(Debug, Deserialize)]
struct RawSystemStatus {
    version: String,
}

#[derive(Debug, Deserialize)]
struct RawProwlarrSearchItem {
    title: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawLanguage {
    #[serde(default)]
    id: i64,
    #[serde(default)]
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawQualityInner {
    #[serde(default)]
    id: i64,
    #[serde(default)]
    name: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    resolution: u32,
    #[serde(default)]
    modifier: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRevision {
    #[serde(default = "default_revision_version")]
    version: u32,
    #[serde(default)]
    real: u32,
    #[serde(default)]
    is_repack: bool,
}

fn default_revision_version() -> u32 {
    1
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawQualityModel {
    quality: RawQualityInner,
    revision: RawRevision,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMatchedCustomFormat {
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRadarrParseResponse {
    parsed_movie_info: Option<RawParsedMovieInfo>,
    languages: Option<Vec<RawLanguage>>,
    custom_formats: Option<Vec<RawMatchedCustomFormat>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawParsedMovieInfo {
    movie_title: Option<String>,
    primary_movie_title: Option<String>,
    year: Option<u16>,
    edition: Option<String>,
    quality: Option<RawQualityModel>,
    #[serde(default)]
    languages: Vec<RawLanguage>,
    release_group: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSonarrParseResponse {
    parsed_episode_info: Option<RawParsedEpisodeInfo>,
    languages: Option<Vec<RawLanguage>>,
    custom_formats: Option<Vec<RawMatchedCustomFormat>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSeriesTitleInfo {
    title_without_year: Option<String>,
    year: Option<u16>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawParsedEpisodeInfo {
    series_title: Option<String>,
    series_title_info: Option<RawSeriesTitleInfo>,
    #[serde(default)]
    season_number: u32,
    #[serde(default)]
    episode_numbers: Vec<u32>,
    #[serde(default)]
    absolute_episode_numbers: Vec<u32>,
    release_type: Option<String>,
    #[serde(default)]
    is_daily: bool,
    #[serde(default)]
    is_absolute_numbering: bool,
    quality: Option<RawQualityModel>,
    #[serde(default)]
    languages: Vec<RawLanguage>,
    release_group: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCustomFormatField {
    name: String,
    #[serde(default)]
    value: serde_json::Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCustomFormatSpec {
    name: String,
    implementation: String,
    #[serde(default)]
    negate: bool,
    #[serde(default)]
    required: bool,
    #[serde(default)]
    fields: Vec<RawCustomFormatField>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCustomFormat {
    name: String,
    #[serde(default)]
    specifications: Vec<RawCustomFormatSpec>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawProfileItem {
    id: Option<i64>,
    quality: Option<RawQualityInner>,
    #[serde(default)]
    items: Vec<RawProfileItem>,
    #[serde(default)]
    allowed: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawFormatItem {
    name: String,
    #[serde(default)]
    score: i32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawQualityProfile {
    name: String,
    #[serde(default)]
    upgrade_allowed: bool,
    #[serde(default)]
    cutoff: i64,
    #[serde(default)]
    min_format_score: i32,
    #[serde(default)]
    cutoff_format_score: i32,
    #[serde(default)]
    items: Vec<RawProfileItem>,
    #[serde(default)]
    format_items: Vec<RawFormatItem>,
}
