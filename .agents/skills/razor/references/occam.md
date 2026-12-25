# Occam

Entities are not multiplied beyond necessity. Read the full branch diff from
`merge-base` to `HEAD`, the user's request verbatim, and the issue's acceptance
criteria. Cut every unasked refactor, single-use wrapper, speculative
abstraction, test-only production hook, custom assertion engine, redundant test
across adjacent layers, and bandage piled on during review rounds.

Every added or broadened unit (every new file, helper, abstraction, branch,
hook, config entry, and test scenario) starts guilty. Only these keep-list
clauses justify keeping a unit:

- **Direct requirement.** Deleting it breaks something the human's request or
  the issue's acceptance criteria explicitly asks for.
- **Real invariant or boundary.** Deleting it re-opens a reachable defect, leaves
  an untrusted external boundary unvalidated, or breaks a contract that no
  existing check or upstream boundary already enforces.
- **Smallest falsifiable proof.** A test or assertion that fails on the base
  commit for the defect or new behavior, sits at the cheapest seam that observes
  it, and duplicates no other proof in the diff or the repository.
- **Mandated artifact.** A generated file, release note, fingerprint, manifest,
  or traced input that a repository check requires for the surviving changes.

When a keep clause is uncertain, the unit gets cut. "Thorough", "defensive",
"cleaner", and "already passes" are not keep clauses.

## Where excess hides

Check every changed file against these failure modes before granting `KEEP`:

1. **Unasked scope.** Cleanups, renames, formatting churn, or unrelated config
   and tooling edits that the request did not ask for and the fix does not need.
2. **Premature abstraction.** Wrappers, option bags, factories, registries, or
   helpers extracted for one caller or one real mode; fallback branches for
   states or callers that cannot exist.
3. **Production distortion for tests.** Hooks, listeners, exports, flags, or
   instrumentation added to production code solely so a test can observe what a
   public surface, existing boundary, or simpler seam already exposes.
4. **Overbuilt or redundant verification.** Custom test harnesses, mini
   simulators, or multi-dozen-line helpers where a direct assertion or an
   existing seam already falsifies the bug; multiple scenarios proving the same
   failure mode at adjacent layers without distinct production boundaries;
   duplicated fixture or mock setup pasted across sibling tests instead of one
   concise builder or table-driven cases.
5. **Review-fix accretion.** Code added during review rounds to patch around an
   overbuilt addition when deleting or simplifying the addition itself is
   smaller.
6. **Disproportionate mechanism.** Whole subsystems (extra network lookups,
   caches, state layers, or parallel code paths) added when a simpler mechanism
   satisfies the same invariants with far less code.
7. **Move-only churn.** Relocating untouched functions or blocks instead of
   editing in place, inflating the diff with moved lines; keep existing code
   where it lives and place new helpers beside their caller.

## Rules

- Mode: read-only audit. Read the diff and the files it touches. Do not edit
  files, commit, or run builds, lint, or tests.
- Start from `git diff --stat`: check whether the total line count fits the
  task before auditing individual units, and flag any file whose bulk comes
  from a heavy design, move churn, or repeated test boilerplate.
- Inspect every added or materially modified unit across the full diff. Name no
  unit without reading its actual code and callers first.
- Every verdict cites `file:line`, approximate line count (`+N`), and one sharp
  sentence:
  - `KILL`: delete outright, and name what already covers it (or why nothing
    needs it).
  - `SHRINK`: keep the requirement or proof, replace the heavy implementation
    with the named smaller shape.
  - `SPLIT`: genuine work unrelated to the branch's main change that belongs in
    its own pull request.
  - `KEEP`: name the exact keep-list clause it satisfies.
- End with a short summary: counts of `KILL`, `SHRINK`, `SPLIT`, `KEEP`, and
  estimated lines removable if every `KILL` and `SHRINK` lands. An empty cut
  list (`0 KILL, 0 SHRINK`) is a valid verdict when the diff is already tight.
