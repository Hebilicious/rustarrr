# Execution

At the task level, Moon owns test commands, inputs, affected selection, dependencies, caching, and scheduling. Workspace crates inherit the shared Rust `candidate` tasks (`check`, `test`, `lint`, `fmt`) from `.moon/tasks/rust.yml`, using crate-scoped globs (`@globs(sources)`, `@globs(tests)`) plus `deps: [{ target: "^:check", cacheStrategy: "hash" }]` and per-crate `moon.yml` `dependsOn` for upstream cache invalidation (Cargo compiles whole crates rather than per-file JS/TS import closures, and Moon's Rust toolchain hashes direct Cargo dependencies without hashing `Cargo.lock`). Inspect the configuration and use the narrowest relevant target. Green means the requested evidence passes once or Moon reuses a valid identical-input result; missing, skipped, retried-within-a-test, or ambiguous evidence is not green. A check `$integrate` reruns is a new run of the same command, and its own green counts.

## Moon ownership

- Tag every retained proof required during affected integration as `candidate`. For runners with per-file module graphs (such as JS/TS), an evidence task's inputs are the import closure of the files its runner loads first, plus every file a proof reads by a computed path; generate that closure with a tool rather than writing it by hand, and fail a check on a stale closure and on a Candidate evidence task with hand-written inputs. For Cargo crates, `@globs(sources)` and `@globs(tests)` plus `deps: [{ target: "^:check", cacheStrategy: "hash" }]` and any computed fixture paths are the exact crate closure. Keep a build or dependency output the task reads, which no closure holds, as an input beside it, and its producer as a dependency. Moon fingerprints resolved commands and dependencies and includes owning configuration files itself.
- A task that verifies this machine's state rather than the change is not a Candidate task: no merge gate runs it, since no candidate can change what it reads. It takes a fingerprint of that state as an environment input, so it reruns only when the state or its own inputs change, and it refuses to run without the fingerprint, so its cache never stands for other state. Its Moon task sets `runInCI: false`, as the repository's machine-bound tasks do.
- Tag only Probe or diagnostic entry points as `development`. They are not Candidate dependencies or dependents; focus a retained proof through its `candidate` target.
- Publication-only targets have no `candidate` tag and run in Release Verification after the merge, not in the merge gate. Visual baselines are Publication-only.
- Every visual baseline renders with one pinned font configuration in place of the host's, so a baseline does not depend on the machine that captured it. A baseline that differs only in glyph edges points at that configuration, never at a re-capture.
- Each visual baseline render surface has one `visual-baseline` Moon owner and its own artifact directory. When adding a spec, add it to its surface owner's configuration and its input closure's entries, and inspect the file-to-task mapping without executing tests; preserve separate results and diagnostics inside the report when another spec fails.
- A root `verify` task, once the repository has one, includes Candidate owners through named `project:#candidate` dependencies. When a project gains its first Candidate target, add that project selector and inspect the resolved graph to confirm its targets are included. New Candidate tasks in an existing selected project join automatically. Perform this read-only graph check during ownership changes; it is not a retained topology test.

When adding or changing a Candidate target, inspect selection without executing it. Feed representative paths from every applicable input class to `moon query affected stdin --upstream deep` and inspect the returned tasks and reasons; use `moon task <project>:<task> --json` to confirm Candidate tags and effective inputs. For evidence, also feed an unrelated Domain path and require that target to remain unselected; cross-cutting gates may select every Domain. For example:

```sh
printf '%s\n' '<a file of the domain>' | moon query affected stdin --upstream deep
```

Moon tags and inputs select tasks; a runner's own filter selects a proof. Reserve Candidate execution for actual verification, as [Lifecycle](#lifecycle) describes.

## Test topology standard

- Seam boundaries are structural. Headless tests use a configuration without user-interface framework plugins or UI scanning; component evidence uses a dedicated configuration; generic headless targets select no component, browser or visual evidence, and a generated proof too slow for the focused loop has a target of its own.
- Component evidence runs a real browser and depends on no application server, port lease, or built bundle. Headless targets exclude its selection explicitly.
- A whole-browser suite takes a `mutex` only for a named exclusive runtime resource it shares with another suite; suites that share nothing run side by side.
- An input closure's entries are what its runner selects: the configuration's include list narrowed by the task's path filters, less its exclusions. The closure follows runtime imports only, so a type-only import selects nothing.
- No cached task hashes a lockfile except the dependency audit, whose subject is the lockfile. A lockfile edit would otherwise discard every cached result on any dependency change. Moon's toolchain fingerprint of direct package integrities is the dependency input; a lint check fails when a cached task hashes the lockfile again.
- A test depends on a build, generator, type check, or other task only when it consumes that task's output or requires a real ordering constraint. Fingerprint consumed artifacts through producer outputs instead of the producer's complete source closure.
- Independent test targets remain parallel. Reserve a mutex for a named exclusive runtime resource; a common mutex or dependency chain across unrelated headless targets is global serialization.
- Enforcement lives in explicit ownership and Standards review. Repository-topology scanners and test-text policies are not retained evidence or Candidate preflights; the lockfile-input check runs only in the lint task.

## Lifecycle

- **Development Verification:** the checks `$implement`'s Working state budgets:
  the focused selection and type check of what changed while authoring, and
  the format, lint and type-check runs it names once before Review. It is fast
  feedback, not proof the candidate is mergeable. For a rendered or interactive
  surface it includes one real-browser pass, which is also the review handoff.
  For task-input, dependency, and cache-metadata changes, use graph/hash
  inspection and the smallest existing probe. Full Release during authoring runs
  only on an explicit owner request, or on a `Release-fix` branch, which runs it
  on a reviewed head until green before integrating.
- **Candidate Verification:** the whole Candidate set, every `candidate` task,
  for the final committed implementation candidate. It is the merge gate, and it
  runs in [`$integrate`'s Verify step](../../integrate/SKILL.md#steps). This
  This repository starts private (local verification in `$integrate` is the
  merge gate while private; once public, GitHub Actions CI is also required).
  Once Moon owns evidence, only what the change reaches runs.
- **Documentation:** documentation and agent-instruction changes take no
  verification. They take cross-provider `$doc-review`, then integrate directly
  with `$integrate`, which skips its Verify step for them.
- **Release Verification:** after an Implementation merge, complete
  verification and the Publication-only gates of the published commit, with
  normal caching. The repository has no release yet; once it has, `$integrate`'s Release
  step runs it, and when it is red, the task continues in `$implement`'s
  `Release-fix`. Documentation integration does not run it.

A red run is the verdict. Correct the cause and rerun `$integrate`. A failure that the candidate does not control is a defect in that proof: fix it under [the Waiting rule](../SKILL.md#waiting), as [problems a task finds](../../implement/SKILL.md#problems-a-task-finds) describes.

Finalize scoped edits, formatting, reconciliation, and commit structure before Candidate Verification; `$integrate` publishes exactly the tree it verified. Correct required Candidate or Release failures within the authorized scope, including necessary dependency repairs. Existing focused evidence remains valid when its inputs are unchanged.

A selection query establishes task reachability; inspect hashes and restored outputs separately to establish cache validity. Diagnose unexpected execution through that evidence while preserving every required Release gate.

## Artifact boundary

Put disposable output under `.tmp/`.

## Performance

Every test and hook deadline is a hang guard under [the Waiting rule](../SKILL.md#waiting), never a pace; timing is diagnostic. Fix lifecycle or ownership problems instead of masking them with sleeps, in-test retries, or disabled caching. Release acquired resources deterministically.
