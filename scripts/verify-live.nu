#!/usr/bin/env nu

def main [
    --phases: string = "all"           # Comma-separated: import,parity,shadow,indexers,meta,sandbox or all
    --keep-sandbox                     # Retain .tmp/verify-live-* directory after completion
    --live-torrent                     # Download a public-domain .torrent (Big Buck Bunny) for bounded librqbit check
    --torrent-path: string = ""        # Optional local .torrent file or magnet URI for sandbox librqbit check
    --skip-build                       # Reuse existing target/debug binaries without rebuilding
] {
    let all_phases = ["import", "parity", "shadow", "indexers", "meta", "sandbox"]
    let selected = if $phases == "all" {
        $all_phases
    } else {
        $phases | split row "," | each {|p| $p | str trim } | where {|p| $p != "" }
    }

    if ($selected | length) == 0 {
        error make { msg: "no phases selected" }
    }
    let unknown = ($selected | where {|p| not ($p in $all_phases) })
    if ($unknown | length) > 0 {
        error make { msg: $"unknown verification phase\(s\): ($unknown | str join ', ')" }
    }

    mkdir .tmp
    let sandbox = (^mktemp -d -p .tmp verify-live-XXXXXX | str trim)

    if not $skip_build {
        with-env { CARGO_BUILD_JOBS: "2" } {
            ^moon run --concurrency 1 rustarrr-oracle:build rustarrr-app:build-verify
        }
    }

    let rustarrr_bin = "./target/debug/rustarrr"
    let oracle_bin = "./target/debug/rustarrr-oracle"
    let helper_bin = "./target/debug/examples/live_verify"

    let has_arr = (
        ("RADARR_URL" in $env) and ("RADARR_API_KEY" in $env)
        and ("SONARR_URL" in $env) and ("SONARR_API_KEY" in $env)
        and ("PROWLARR_URL" in $env) and ("PROWLARR_API_KEY" in $env)
    )
    let has_bazarr = ("BAZARR_URL" in $env) and ("BAZARR_API_KEY" in $env)

    mut results = []
    let import_db = $"($sandbox)/import-db"

    if "import" in $selected {
        let res = if not $has_arr {
            { phase: "import", status: "fail", detail: "missing RADARR_*/SONARR_*/PROWLARR_* env vars" }
        } else {
            try { run-import-phase $rustarrr_bin $import_db $has_bazarr } catch {|err| { phase: "import", status: "fail", detail: (sanitize-error $err.msg) } }
        }
        $results = ($results | append $res)
    }

    if "parity" in $selected {
        let res = if not $has_arr {
            { phase: "parity", status: "fail", detail: "missing RADARR_*/SONARR_*/PROWLARR_* env vars" }
        } else {
            try {
                if not ($import_db | path exists) {
                    let _ = (run-import-phase $rustarrr_bin $import_db $has_bazarr)
                }
                run-parity-phase $oracle_bin $helper_bin $sandbox $import_db
            } catch {|err| { phase: "parity", status: "fail", detail: (sanitize-error $err.msg) } }
        }
        $results = ($results | append $res)
    }

    if "shadow" in $selected {
        let res = if not $has_arr {
            { phase: "shadow", status: "fail", detail: "missing RADARR_*/SONARR_*/PROWLARR_* env vars" }
        } else {
            try {
                if not ($import_db | path exists) {
                    let _ = (run-import-phase $rustarrr_bin $import_db $has_bazarr)
                }
                run-shadow-phase $rustarrr_bin $helper_bin $import_db
            } catch {|err| { phase: "shadow", status: "fail", detail: (sanitize-error $err.msg) } }
        }
        $results = ($results | append $res)
    }

    if "indexers" in $selected {
        let res = try { run-indexers-phase $rustarrr_bin $sandbox } catch {|err| { phase: "indexers", status: "fail", detail: (sanitize-error $err.msg) } }
        $results = ($results | append $res)
    }

    if "meta" in $selected {
        let res = try { run-meta-phase $rustarrr_bin $sandbox } catch {|err| { phase: "meta", status: "fail", detail: (sanitize-error $err.msg) } }
        $results = ($results | append $res)
    }

    if "sandbox" in $selected {
        let res = try { run-sandbox-phase $helper_bin $sandbox $live_torrent $torrent_path } catch {|err| { phase: "sandbox", status: "fail", detail: (sanitize-error $err.msg) } }
        $results = ($results | append $res)
    }

    if not $keep_sandbox {
        rm -rf $sandbox
    }

    let failed = ($results | where status == "fail" | length)
    let passed = ($results | where status == "pass" | length)

    let summary = {
        passed: $passed,
        failed: $failed,
        allPassed: ($failed == 0 and $passed == ($selected | length)),
        phases: $results,
    }
    print ($summary | to json -i 2)

    if $failed > 0 or $passed != ($selected | length) {
        exit 1
    }
}

def isolated-env [db_path: string, extra: record = {}] {
    let cleared = (
        $env
        | columns
        | where {|k| $k | str starts-with "RUSTARRR_" }
        | reduce -f {} {|k, acc| $acc | upsert $k "" }
    )
    $cleared
    | merge {
        RUSTARRR_DB_PATH: $db_path,
        RUSTARRR_SHADOW_MODE: "false",
    }
    | merge $extra
}

def run-json [bin: string, args: list<string>] {
    let res = (^$bin ...$args | complete)
    if $res.exit_code != 0 {
        error make { msg: (sanitize-error $"command failed \(exit ($res.exit_code)\): ($res.stderr | str trim)") }
    }
    $res.stdout | from json
}

def sanitize-error [raw: string] {
    mut text = $raw
    for key in [
        "RADARR_URL", "RADARR_API_KEY",
        "SONARR_URL", "SONARR_API_KEY",
        "PROWLARR_URL", "PROWLARR_API_KEY",
        "BAZARR_URL", "BAZARR_API_KEY",
        "REAL_DEBRID_API_TOKEN", "RUSTARRR_TOKEN", "RUSTARRR_API_TOKEN",
    ] {
        if $key in $env {
            let val = ($env | get $key | into string | str trim)
            if ($val | str length) > 0 {
                $text = ($text | str replace -a $val "[REDACTED]")
                let host = (try { $val | url parse | get host? | default "" } catch { "" })
                if ($host | str length) > 0 {
                    $text = ($text | str replace -a $host "[REDACTED_HOST]")
                }
            }
        }
    }
    $text
}

def run-import-phase [rustarrr_bin: string, import_db: string, has_bazarr: bool] {
    rm -rf $import_db
    with-env (isolated-env $import_db { RUSTARRR_SHADOW_MODE: "true" }) {
        let dry = (run-json $rustarrr_bin ["call", "migrate.import", '{"dryRun":true}'])
        let durable = (run-json $rustarrr_bin ["call", "migrate.import", '{"dryRun":false}'])
        let health = (run-json $rustarrr_bin ["health"])
        let profiles = (run-json $rustarrr_bin ["profile", "list"] | get items)
        let guard = (^$rustarrr_bin call library.remove '{"titleId":"nonexistent"}' | complete)

        let cutoffs_ok = (($profiles | length) > 0) and ($profiles | any {|p| $p.cutoff != "web_dl_1080p" })
        let shadow_blocked = ($guard.exit_code != 0) and ($guard.stderr | str contains "RUSTARRR_SHADOW_MODE=true")
        let ok = (
            $dry.zeroLoss
            and $durable.zeroLoss
            and (($durable.discrepancies | length) == 0)
            and $health.healthy
            and $cutoffs_ok
            and $shadow_blocked
        )
        {
            phase: "import",
            status: (if $ok { "pass" } else { "fail" }),
            detail: {
                bazarrIncluded: $has_bazarr,
                dryRunZeroLoss: $dry.zeroLoss,
                durableZeroLoss: $durable.zeroLoss,
                movies: $durable.movies.persisted,
                series: $durable.series.persisted,
                seasons: $durable.seasons.persisted,
                episodes: $durable.episodes.persisted,
                mediaFiles: $durable.mediaFiles.persisted,
                subtitles: $durable.subtitles.persisted,
                indexers: $durable.indexers.persisted,
                profiles: $durable.profiles.persisted,
                customFormats: $durable.customFormats.persisted,
                rulePacks: $durable.rulePacks.persisted,
                historyEntries: $durable.historyEntries.persisted,
                blocklistEntries: $durable.blocklistEntries.persisted,
                postImportHealthy: $health.healthy,
                importedProfileCutoffsPreserved: $cutoffs_ok,
                shadowMutationGuardBlocked: $shadow_blocked,
            }
        }
    }
}

def run-parity-phase [oracle_bin: string, helper_bin: string, sandbox: string, import_db: string] {
    let oracle_dir = $"($sandbox)/oracle-fixtures"
    let collected = (^$oracle_bin collect --out $oracle_dir | complete)
    if $collected.exit_code != 0 {
        error make { msg: (sanitize-error $"oracle collect failed: ($collected.stderr | str trim)") }
    }
    let diff_json = (run-json $oracle_bin ["diff", "--fixtures", $oracle_dir, "--json"])

    let r_hdr = { "X-Api-Key": $env.RADARR_API_KEY }
    let s_hdr = { "X-Api-Key": $env.SONARR_API_KEY }
    let r_base = ($env.RADARR_URL | str trim --right --char '/')
    let s_base = ($env.SONARR_URL | str trim --right --char '/')

    let movies = (http get -H $r_hdr $"($r_base)/api/v3/movie" | shuffle | first 2)
    mut radarr_batches = []
    for m in $movies {
        let rels = (http get -H $r_hdr $"($r_base)/api/v3/release?movieId=($m.id)")
        let existing = if ($m.hasFile? | default false) and ($m.movieFile? != null) {
            let mf = $m.movieFile
            {
                qualityName: ($mf.quality.quality.name? | default "Unknown"),
                cfScore: ($mf.customFormatScore? | default 0),
                proper: (($mf.quality.revision.version? | default 1) > 1),
                repack: ($mf.quality.revision.isRepack? | default false),
                real: ($mf.quality.revision.real? | default 0),
            }
        } else {
            null
        }
        $radarr_batches = ($radarr_batches | append {
            qualityProfileId: $m.qualityProfileId,
            originalLanguage: ($m.originalLanguage.name? | default "English"),
            existing: $existing,
            releases: ($rels | each {|r| {
                title: $r.title,
                size: ($r.size? | default 0),
                quality: ($r.quality.quality.name? | default "Unknown"),
                customFormats: ($r.customFormats? | default [] | each {|c| $c.name? | default "" }),
                customFormatScore: ($r.customFormatScore? | default 0),
                rejections: ($r.rejections? | default []),
                approved: $r.approved,
            }})
        })
    }

    let series = (http get -H $s_hdr $"($s_base)/api/v3/series" | shuffle | first 2)
    mut sonarr_batches = []
    for s in $series {
        let eps = (http get -H $s_hdr $"($s_base)/api/v3/episode?seriesId=($s.id)" | where seasonNumber > 0)
        if ($eps | length) == 0 { continue }
        let target_eps = ($eps | where hasFile == true)
        let ep = if ($target_eps | length) > 0 { $target_eps | shuffle | first } else { $eps | first }
        let existing = if ($ep.hasFile? | default false) and (($ep.episodeFileId? | default 0) > 0) {
            let ef = (http get -H $s_hdr $"($s_base)/api/v3/episodefile/($ep.episodeFileId)")
            {
                qualityName: ($ef.quality.quality.name? | default "Unknown"),
                cfScore: ($ef.customFormatScore? | default 0),
                proper: (($ef.quality.revision.version? | default 1) > 1),
                repack: ($ef.quality.revision.isRepack? | default false),
                real: ($ef.quality.revision.real? | default 0),
            }
        } else {
            null
        }
        let rels = (http get -H $s_hdr $"($s_base)/api/v3/release?episodeId=($ep.id)")
        $sonarr_batches = ($sonarr_batches | append {
            seriesType: ($s.seriesType? | default "standard"),
            qualityProfileId: $s.qualityProfileId,
            originalLanguage: ($s.originalLanguage.name? | default "Japanese"),
            existing: $existing,
            releases: ($rels | each {|r| {
                title: $r.title,
                size: ($r.size? | default 0),
                quality: ($r.quality.quality.name? | default "Unknown"),
                customFormats: ($r.customFormats? | default [] | each {|c| $c.name? | default "" }),
                customFormatScore: ($r.customFormatScore? | default 0),
                rejections: ($r.rejections? | default []),
                approved: $r.approved,
            }})
        })
    }

    let rel_file = $"($sandbox)/live-releases.json"
    { radarr: $radarr_batches, sonarr: $sonarr_batches } | to json | save -f $rel_file
    let parity = (run-json $helper_bin ["release-parity", $rel_file, $import_db])

    let ok = (
        $parity.syntheticAiredGuard.unairedRejected
        and $parity.syntheticAiredGuard.airedAllowed
        and ($parity.radarr.total > 0)
        and ($parity.sonarr.total > 0)
        and ($parity.radarr.matchedTitleTotal > 0)
        and ($parity.sonarr.matchedTitleTotal > 0)
        and ($parity.radarr.approvalDomainTotal > 0)
        and ($parity.sonarr.approvalDomainTotal > 0)
        and ($parity.radarr.cfPct >= 95.0)
        and ($parity.sonarr.cfPct >= 90.0)
        and ($parity.radarr.effectivePolicyRejectionPct >= 90.0)
        and ($parity.sonarr.effectivePolicyRejectionPct >= 85.0)
        and ($parity.radarr.approvalParityPct >= 90.0)
        and ($parity.sonarr.approvalParityPct >= 85.0)
    )
    {
        phase: "parity",
        status: (if $ok { "pass" } else { "fail" }),
        detail: {
            oracleTotalCases: $diff_json.total_cases,
            oracleExactMatchPct: $diff_json.parity_pct,
            oracleIntentionalDeviationCases: $diff_json.intentional_deviation_cases,
            oracleEffectiveParityPct: $diff_json.effective_parity_pct,
            radarrReleases: $parity.radarr.total,
            radarrMatchedTitleReleases: $parity.radarr.matchedTitleTotal,
            radarrCfPct: $parity.radarr.cfPct,
            radarrScorePct: $parity.radarr.scorePct,
            radarrPolicyRejectionPct: $parity.radarr.policyRejectionPct,
            radarrIntentionalHonestSourceRejections: $parity.radarr.intentionalHonestSourceRejections,
            radarrEffectivePolicyRejectionPct: $parity.radarr.effectivePolicyRejectionPct,
            radarrApprovalDomainReleases: $parity.radarr.approvalDomainTotal,
            radarrApprovalParityPct: $parity.radarr.approvalParityPct,
            sonarrReleases: $parity.sonarr.total,
            sonarrMatchedTitleReleases: $parity.sonarr.matchedTitleTotal,
            sonarrCfPct: $parity.sonarr.cfPct,
            sonarrScorePct: $parity.sonarr.scorePct,
            sonarrPolicyRejectionPct: $parity.sonarr.policyRejectionPct,
            sonarrIntentionalHonestSourceRejections: $parity.sonarr.intentionalHonestSourceRejections,
            sonarrEffectivePolicyRejectionPct: $parity.sonarr.effectivePolicyRejectionPct,
            sonarrApprovalDomainReleases: $parity.sonarr.approvalDomainTotal,
            sonarrApprovalParityPct: $parity.sonarr.approvalParityPct,
            syntheticAiredGuard: $parity.syntheticAiredGuard,
        }
    }
}

def run-shadow-phase [rustarrr_bin: string, helper_bin: string, import_db: string] {
    let live = (run-json $helper_bin ["shadow-live", $import_db])
    let diff = (with-env (isolated-env $import_db { RUSTARRR_SHADOW_MODE: "true" }) {
        run-json $rustarrr_bin ["call", "shadow.diff", ({ runId: $live.runId } | to json -r)]
    })
    let ok = (
        ($live.grabsIssued == 0)
        and ($live.feedIndexersOk > 0)
        and ($live.feedIndexersFailed == 0)
        and ($diff.totalRuns == 1)
        and ($diff.totalEvaluated == $live.totalEvaluated)
    )
    {
        phase: "shadow",
        status: (if $ok { "pass" } else { "fail" }),
        detail: {
            configuredTorznabIndexers: $live.configuredTorznabIndexers,
            feedIndexersOk: $live.feedIndexersOk,
            feedIndexersFailed: $live.feedIndexersFailed,
            grabsIssued: $live.grabsIssued,
            totalEvaluated: $live.totalEvaluated,
            totalMatches: $live.totalMatches,
            totalDivergences: $live.totalDivergences,
            totalIntentionalImprovements: $live.totalIntentionalImprovements,
            totalRegressions: $live.totalRegressions,
            byKind: $live.byKind,
            byImprovementReason: $live.byImprovementReason,
            shadowDiffPersistedRuns: $diff.totalRuns,
        }
    }
}

def run-indexers-phase [rustarrr_bin: string, sandbox: string] {
    let db = $"($sandbox)/idx-db"
    let cache = $"($sandbox)/cardigann-cache"
    let specs = [
        { name: "verify-knaben", def: "knaben", query: "Big Buck Bunny" },
        { name: "verify-subsplease", def: "subsplease", query: "One Piece" },
        { name: "verify-yts", def: "yts", query: "The Matrix" },
        { name: "verify-nyaasi", def: "nyaasi", query: "One Piece" },
        { name: "verify-tpb", def: "thepiratebay", query: "Big Buck Bunny" },
        { name: "verify-limetorrents", def: "limetorrents", query: "Big Buck Bunny" },
    ]
    let checks = (with-env (isolated-env $db { RUSTARRR_CARDIGANN_CACHE_DIR: $cache }) {
        $specs | each {|spec|
            let added = (^$rustarrr_bin call indexer.add ({ name: $spec.name, definition: $spec.def } | to json -r) | complete)
            if $added.exit_code != 0 {
                { definition: $spec.def, reachable: false, searchOk: false, hits: 0 }
            } else {
                let idx_id = ($added.stdout | from json | get indexer.indexerId)
                let tested = (^$rustarrr_bin call indexer.test ({ indexerId: $idx_id } | to json -r) | complete)
                let reachable = if $tested.exit_code == 0 { ($tested.stdout | from json | get reachable) } else { false }
                let searched = (^$rustarrr_bin call indexer.search ({ query: $spec.query, indexerIds: [$idx_id], limit: 5 } | to json -r) | complete)
                let search_ok = ($searched.exit_code == 0)
                let hits = if $search_ok { ($searched.stdout | from json | get items | length) } else { 0 }
                { definition: $spec.def, reachable: $reachable, searchOk: $search_ok, hits: $hits }
            }
        }
    })
    let ok = ($checks | all {|c| $c.reachable and $c.searchOk and ($c.hits > 0) })
    {
        phase: "indexers",
        status: (if $ok { "pass" } else { "fail" }),
        detail: $checks,
    }
}

def run-meta-phase [rustarrr_bin: string, sandbox: string] {
    let db = $"($sandbox)/meta-db"
    with-env (isolated-env $db { RUSTARRR_META_PROXY: "true" }) {
        let movie = (run-json $rustarrr_bin ["call", "title.find", '{"query":"The Matrix","kind":"movie","limit":5}'] | get items.0)
        let series = (run-json $rustarrr_bin ["call", "title.find", '{"query":"Severance","kind":"series","limit":5}'] | get items.0)
        let anime = (run-json $rustarrr_bin ["call", "title.find", '{"query":"Black Clover","kind":"anime","limit":5}'] | get items.0)

        let _ = (run-json $rustarrr_bin ["call", "library.add", ({ titleId: $movie.titleId, kind: "movie", name: $movie.name } | to json -r)])
        let _ = (run-json $rustarrr_bin ["call", "library.add", ({ titleId: $series.titleId, kind: "series", name: $series.name } | to json -r)])
        let _ = (run-json $rustarrr_bin ["call", "library.add", ({ titleId: $anime.titleId, kind: "anime", name: $anime.name } | to json -r)])

        let got_series = (run-json $rustarrr_bin ["call", "title.get", ({ titleId: $series.titleId } | to json -r)])
        let got_anime = (run-json $rustarrr_bin ["call", "title.get", ({ titleId: $anime.titleId } | to json -r)])

        let ok = (
            ($movie.titleId | str starts-with "tmdb:")
            and ($series.titleId | str starts-with "tvdb:")
            and ($anime.titleId | str starts-with "anilist:")
            and (($got_anime.externalIds.anilist? | default 0) > 0)
            and ((($got_anime.externalIds.tvdb? | default 0) > 0) or (($got_anime.externalIds.anidb? | default 0) > 0) or (($got_anime.externalIds.tmdb? | default 0) > 0))
            and (($got_series.episodes | length) > 0)
            and (($got_anime.episodes | length) > 0)
            and (($got_anime.airedEpisodeCount? | default 0) > 0)
        )
        {
            phase: "meta",
            status: (if $ok { "pass" } else { "fail" }),
            detail: {
                movieTitleId: $movie.titleId,
                seriesTitleId: $series.titleId,
                seriesEpisodes: ($got_series.episodes | length),
                animeTitleId: $anime.titleId,
                animeEpisodes: ($got_anime.episodes | length),
                animeAiredCount: ($got_anime.airedEpisodeCount? | default 0),
                animeExternalIds: $got_anime.externalIds,
            }
        }
    }
}

def run-sandbox-phase [helper_bin: string, sandbox: string, live_torrent: bool, torrent_path: string] {
    let media_dir = $"($sandbox)/media"
    let e2e_dir = $"($sandbox)/e2e"
    mkdir $media_dir

    "1\n00:00:01,000 --> 00:00:03,000\nHello world, this is the first dialogue line.\n\n2\n00:00:05,000 --> 00:00:07,000\nWelcome to the second full dialogue line.\n\n3\n00:00:09,000 --> 00:00:11,000\nTesting real container extraction and sync.\n" | save -f $"($media_dir)/en.srt"
    "1\n00:00:01,000 --> 00:00:03,000\nสวัสดีชาวโลก นี่คือบทสนทนาบรรทัดแรก\n\n2\n00:00:05,000 --> 00:00:07,000\nยินดีต้อนรับสู่บทสนทนาบรรทัดที่สอง\n\n3\n00:00:09,000 --> 00:00:11,000\nทดสอบการดึงซับไตเติลและการซิงค์เสียง\n" | save -f $"($media_dir)/th.srt"
    "1\n00:00:01,000 --> 00:00:03,000\nCeci est une piste forcee uniquement.\n" | save -f $"($media_dir)/fr_forced.srt"
    "1\n00:00:01,000 --> 00:00:03,000\nDies ist nur der Regiekommentar.\n" | save -f $"($media_dir)/de_commentary.srt"
    "1\n00:00:01,000 --> 00:00:03,000\nOpening Song Lyrics Only\n" | save -f $"($media_dir)/ja_signs.srt"

    let expr1 = "aevalsrc=exprs='if(between(t,1,3)+between(t,5,7)+between(t,9,11),0.6*sin(2*PI*440*t)+0.3*sin(2*PI*880*t),0)':s=48000:d=14"
    let expr2 = "aevalsrc=exprs='if(between(t,1,3)+between(t,5,7)+between(t,9,11),0.5*sin(2*PI*520*t),0)':s=48000:d=14"

    let mkv = $"($media_dir)/sandbox_multitrack.mkv"
    let mp4 = $"($media_dir)/sandbox_multitrack.mp4"

    ^ffmpeg -y -v error -f lavfi -i "testsrc2=size=640x360:rate=24:duration=14" -f lavfi -i $expr1 -f lavfi -i $expr2 -i $"($media_dir)/en.srt" -i $"($media_dir)/th.srt" -i $"($media_dir)/fr_forced.srt" -i $"($media_dir)/de_commentary.srt" -i $"($media_dir)/ja_signs.srt" -map 0:v -map 1:a -map 2:a -map 3:s -map 4:s -map 5:s -map 6:s -map 7:s -c:v libx264 -preset ultrafast -pix_fmt yuv420p -c:a aac -b:a 96k -c:s srt -metadata:s:a:0 language=eng -metadata:s:a:1 language=jpn -metadata:s:s:0 language=eng -metadata:s:s:0 "title=English Full" -metadata:s:s:1 language=tha -metadata:s:s:1 "title=Thai Full" -metadata:s:s:2 language=fra -metadata:s:s:2 "title=French Forced" -disposition:s:2 forced -metadata:s:s:3 language=deu -metadata:s:s:3 "title=Director Commentary" -metadata:s:s:4 language=jpn -metadata:s:s:4 "title=Signs & Songs" $mkv

    ^ffmpeg -y -v error -f lavfi -i "testsrc2=size=640x360:rate=24:duration=14" -f lavfi -i $expr1 -i $"($media_dir)/en.srt" -i $"($media_dir)/fr_forced.srt" -map 0:v -map 1:a -map 2:s -map 3:s -c:v libx264 -preset ultrafast -pix_fmt yuv420p -c:a aac -b:a 96k -c:s mov_text -metadata:s:a:0 language=eng -metadata:s:s:0 language=eng -metadata:s:s:0 "title=English Full" -metadata:s:s:1 language=fra -metadata:s:s:1 "title=French Forced" -disposition:s:1 forced $mp4

    let torrent_arg = if ($torrent_path | str length) > 0 {
        $torrent_path
    } else if $live_torrent {
        let fetched = $"($sandbox)/big-buck-bunny.torrent"
        ^curl -fsSL -o $fetched "https://webtorrent.io/torrents/big-buck-bunny.torrent"
        $fetched
    } else {
        "-"
    }

    let report = (with-env (isolated-env "" {}) {
        run-json $helper_bin ["e2e-sandbox", $e2e_dir, $mkv, $mp4, $torrent_arg]
    })
    let bt_ok = if $torrent_arg != "-" {
        $report.liveBitTorrent.transferredRealBytes
    } else {
        true
    }
    let rd_ok = if $report.realDebridReadOnly.checked {
        ($report.realDebridReadOnly.httpStatus == 200)
    } else {
        true
    }
    let ok = (
        $bt_ok
        and $rd_ok
        and $report.dmcaFallbackToBitTorrent
        and $report.playsCacheEviction
        and $report.shiftLeftNative.mediaprobeGroundTruthUpgrades
        and $report.shiftLeftNative.invalidPayloadMalwareRejectedNoReroute
        and $report.shiftLeftNative.invalidPayloadZeroVideoRejectedNoReroute
        and $report.shiftLeftNative.invalidPayloadBadPackRejectedNoReroute
        and $report.shiftLeftNative.dialectFreeNativeScoring
        and $report.shiftLeftNative.honestAnimeSourceHandling
        and $report.shiftLeftNative.outcomeClassifiedShadowDiffs
        and $report.shiftLeftNative.batchedEvaluationsPersisted
        and $report.shiftLeftNative.uhdAndAudioSubtitleSplit
        and $report.shiftLeftNative.schematicConfigAndSchema
        and $report.shiftLeftNative.packImportAndProviderIdTags
        and $report.shiftLeftNative.airedMonitorDeduped
        and ($report.mp4Probe.enExtractedCues > 0)
        and $report.mp4Probe.forcedFrSkipped
        and $report.embeddedTrackRules.enFullDialogueExtracted
        and $report.embeddedTrackRules.thFullDialogueExtracted
        and $report.embeddedTrackRules.forcedTrackSkipped
        and $report.embeddedTrackRules.commentaryTrackSkipped
        and $report.embeddedTrackRules.signsTrackSkipped
        and $report.embeddedTrackRules.imageCodecsRejected
        and $report.import.crc32Present
        and $report.import.jellyfinRefreshed
        and $report.import.jellyfinNaming
        and $report.subtitles.thaiScriptCheckPassed
        and $report.subtitles.windows874Repaired
        and $report.subtitles.englishDisguisedAsThaiRejected
        and $report.subtitles.cueSyncApplied
        and $report.subtitles.audioFftSyncApplied
        and $report.surfaces.cli
        and $report.surfaces.http
        and $report.surfaces.mcp
        and $report.surfaces.capnp
        and $report.surfaces.watchLibraryReady
        and $report.surfaces.restartCursorRecovery
        and $report.surfaces.healthGet
        and $report.fourPlaceDelete.passed
        and ($report.fourPlaceDelete.cancelledDownloads >= 1)
    )
    {
        phase: "sandbox",
        status: (if $ok { "pass" } else { "fail" }),
        detail: $report,
    }
}
