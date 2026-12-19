use std::collections::BTreeSet;

use chrono::NaiveDate;
use surrealdb::Surreal;
use surrealdb::engine::any::Any;
use surrealdb::types::{Datetime, RecordId, SurrealValue};

use crate::codec::{
    RuleScoreRow, TitleRow, download_state_from_str, record_id_key_string, record_ref,
};
use crate::download_lifecycle::DownloadLifecycle;
use crate::error::{StoreError, StoreResult};
use crate::types::{
    DeleteScope, DeleteTargets, GrabAttempt, GrabProvenance, MediaTarget, MissingSubtitleTarget,
    RecordRef, ReleaseEvaluationSummary, TitleSearchHit,
};

#[derive(Debug, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
struct AttemptMediaFileProjection {
    id: RecordId,
    path: String,
}

#[derive(Debug, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
struct AttemptProjection {
    id: RecordId,
    state: String,
    imported: bool,
    targets: Vec<RecordId>,
    media_files: Vec<AttemptMediaFileProjection>,
}

#[derive(Debug, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
struct ProvenanceRow {
    release_id: RecordId,
    release_title: String,
    indexer_id: String,
    accepted: bool,
    score: i64,
    matched_rules: Vec<RuleScoreRow>,
    rejections: Vec<String>,
    attempts: Vec<AttemptProjection>,
}

#[derive(Debug, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
struct SubtitleStatusProjection {
    language: String,
    verified: bool,
}

#[derive(Debug, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
struct MediaFileSubProjection {
    id: RecordId,
    path: String,
    required_subtitle_languages: Vec<String>,
    subtitles: Vec<SubtitleStatusProjection>,
}

#[derive(Debug, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
struct AiredEpisodeSubRow {
    title_id: Option<RecordId>,
    title_name: Option<String>,
    episode_id: RecordId,
    season_number: i64,
    episode_number: i64,
    air_date: String,
    media_files: Vec<MediaFileSubProjection>,
}

#[derive(Debug, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
struct SubtitleDeleteProjection {
    id: RecordId,
    path: String,
}

#[derive(Debug, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
struct DownloadDeleteProjection {
    id: RecordId,
    state: String,
    imported: bool,
    output_path: Option<String>,
}

#[derive(Debug, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
struct MediaFileDeleteProjection {
    id: RecordId,
    path: String,
    jellyfin_item_id: Option<String>,
    subtitles: Vec<SubtitleDeleteProjection>,
    downloads: Vec<DownloadDeleteProjection>,
}

#[derive(Debug, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
struct TitleDeleteRow {
    id: RecordId,
    jellyfin_item_id: Option<String>,
    season_ids: Vec<RecordId>,
    episode_ids: Vec<RecordId>,
    direct_files: Vec<MediaFileDeleteProjection>,
    episode_files: Vec<MediaFileDeleteProjection>,
    direct_downloads: Vec<DownloadDeleteProjection>,
    episode_downloads: Vec<DownloadDeleteProjection>,
}

#[derive(Debug, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
struct EpisodeDeleteRow {
    id: RecordId,
    media_files: Vec<MediaFileDeleteProjection>,
    downloads: Vec<DownloadDeleteProjection>,
}

#[derive(Debug, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
struct TitleSearchRow {
    id: RecordId,
    kind: String,
    name: String,
    sort_name: String,
    year: Option<i64>,
    aliases: Vec<String>,
    external_ids: serde_json::Value,
    monitored: bool,
    profile_id: Option<String>,
    root_path: Option<String>,
    aired_episode_count: Option<i64>,
    added_at: Datetime,
    score: f64,
}

pub(crate) async fn grab_provenance(
    db: &Surreal<Any>,
    target: &MediaTarget,
) -> StoreResult<GrabProvenance> {
    let target_id = RecordId::new(target.table(), target.id().to_owned());
    let mut response = db
        .query(
            "SELECT \
                in.id AS release_id, \
                in.title AS release_title, \
                in.indexer_id AS indexer_id, \
                accepted, \
                score, \
                matched_rules, \
                rejections, \
                in->grabbed_as->download.{ \
                    id, \
                    state, \
                    imported, \
                    targets: ->grabbed_for.out, \
                    media_files: ->imported_as->media_file.{ id, path } \
                } AS attempts \
             FROM evaluated_for \
             WHERE out = $target \
             ORDER BY score DESC",
        )
        .bind(("target", target_id.clone()))
        .await?
        .check()?;

    let rows: Vec<ProvenanceRow> = response.take(0)?;
    let mut candidates = Vec::with_capacity(rows.len());
    for row in rows {
        let mut attempts = Vec::new();
        for attempt in row.attempts {
            if !attempt.targets.contains(&target_id) {
                continue;
            }
            let download_state = download_state_from_str(&attempt.state)?;
            let mf = attempt.media_files.first();
            attempts.push(GrabAttempt {
                download_id: record_id_key_string(&attempt.id),
                download_state,
                imported: attempt.imported,
                media_file_id: mf.map(|m| record_id_key_string(&m.id)),
                media_file_path: mf.map(|m| m.path.clone()),
            });
        }
        attempts.sort_by(|a, b| a.download_id.cmp(&b.download_id));

        let primary = attempts
            .iter()
            .find(|a| a.media_file_id.is_some())
            .or_else(|| attempts.iter().find(|a| a.imported))
            .or_else(|| attempts.last());

        let matched_rules = row
            .matched_rules
            .into_iter()
            .map(RuleScoreRow::into_domain)
            .collect::<StoreResult<Vec<_>>>()?;
        let score = i32::try_from(row.score).map_err(|_| {
            StoreError::Serialization(format!("invalid evaluation score: {}", row.score))
        })?;
        candidates.push(ReleaseEvaluationSummary {
            release_id: record_id_key_string(&row.release_id),
            release_title: row.release_title,
            indexer_id: row.indexer_id,
            accepted: row.accepted,
            score,
            matched_rules,
            rejections: row.rejections,
            grabbed: !attempts.is_empty(),
            download_id: primary.map(|a| a.download_id.clone()),
            download_state: primary.map(|a| a.download_state),
            media_file_id: primary.and_then(|a| a.media_file_id.clone()),
            media_file_path: primary.and_then(|a| a.media_file_path.clone()),
            attempts,
        });
    }

    let winner = candidates.iter().find(|c| c.grabbed).cloned();
    Ok(GrabProvenance {
        target: target.clone(),
        winner,
        candidates,
    })
}

pub(crate) async fn missing_subtitles_for_aired_episodes(
    db: &Surreal<Any>,
    as_of: NaiveDate,
    title_id: Option<&str>,
) -> StoreResult<Vec<MissingSubtitleTarget>> {
    let as_of_str = as_of.format("%Y-%m-%d").to_string();
    let title_rec = title_id.map(|id| RecordId::new("title", id.to_owned()));

    let mut response = db
        .query(
            "SELECT \
                array::first(<-has_episode<-season<-has_season<-title.id) AS title_id, \
                array::first(<-has_episode<-season<-has_season<-title.name) AS title_name, \
                id AS episode_id, \
                season_number, \
                episode_number, \
                air_date, \
                ->backed_by->media_file.{ \
                    id, \
                    path, \
                    required_subtitle_languages, \
                    subtitles: ->has_subtitle->subtitle_file.{ language, verified } \
                } AS media_files \
             FROM episode \
             WHERE air_date IS NOT NONE \
               AND air_date <= $as_of \
               AND array::len(->backed_by->media_file) > 0 \
               AND ($title_rec IS NONE OR $title_rec IN <-has_episode<-season<-has_season<-title) \
             ORDER BY season_number ASC, episode_number ASC",
        )
        .bind(("as_of", as_of_str))
        .bind(("title_rec", title_rec))
        .await?
        .check()?;

    let rows: Vec<AiredEpisodeSubRow> = response.take(0)?;
    let mut results = Vec::new();

    for row in rows {
        let Some(title_rec_id) = row.title_id else {
            continue;
        };
        let title_id_str = record_id_key_string(&title_rec_id);
        let title_name = row.title_name.unwrap_or_default();
        let episode_id = record_id_key_string(&row.episode_id);
        let season_number = u32::try_from(row.season_number).map_err(|_| {
            StoreError::Serialization(format!("invalid season_number: {}", row.season_number))
        })?;
        let episode_number = u32::try_from(row.episode_number).map_err(|_| {
            StoreError::Serialization(format!("invalid episode_number: {}", row.episode_number))
        })?;
        let air_date = NaiveDate::parse_from_str(&row.air_date, "%Y-%m-%d").map_err(|e| {
            StoreError::Serialization(format!("invalid air_date `{}`: {e}", row.air_date))
        })?;

        for mf in row.media_files {
            if mf.required_subtitle_languages.is_empty() {
                continue;
            }
            let verified_set: BTreeSet<&str> = mf
                .subtitles
                .iter()
                .filter(|s| s.verified)
                .map(|s| s.language.as_str())
                .collect();
            let present_set: BTreeSet<&str> =
                mf.subtitles.iter().map(|s| s.language.as_str()).collect();

            let mut missing_languages = Vec::new();
            let mut unverified_languages = Vec::new();
            for lang in &mf.required_subtitle_languages {
                if !verified_set.contains(lang.as_str()) {
                    if present_set.contains(lang.as_str()) {
                        unverified_languages.push(lang.clone());
                    } else {
                        missing_languages.push(lang.clone());
                    }
                }
            }

            if !missing_languages.is_empty() || !unverified_languages.is_empty() {
                results.push(MissingSubtitleTarget {
                    title_id: title_id_str.clone(),
                    title_name: title_name.clone(),
                    episode_id: episode_id.clone(),
                    season_number,
                    episode_number,
                    air_date,
                    media_file_id: record_id_key_string(&mf.id),
                    media_file_path: mf.path,
                    required_languages: mf.required_subtitle_languages,
                    verified_languages: verified_set.into_iter().map(str::to_owned).collect(),
                    missing_languages,
                    unverified_languages,
                });
            }
        }
    }

    Ok(results)
}

fn is_active_or_unimported(download: &DownloadDeleteProjection) -> StoreResult<bool> {
    let state = download_state_from_str(&download.state)?;
    Ok(DownloadLifecycle::from_persisted(state, download.imported).is_delete_candidate())
}

fn collect_media_file_targets(
    file: MediaFileDeleteProjection,
    db_records: &mut BTreeSet<RecordRef>,
    file_paths: &mut BTreeSet<String>,
    jellyfin_item_ids: &mut BTreeSet<String>,
    active_download_ids: &mut BTreeSet<String>,
) -> StoreResult<()> {
    db_records.insert(record_ref(&file.id));
    file_paths.insert(file.path);
    if let Some(jf_id) = file.jellyfin_item_id {
        jellyfin_item_ids.insert(jf_id);
    }
    for sub in file.subtitles {
        db_records.insert(record_ref(&sub.id));
        file_paths.insert(sub.path);
    }
    for dl in file.downloads {
        collect_download_target(dl, db_records, file_paths, active_download_ids)?;
    }
    Ok(())
}

fn collect_download_target(
    dl: DownloadDeleteProjection,
    db_records: &mut BTreeSet<RecordRef>,
    file_paths: &mut BTreeSet<String>,
    active_download_ids: &mut BTreeSet<String>,
) -> StoreResult<()> {
    if is_active_or_unimported(&dl)? {
        db_records.insert(record_ref(&dl.id));
        active_download_ids.insert(record_id_key_string(&dl.id));
        if !dl.imported
            && let Some(path) = dl.output_path
        {
            file_paths.insert(path);
        }
    }
    Ok(())
}

pub(crate) async fn delete_targets(
    db: &Surreal<Any>,
    scope: &DeleteScope,
) -> StoreResult<DeleteTargets> {
    let mut db_records = BTreeSet::new();
    let mut file_paths = BTreeSet::new();
    let mut jellyfin_item_ids = BTreeSet::new();
    let mut active_download_ids = BTreeSet::new();

    match scope {
        DeleteScope::Title { id } => {
            let title_rec = RecordId::new("title", id.clone());
            let mut response = db
                .query(
                    "SELECT \
                        id, \
                        external_ids.jellyfin ?? NONE AS jellyfin_item_id, \
                        ->has_season->season.id AS season_ids, \
                        ->has_season->season->has_episode->episode.id AS episode_ids, \
                        ->backed_by->media_file.{ \
                            id, \
                            path, \
                            jellyfin_item_id, \
                            subtitles: ->has_subtitle->subtitle_file.{ id, path }, \
                            downloads: <-imported_as<-download.{ id, state, imported, output_path } \
                        } AS direct_files, \
                        ->has_season->season->has_episode->episode->backed_by->media_file.{ \
                            id, \
                            path, \
                            jellyfin_item_id, \
                            subtitles: ->has_subtitle->subtitle_file.{ id, path }, \
                            downloads: <-imported_as<-download.{ id, state, imported, output_path } \
                        } AS episode_files, \
                        <-grabbed_for<-download.{ id, state, imported, output_path } AS direct_downloads, \
                        ->has_season->season->has_episode->episode<-grabbed_for<-download.{ id, state, imported, output_path } AS episode_downloads \
                     FROM ONLY $target",
                )
                .bind(("target", title_rec))
                .await?
                .check()?;

            let row: Option<TitleDeleteRow> = response.take(0)?;
            let Some(row) = row else {
                return Err(StoreError::NotFound {
                    table: "title",
                    id: id.clone(),
                });
            };

            db_records.insert(record_ref(&row.id));
            if let Some(jf_id) = row.jellyfin_item_id {
                jellyfin_item_ids.insert(jf_id);
            }
            for s_id in row.season_ids {
                db_records.insert(record_ref(&s_id));
            }
            for e_id in row.episode_ids {
                db_records.insert(record_ref(&e_id));
            }
            for mf in row.direct_files.into_iter().chain(row.episode_files) {
                collect_media_file_targets(
                    mf,
                    &mut db_records,
                    &mut file_paths,
                    &mut jellyfin_item_ids,
                    &mut active_download_ids,
                )?;
            }
            for dl in row
                .direct_downloads
                .into_iter()
                .chain(row.episode_downloads)
            {
                collect_download_target(
                    dl,
                    &mut db_records,
                    &mut file_paths,
                    &mut active_download_ids,
                )?;
            }
        }
        DeleteScope::Episode { id } => {
            let ep_rec = RecordId::new("episode", id.clone());
            let mut response = db
                .query(
                    "SELECT \
                        id, \
                        ->backed_by->media_file.{ \
                            id, \
                            path, \
                            jellyfin_item_id, \
                            subtitles: ->has_subtitle->subtitle_file.{ id, path }, \
                            downloads: <-imported_as<-download.{ id, state, imported, output_path } \
                        } AS media_files, \
                        <-grabbed_for<-download.{ id, state, imported, output_path } AS downloads \
                     FROM ONLY $target",
                )
                .bind(("target", ep_rec))
                .await?
                .check()?;

            let row: Option<EpisodeDeleteRow> = response.take(0)?;
            let Some(row) = row else {
                return Err(StoreError::NotFound {
                    table: "episode",
                    id: id.clone(),
                });
            };

            db_records.insert(record_ref(&row.id));
            for mf in row.media_files {
                collect_media_file_targets(
                    mf,
                    &mut db_records,
                    &mut file_paths,
                    &mut jellyfin_item_ids,
                    &mut active_download_ids,
                )?;
            }
            for dl in row.downloads {
                collect_download_target(
                    dl,
                    &mut db_records,
                    &mut file_paths,
                    &mut active_download_ids,
                )?;
            }
        }
        DeleteScope::MediaFile { id } => {
            let mf_rec = RecordId::new("media_file", id.clone());
            let mut response = db
                .query(
                    "SELECT \
                        id, \
                        path, \
                        jellyfin_item_id, \
                        ->has_subtitle->subtitle_file.{ id, path } AS subtitles, \
                        <-imported_as<-download.{ id, state, imported, output_path } AS downloads \
                     FROM ONLY $target",
                )
                .bind(("target", mf_rec))
                .await?
                .check()?;

            let row: Option<MediaFileDeleteProjection> = response.take(0)?;
            let Some(row) = row else {
                return Err(StoreError::NotFound {
                    table: "media_file",
                    id: id.clone(),
                });
            };

            collect_media_file_targets(
                row,
                &mut db_records,
                &mut file_paths,
                &mut jellyfin_item_ids,
                &mut active_download_ids,
            )?;
        }
    }

    Ok(DeleteTargets {
        db_records: db_records.into_iter().collect(),
        file_paths: file_paths.into_iter().collect(),
        jellyfin_item_ids: jellyfin_item_ids.into_iter().collect(),
        active_download_ids: active_download_ids.into_iter().collect(),
    })
}

pub(crate) async fn search_titles(
    db: &Surreal<Any>,
    query: &str,
    limit: usize,
) -> StoreResult<Vec<TitleSearchHit>> {
    let trimmed = query.trim();
    if trimmed.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
    let mut response = db
        .query(
            "SELECT \
                id, \
                kind, \
                name, \
                sort_name, \
                year, \
                aliases, \
                external_ids, \
                monitored, \
                profile_id, \
                root_path, \
                aired_episode_count, \
                added_at, \
                (search::score(1) * 2.0 + search::score(2)) AS score \
             FROM title \
             WHERE name @1@ $query OR aliases_text @2@ $query \
             ORDER BY score DESC \
             LIMIT $limit",
        )
        .bind(("query", trimmed.to_owned()))
        .bind(("limit", limit_i64))
        .await?
        .check()?;

    let rows: Vec<TitleSearchRow> = response.take(0)?;
    rows.into_iter()
        .map(|row| {
            let score = row.score;
            let title_row = TitleRow {
                id: row.id,
                kind: row.kind,
                name: row.name,
                sort_name: row.sort_name,
                year: row.year,
                aliases: row.aliases,
                external_ids: row.external_ids,
                monitored: row.monitored,
                profile_id: row.profile_id,
                root_path: row.root_path,
                aired_episode_count: row.aired_episode_count,
                added_at: row.added_at,
            };
            Ok(TitleSearchHit {
                title: title_row.into_domain()?,
                score,
            })
        })
        .collect()
}
