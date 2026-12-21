# Agent instructions

Engineering and workflow rules for `rustarrr`. Product requirements and architectural decisions live in [PRD.md](PRD.md); executable work items live in Quadratique (`RARR`). Do not duplicate either here.

## Boundaries

- **Public-readiness:** This repository starts private and will be flipped public later. Never commit private infrastructure or personal data here (no private IP addresses, hostnames, tailnet names, device IDs, API keys, room names, personal library listings, or unredacted live logs). Private deployment manifests and secrets live outside this repository.
- **Clean-room license rule:** Never copy, translate, or adapt source code from GPL/AGPL projects (Sonarr, Radarr, Prowlarr, Bazarr, Scryer, HolyArrs, Cinephage, cellarr). Use running apps solely as black-box API oracles, fetch Cardigann YAML definitions as runtime data (never vendor them), and depend only on permissively licensed crates (`MIT`, `Apache-2.0`, `BSD`, `ISC`, `Zlib`, plus explicitly approved `surrealdb` BSL 1.1 and PRD-mandated weak file-level `MPL-2.0` for `mediaprobe`/`mp4parse` and `symphonia`).
- **Crate layering:** Pure domain, parser, policy (`regorus`), and subtitle-check crates depend on no network, filesystem, or database crates so unit, property, and oracle tests run in seconds. Extension boundaries (`Indexer`, `DownloadClient`, `SubtitleProvider`, `MetadataSource`, `MediaServer`) expose narrow, serializable DTOs with no SurrealDB types leaking across them.

## Toolchain

- Once scaffolded, `.prototools` pins Rust and `moon`, and `moon` runs every build, lint, test, and oracle task. Never install toolchains outside `proto`, and never set `CARGO_TARGET_DIR` or `--target-dir`.
- Build arm64 container images in CI, never on a developer workstation.
- Write repository scripts in Nushell (`.nu`) rather than bash.
- Put scratch files in `.tmp/` at the worktree root (git-ignored) and delete them when done.

## Catalog, storage & code discipline

- **AcidCat catalog is the contract** (`.agents/skills/acid-cat/SKILL.md`): update the catalog source first, keep capabilities and events on `acid-cat-core` 0.35+, verify deterministic catalog generation with `acid-cat check --strict`, and test every capability and event through `Session` plus its CLI, MCP (`checkMcpSkills`), HTTP, and Cap'n Proto clients. One-sentence descriptions, explicit audiences, truthful hints (`readOnly`, `destructive`, `idempotent`), failures as tagged data (`_tag`).
- **SurrealDB 4.1 conventions** (`.agents/skills/surrealql/SKILL.md`, `surrealql-performance`, `surrealql-functions`, `surrealdb-docs`): define `SCHEMAFULL` core tables, express lineage with `RELATE` edges, commit durable state and `event_log` atomically before `LIVE SELECT` fanout, and keep SurrealQL migrations forward-only and idempotent.
- **State machines** (`.agents/skills/model-with-state-machines/SKILL.md`): model download, import, subtitle-guard, backoff, and shadow-sync lifecycles as explicit state machines; reject scattered boolean/status flags.
- **Comments & simplicity:** Write a comment only for what code cannot express (protocol quirk, external API contract, safety invariant). Run `$no-comments` and `$razor` before review.
- **Hill-climbing** (`.agents/skills/hillclimb/SKILL.md`, `$benchmark-checklist`, `$show-me-your-work`): for parser parity, decision parity, and memory/I/O targets, freeze the measurement harness first, test one mechanism hypothesis at a time, and keep only changes that move the metric without regressing checks.
- **Testing** (`.agents/skills/testing/SKILL.md`, `$tdd`): one owner per Promise at the cheapest public seam, `proptest`/fuzzing for parsers and state machines, real oracle fixtures with provenance, zero sleeps/retries or worthless tests.

## Branches, PRs & review

- **Never work directly on `main`.** Keep the main checkout (`/home/heb/GitHub/rustarrr`) clean; every task runs in its own worktree under `.worktrees/<branch>` from an up-to-date `main`.
- **One Quadratique issue = one branch and one GitHub PR against `main`** (`$implement`, `$pr`, `$integrate`). Dependent layered work shares one worktree in a `gh stack` chain where each layer targets the branch below it (`$gh-stack`). Never open a PR to `main` carrying commits of another open PR.
- **Commits, PRs & autonomous delivery:** End commits and PR bodies with `Refs: RARR-<n>`. Delivery and outcomes are owned end-to-end by the orchestrator with no human PR review or `Awaiting-QA` gate: once cross-provider `$code-review` (or `$doc-review`), `$razor`, and local verification are green, reconcile and squash-merge through `$integrate` autonomously.
- **Review:** Run read-only `$code-review` (or `$doc-review` for docs-only PRs) with a cross-provider reviewer per global `~/.agents/AGENTS.md` (`implementation provider != review provider`; never fall back to the implementation provider). The orchestrator judges every finding, fixes real issues, verifies outcomes on real surfaces, and owns the merge.

## Skills

Skills live in [`.agents/skills`](.agents/skills) (symlinked from `.claude/skills`). Key skills: `$quadratique`, `$implement`, `$code-review`, `$doc-review`, `$pr`, `$gh-stack`, `$integrate`, `$hillclimb`, `$acid-cat`, `$surrealql`, `$model-with-state-machines`, `$testing`, `$tdd`, `$verify-live`, `$no-comments`, `$razor`, `$unslop`.

We use Quadratique for issues: every task is an issue there. Use the `quadratique` skill (`.agents/skills/quadratique/SKILL.md`) for anything about tasks.
