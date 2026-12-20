use std::sync::Arc;

use acid_cat_core::cli::CliAliases;
use acid_cat_core::{
    App, Application, CapabilityDefinition, EventDefinition, Provider, Skill, Target, fail,
};
use serde_json::json;

use crate::bus::{DomainEvent, subscribe_filtered};
use crate::schema::{
    DaemonMcpFailure, DaemonServeFailure, DaemonServeInput, DaemonServeOutput,
    DownloadCancelFailure, DownloadCancelInput, DownloadCancelOutput, DownloadCompletedPayload,
    DownloadEventFilter, DownloadFailedPayload, DownloadGrabFailure, DownloadGrabInput,
    DownloadGrabOutput, DownloadListFailure, DownloadListInput, DownloadListOutput,
    DownloadMagnetFailure, DownloadMagnetInput, DownloadMagnetOutput, DownloadProgressedPayload,
    DownloadReleasesFailure, DownloadReleasesInput, DownloadReleasesOutput, EpisodeAiredPayload,
    HealthChangedFilter, HealthChangedPayload, HealthGetFailure, HealthGetOutput,
    IndexerAddFailure, IndexerAddInput, IndexerAddOutput, IndexerListFailure, IndexerListInput,
    IndexerListOutput, IndexerSearchFailure, IndexerSearchInput, IndexerSearchOutput,
    IndexerTestFailure, IndexerTestInput, IndexerTestOutput, LibraryAddFailure, LibraryAddInput,
    LibraryAddOutput, LibraryImportFailure, LibraryImportInput, LibraryImportOutput,
    LibraryImportedPayload, LibraryListFailure, LibraryListInput, LibraryListOutput,
    LibraryReadyPayload, LibraryRemoveFailure, LibraryRemoveInput, LibraryRemoveOutput,
    LibraryStatusFailure, LibraryStatusInput, LibraryStatusOutput, MigrateImportFailure,
    MigrateImportInput, MigrateImportOutput, PolicyListFailure, PolicyListOutput, PolicySetFailure,
    PolicySetInput, PolicySetOutput, ProfileListFailure, ProfileListOutput, ProfileSetFailure,
    ProfileSetInput, ProfileSetOutput, ReleaseGrabbedPayload, ShadowDiffFailure, ShadowDiffInput,
    ShadowDiffOutput, StreamFindFailure, StreamFindInput, StreamFindOutput, SubtitleCheckFailure,
    SubtitleCheckInput, SubtitleCheckOutput, SubtitleFindFailure, SubtitleFindInput,
    SubtitleFindOutput, SubtitleGetFailure, SubtitleGetInput, SubtitleGetOutput,
    SubtitleSyncFailure, SubtitleSyncInput, SubtitleSyncOutput, TitleEventFilter, TitleFindFailure,
    TitleFindInput, TitleFindOutput, TitleGetFailure, TitleGetInput, TitleGetOutput,
};
use crate::state::{AppContext, SCOPE_ADMIN, SCOPE_MEDIA_READ, SCOPE_MEDIA_WRITE};
use crate::surfaces::{TARGET_API, TARGET_CLI, TARGET_MCP, run_daemon_serve, run_mcp_stdio};

type Capability = acid_cat_core::Capability<AppContext>;
type Event = acid_cat_core::Event<AppContext>;

const PUBLIC_TARGETS: [&str; 3] = [TARGET_CLI, TARGET_MCP, TARGET_API];
const SKILL_MD: &[u8] = include_bytes!("../../../skills/rustarrr/SKILL.md");

pub fn build_app() -> Result<Arc<Application<AppContext>>, Vec<String>> {
    build_app_with_provider(None)
}

pub fn build_forwarded_app(
    provider: Arc<dyn Provider>,
) -> Result<Arc<Application<AppContext>>, Vec<String>> {
    build_app_with_provider(Some(provider))
}

fn maybe_forward_cap<X, O, F>(
    def: CapabilityDefinition<AppContext, X, O, F>,
    remote: &Option<Arc<dyn Provider>>,
) -> CapabilityDefinition<AppContext, X, O, F> {
    match remote {
        Some(provider) => {
            let provider = provider.clone();
            def.forward(move |_| provider.clone())
        }
        None => def,
    }
}

fn maybe_forward_event<X, P>(
    def: EventDefinition<AppContext, X, P>,
    remote: &Option<Arc<dyn Provider>>,
) -> EventDefinition<AppContext, X, P> {
    match remote {
        Some(provider) => {
            let provider = provider.clone();
            def.forward(move |_| provider.clone())
        }
        None => def,
    }
}

fn build_app_with_provider(
    remote: Option<Arc<dyn Provider>>,
) -> Result<Arc<Application<AppContext>>, Vec<String>> {
    let title_find = Capability::new(
        "title.find",
        "Search films, series, and anime and report library, monitoring, and stream availability.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_READ)
    .read_only()
    .input::<TitleFindInput>()
    .output::<TitleFindOutput>()
    .failures::<TitleFindFailure>()
    .run(|input, call| async move {
        match call.context().title_find(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let title_get = Capability::new(
        "title.get",
        "Fetch a title with its seasons, episodes, media files, subtitles, canon flags, and history.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_READ)
    .read_only()
    .input::<TitleGetInput>()
    .output::<TitleGetOutput>()
    .failures::<TitleGetFailure>()
    .run(|input, call| async move {
        match call.context().title_get(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let library_add = Capability::new(
        "library.add",
        "Add and monitor a film, series, or anime with a quality profile and optional immediate search.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_WRITE)
    .destructive(false)
    .idempotent(true)
    .input::<LibraryAddInput>()
    .output::<LibraryAddOutput>()
    .failures::<LibraryAddFailure>()
    .run(|input, call| async move {
        match call.context().library_add(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let library_list = Capability::new(
        "library.list",
        "List monitored and unmonitored titles in the library with cursor pagination.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_READ)
    .read_only()
    .input::<LibraryListInput>()
    .output::<LibraryListOutput>()
    .failures::<LibraryListFailure>()
    .run(|input, call| async move {
        match call.context().library_list(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let library_status = Capability::new(
        "library.status",
        "Inspect per-file audio tracks, verified subtitles, and missing languages in the library.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_READ)
    .read_only()
    .input::<LibraryStatusInput>()
    .output::<LibraryStatusOutput>()
    .failures::<LibraryStatusFailure>()
    .run(|input, call| async move {
        match call.context().library_status(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let library_remove = Capability::new(
        "library.remove",
        "Remove a title from the database and optionally delete files, clear Jellyfin entries, and cancel active downloads.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_WRITE)
    .destructive(true)
    .idempotent(true)
    .input::<LibraryRemoveInput>()
    .output::<LibraryRemoveOutput>()
    .failures::<LibraryRemoveFailure>()
    .run(|input, call| async move {
        call.context().guard_shadow_mode("library.remove")?;
        match call.context().library_remove(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let library_import = Capability::new(
        "library.import",
        "Verify and import a media file into the library using Jellyfin naming and notify the media server.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_WRITE)
    .destructive(false)
    .idempotent(false)
    .input::<LibraryImportInput>()
    .output::<LibraryImportOutput>()
    .failures::<LibraryImportFailure>()
    .run(|input, call| async move {
        call.context().guard_shadow_mode("library.import")?;
        match call.context().library_import(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let download_list = Capability::new(
        "download.list",
        "List active, queued, completed, and failed downloads across configured download clients.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_READ)
    .read_only()
    .input::<DownloadListInput>()
    .output::<DownloadListOutput>()
    .failures::<DownloadListFailure>()
    .run(|input, call| async move {
        match call.context().download_list(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let download_releases = Capability::new(
        "download.releases",
        "Find candidate releases for a title, season, or episode with Rego policy scores and rejections.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_READ)
    .read_only()
    .input::<DownloadReleasesInput>()
    .output::<DownloadReleasesOutput>()
    .failures::<DownloadReleasesFailure>()
    .run(|input, call| async move {
        match call.context().download_releases(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let download_grab = Capability::new(
        "download.grab",
        "Send a selected release to a download client and emit a release grabbed event.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_WRITE)
    .destructive(false)
    .idempotent(false)
    .input::<DownloadGrabInput>()
    .output::<DownloadGrabOutput>()
    .failures::<DownloadGrabFailure>()
    .run(|input, call| async move {
        call.context().guard_shadow_mode("download.grab")?;
        match call.context().download_grab(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let download_magnet = Capability::new(
        "download.magnet",
        "Queue a magnet URI directly in Real-Debrid, built-in BitTorrent, or qBittorrent.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_WRITE)
    .destructive(false)
    .idempotent(false)
    .input::<DownloadMagnetInput>()
    .output::<DownloadMagnetOutput>()
    .failures::<DownloadMagnetFailure>()
    .run(|input, call| async move {
        call.context().guard_shadow_mode("download.magnet")?;
        match call.context().download_magnet(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let download_cancel = Capability::new(
        "download.cancel",
        "Cancel an active download and optionally delete its downloaded data.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_WRITE)
    .destructive(true)
    .idempotent(true)
    .input::<DownloadCancelInput>()
    .output::<DownloadCancelOutput>()
    .failures::<DownloadCancelFailure>()
    .run(|input, call| async move {
        call.context().guard_shadow_mode("download.cancel")?;
        match call.context().download_cancel(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let stream_find = Capability::new(
        "stream.find",
        "Discover cached debrid stream links for a title or episode with quality, audio, and size metadata.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_READ)
    .read_only()
    .input::<StreamFindInput>()
    .output::<StreamFindOutput>()
    .failures::<StreamFindFailure>()
    .run(|input, call| async move {
        match call.context().stream_find(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let indexer_add = Capability::new(
        "indexer.add",
        "Configure a new Cardigann or Torznab indexer definition with priority and optional solver.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_ADMIN)
    .destructive(false)
    .idempotent(false)
    .input::<IndexerAddInput>()
    .output::<IndexerAddOutput>()
    .failures::<IndexerAddFailure>()
    .run(|input, call| async move {
        match call.context().indexer_add(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let indexer_list = Capability::new(
        "indexer.list",
        "List configured indexers with their definitions, priorities, and enabled state.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_READ)
    .read_only()
    .input::<IndexerListInput>()
    .output::<IndexerListOutput>()
    .failures::<IndexerListFailure>()
    .run(|input, call| async move {
        match call.context().indexer_list(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let indexer_test = Capability::new(
        "indexer.test",
        "Verify connectivity, authentication, and sample feed parsing for a configured indexer.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_ADMIN)
    .read_only()
    .input::<IndexerTestInput>()
    .output::<IndexerTestOutput>()
    .failures::<IndexerTestFailure>()
    .run(|input, call| async move {
        match call.context().indexer_test(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let indexer_search = Capability::new(
        "indexer.search",
        "Run a raw search query across configured indexers without policy filtering.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_READ)
    .read_only()
    .input::<IndexerSearchInput>()
    .output::<IndexerSearchOutput>()
    .failures::<IndexerSearchFailure>()
    .run(|input, call| async move {
        match call.context().indexer_search(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let subtitle_find = Capability::new(
        "subtitle.find",
        "Search subtitle providers for candidate tracks matching a library media file and languages.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_READ)
    .read_only()
    .input::<SubtitleFindInput>()
    .output::<SubtitleFindOutput>()
    .failures::<SubtitleFindFailure>()
    .run(|input, call| async move {
        match call.context().subtitle_find(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let subtitle_get = Capability::new(
        "subtitle.get",
        "Download, extract, or translate a subtitle track and run the subtitle guard before saving it.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_WRITE)
    .destructive(false)
    .idempotent(true)
    .input::<SubtitleGetInput>()
    .output::<SubtitleGetOutput>()
    .failures::<SubtitleGetFailure>()
    .run(|input, call| async move {
        call.context().guard_shadow_mode("subtitle.get")?;
        match call.context().subtitle_get(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let subtitle_sync = Capability::new(
        "subtitle.sync",
        "Align a subtitle track to the media file using cue matching or audio FFT synchronization.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_WRITE)
    .destructive(true)
    .idempotent(true)
    .input::<SubtitleSyncInput>()
    .output::<SubtitleSyncOutput>()
    .failures::<SubtitleSyncFailure>()
    .run(|input, call| async move {
        call.context().guard_shadow_mode("subtitle.sync")?;
        match call.context().subtitle_sync(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let subtitle_check = Capability::new(
        "subtitle.check",
        "Verify a subtitle track's script share, encoding, and timing against the subtitle guard.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_READ)
    .read_only()
    .input::<SubtitleCheckInput>()
    .output::<SubtitleCheckOutput>()
    .failures::<SubtitleCheckFailure>()
    .run(|input, call| async move {
        match call.context().subtitle_check(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let profile_list = Capability::new(
        "profile.list",
        "List configured quality profiles, cutoffs, custom format score thresholds, and wanted subtitle languages.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_READ)
    .read_only()
    .output::<ProfileListOutput>()
    .failures::<ProfileListFailure>()
    .run(|(), call| async move {
        match call.context().profile_list().await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let profile_set = Capability::new(
        "profile.set",
        "Create or replace a quality profile and its wanted subtitle language configuration.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_ADMIN)
    .destructive(true)
    .idempotent(true)
    .input::<ProfileSetInput>()
    .output::<ProfileSetOutput>()
    .failures::<ProfileSetFailure>()
    .run(|input, call| async move {
        match call.context().profile_set(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let policy_list = Capability::new(
        "policy.list",
        "List configured Rego scoring and lifecycle policy packs.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_READ)
    .read_only()
    .output::<PolicyListOutput>()
    .failures::<PolicyListFailure>()
    .run(|(), call| async move {
        match call.context().policy_list().await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let policy_set = Capability::new(
        "policy.set",
        "Create or replace a Rego scoring or lifecycle policy pack.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_ADMIN)
    .destructive(true)
    .idempotent(true)
    .input::<PolicySetInput>()
    .output::<PolicySetOutput>()
    .failures::<PolicySetFailure>()
    .run(|input, call| async move {
        match call.context().policy_set(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let health_get = Capability::new(
        "health.get",
        "Report current daemon health and any active component issues with their causes.",
    )
    .audience(PUBLIC_TARGETS)
    .access("public")
    .read_only()
    .output::<HealthGetOutput>()
    .failures::<HealthGetFailure>()
    .run(|(), call| async move {
        match call.context().health_get().await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let migrate_import = Capability::new(
        "migrate.import",
        "Import library state, profiles, Rego-compiled custom formats, indexers, history, and blocklists from Radarr, Sonarr, Prowlarr, and Bazarr with zero-loss count verification.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_ADMIN)
    .destructive(false)
    .idempotent(true)
    .input::<MigrateImportInput>()
    .output::<MigrateImportOutput>()
    .failures::<MigrateImportFailure>()
    .run(|input, call| async move { call.context().migrate_import(input).await });

    let shadow_diff = Capability::new(
        "shadow.diff",
        "Inspect shadow-mode evaluation runs and recorded decision divergences between rustarrr and legacy apps.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_READ)
    .read_only()
    .input::<ShadowDiffInput>()
    .output::<ShadowDiffOutput>()
    .failures::<ShadowDiffFailure>()
    .run(|input, call| async move {
        match call.context().shadow_diff(input).await {
            Ok(output) => Ok(output),
            Err(failure) => fail(failure),
        }
    });

    let daemon_serve = Capability::new(
        "daemon.serve",
        "Serve the HTTP, MCP, and optional Cap'n Proto surfaces until cancelled, closing open subscriptions cleanly on shutdown.",
    )
    .audience([TARGET_CLI])
    .access(SCOPE_ADMIN)
    .destructive(false)
    .idempotent(false)
    .finish_after_cancel()
    .input::<DaemonServeInput>()
    .output::<DaemonServeOutput>()
    .failures::<DaemonServeFailure>()
    .run(|input, call| async move {
        run_daemon_serve(
            call.application(),
            call.context_arc(),
            input,
            call.cancel_token().clone(),
        )
        .await
    });

    let daemon_mcp = Capability::new(
        "daemon.mcp",
        "Serve the MCP target over standard input and standard output until standard input closes.",
    )
    .audience([TARGET_CLI])
    .access(SCOPE_ADMIN)
    .destructive(false)
    .idempotent(false)
    .failures::<DaemonMcpFailure>()
    .run(|(), call| async move {
        run_mcp_stdio(call.application(), call.context_arc()).await;
        Ok(())
    });

    let release_grabbed = Event::new(
        "release.grabbed",
        "Emitted when a release is sent to a download client along with its Rego score breakdown.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_READ)
    .input::<TitleEventFilter>()
    .payload::<ReleaseGrabbedPayload>()
    .subscribe(|filter, sub| {
        subscribe_filtered(
            sub.context().bus(),
            sub.cursor(),
            sub.max_age_ms(),
            move |event| match event {
                DomainEvent::ReleaseGrabbed(payload)
                    if filter
                        .title_id
                        .as_deref()
                        .is_none_or(|id| payload.title_id == id) =>
                {
                    Some(payload.clone())
                }
                _ => None,
            },
        )
    });

    let download_progressed = Event::new(
        "download.progressed",
        "Emitted when a download's state or transfer progress changes.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_READ)
    .input::<DownloadEventFilter>()
    .payload::<DownloadProgressedPayload>()
    .subscribe(|filter, sub| {
        subscribe_filtered(
            sub.context().bus(),
            sub.cursor(),
            sub.max_age_ms(),
            move |event| match event {
                DomainEvent::DownloadProgressed(payload)
                    if filter
                        .download_id
                        .as_deref()
                        .is_none_or(|id| payload.download_id == id)
                        && filter
                            .title_id
                            .as_deref()
                            .is_none_or(|id| payload.title_id.as_deref() == Some(id)) =>
                {
                    Some(payload.clone())
                }
                _ => None,
            },
        )
    });

    let download_completed = Event::new(
        "download.completed",
        "Emitted when a download finishes and its files are ready for staged import.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_READ)
    .input::<DownloadEventFilter>()
    .payload::<DownloadCompletedPayload>()
    .subscribe(|filter, sub| {
        subscribe_filtered(
            sub.context().bus(),
            sub.cursor(),
            sub.max_age_ms(),
            move |event| match event {
                DomainEvent::DownloadCompleted(payload)
                    if filter
                        .download_id
                        .as_deref()
                        .is_none_or(|id| payload.download_id == id)
                        && filter
                            .title_id
                            .as_deref()
                            .is_none_or(|id| payload.title_id.as_deref() == Some(id)) =>
                {
                    Some(payload.clone())
                }
                _ => None,
            },
        )
    });

    let download_failed = Event::new(
        "download.failed",
        "Emitted when a download fails, is cancelled, or falls back from Real-Debrid to BitTorrent.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_READ)
    .input::<DownloadEventFilter>()
    .payload::<DownloadFailedPayload>()
    .subscribe(|filter, sub| {
        subscribe_filtered(
            sub.context().bus(),
            sub.cursor(),
            sub.max_age_ms(),
            move |event| match event {
                DomainEvent::DownloadFailed(payload)
                    if filter
                        .download_id
                        .as_deref()
                        .is_none_or(|id| payload.download_id == id)
                        && filter
                            .title_id
                            .as_deref()
                            .is_none_or(|id| payload.title_id.as_deref() == Some(id)) =>
                {
                    Some(payload.clone())
                }
                _ => None,
            },
        )
    });

    let library_imported = Event::new(
        "library.imported",
        "Emitted when a media file passes verification and is committed into the library.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_READ)
    .input::<TitleEventFilter>()
    .payload::<LibraryImportedPayload>()
    .subscribe(|filter, sub| {
        subscribe_filtered(
            sub.context().bus(),
            sub.cursor(),
            sub.max_age_ms(),
            move |event| match event {
                DomainEvent::LibraryImported(payload)
                    if filter
                        .title_id
                        .as_deref()
                        .is_none_or(|id| payload.title_id == id) =>
                {
                    Some(payload.clone())
                }
                _ => None,
            },
        )
    });

    let library_ready = Event::new(
        "library.ready",
        "Emitted when a newly imported media file's required subtitles pass the subtitle guard.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_READ)
    .input::<TitleEventFilter>()
    .payload::<LibraryReadyPayload>()
    .subscribe(|filter, sub| {
        subscribe_filtered(
            sub.context().bus(),
            sub.cursor(),
            sub.max_age_ms(),
            move |event| match event {
                DomainEvent::LibraryReady(payload)
                    if filter
                        .title_id
                        .as_deref()
                        .is_none_or(|id| payload.title_id == id) =>
                {
                    Some(payload.clone())
                }
                _ => None,
            },
        )
    });

    let episode_aired = Event::new(
        "episode.aired",
        "Emitted when a monitored episode airs and automatic release search begins.",
    )
    .audience(PUBLIC_TARGETS)
    .access(SCOPE_MEDIA_READ)
    .input::<TitleEventFilter>()
    .payload::<EpisodeAiredPayload>()
    .subscribe(|filter, sub| {
        subscribe_filtered(
            sub.context().bus(),
            sub.cursor(),
            sub.max_age_ms(),
            move |event| match event {
                DomainEvent::EpisodeAired(payload)
                    if filter
                        .title_id
                        .as_deref()
                        .is_none_or(|id| payload.title_id == id) =>
                {
                    Some(payload.clone())
                }
                _ => None,
            },
        )
    });

    let health_changed = Event::new(
        "health.changed",
        "Emitted when a daemon health check changes state or severity.",
    )
    .audience(PUBLIC_TARGETS)
    .access("public")
    .input::<HealthChangedFilter>()
    .payload::<HealthChangedPayload>()
    .subscribe(|filter, sub| {
        subscribe_filtered(
            sub.context().bus(),
            sub.cursor(),
            sub.max_age_ms(),
            move |event| match event {
                DomainEvent::HealthChanged(payload)
                    if filter
                        .component
                        .as_deref()
                        .is_none_or(|comp| payload.issue.component == comp) =>
                {
                    Some(payload.clone())
                }
                _ => None,
            },
        )
    });

    let aliases = CliAliases::new()
        .alias("serve", &daemon_serve)
        .alias("mcp", &daemon_mcp)
        .alias("health", &health_get)
        .alias("status", &library_status)
        .alias_arguments("find", &title_find, ["query"]);

    App::<AppContext>::new()
        .title("rustarrr")
        .description("Headless media automation daemon managing titles, library, indexers, downloads, subtitles, policies, and streams.")
        .scopes([SCOPE_MEDIA_READ, SCOPE_MEDIA_WRITE, SCOPE_ADMIN])
        .scope(SCOPE_MEDIA_READ, |ctx: &AppContext| ctx.auth().require_scope(SCOPE_MEDIA_READ))
        .scope(SCOPE_MEDIA_WRITE, |ctx: &AppContext| ctx.auth().require_scope(SCOPE_MEDIA_WRITE))
        .scope(SCOPE_ADMIN, |ctx: &AppContext| ctx.auth().require_scope(SCOPE_ADMIN))
        .target_with(
            TARGET_CLI,
            Target {
                surfaces: vec!["cli".to_owned()],
                description: Some("Local operator command line and daemon launchers.".to_owned()),
                options: None,
            },
        )
        .target_with(
            TARGET_MCP,
            Target {
                surfaces: vec!["mcp".to_owned()],
                description: Some("AI agents and MCP clients.".to_owned()),
                options: Some(json!({ "mcp": { "skills": ["rustarrr"] } })),
            },
        )
        .target_with(
            TARGET_API,
            Target {
                surfaces: vec!["http".to_owned(), "capnp".to_owned(), "rust".to_owned()],
                description: Some("Headless HTTP, Cap'n Proto, and in-process Rust API clients.".to_owned()),
                options: None,
            },
        )
        .cli_aliases(TARGET_CLI, aliases)
        .skill(Skill::new("rustarrr").file("SKILL.md", SKILL_MD.to_vec()))
        .capability(maybe_forward_cap(title_find, &remote))
        .capability(maybe_forward_cap(title_get, &remote))
        .capability(maybe_forward_cap(library_add, &remote))
        .capability(maybe_forward_cap(library_list, &remote))
        .capability(maybe_forward_cap(library_status, &remote))
        .capability(maybe_forward_cap(library_remove, &remote))
        .capability(maybe_forward_cap(library_import, &remote))
        .capability(maybe_forward_cap(download_list, &remote))
        .capability(maybe_forward_cap(download_releases, &remote))
        .capability(maybe_forward_cap(download_grab, &remote))
        .capability(maybe_forward_cap(download_magnet, &remote))
        .capability(maybe_forward_cap(download_cancel, &remote))
        .capability(maybe_forward_cap(stream_find, &remote))
        .capability(maybe_forward_cap(indexer_add, &remote))
        .capability(maybe_forward_cap(indexer_list, &remote))
        .capability(maybe_forward_cap(indexer_test, &remote))
        .capability(maybe_forward_cap(indexer_search, &remote))
        .capability(maybe_forward_cap(subtitle_find, &remote))
        .capability(maybe_forward_cap(subtitle_get, &remote))
        .capability(maybe_forward_cap(subtitle_sync, &remote))
        .capability(maybe_forward_cap(subtitle_check, &remote))
        .capability(maybe_forward_cap(profile_list, &remote))
        .capability(maybe_forward_cap(profile_set, &remote))
        .capability(maybe_forward_cap(policy_list, &remote))
        .capability(maybe_forward_cap(policy_set, &remote))
        .capability(maybe_forward_cap(health_get, &remote))
        .capability(maybe_forward_cap(migrate_import, &remote))
        .capability(maybe_forward_cap(shadow_diff, &remote))
        .capability(daemon_serve)
        .capability(daemon_mcp)
        .event(maybe_forward_event(release_grabbed, &remote))
        .event(maybe_forward_event(download_progressed, &remote))
        .event(maybe_forward_event(download_completed, &remote))
        .event(maybe_forward_event(download_failed, &remote))
        .event(maybe_forward_event(library_imported, &remote))
        .event(maybe_forward_event(library_ready, &remote))
        .event(maybe_forward_event(episode_aired, &remote))
        .event(maybe_forward_event(health_changed, &remote))
        .build()
}

pub fn render_catalog() -> Result<String, Vec<String>> {
    Ok(build_app()?.render_catalog())
}
