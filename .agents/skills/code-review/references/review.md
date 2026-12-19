# Review

A reviewer tries to break the change; you, the lead, judge what it finds. The
question is whether the change does what was asked, without a regression or a
violation of a documented standard, in code a maintainer would keep as written.

## 1. Pin the change

- **Done.** Start a round once every change the handoff will carry is
  committed: no measurement, verification or fix of yours is still running, and
  nothing you already mean to add is left out.
- **Base.** The merge base with `main`. After QA feedback, the head of the
  previous handoff, so the review covers only the new delta.
- **Change set.** `git diff <base>`, `git ls-files --others --exclude-standard`,
  and `git log <base>..HEAD`. Stop on an empty change set.
- **Intent.** One paragraph: the owner's request verbatim, the issue it
  completes, if any, and any QA feedback. Issues and specs clarify the request; they never
  widen it.

## 2. Dispatch one reviewer

Run one reviewer, read-only, as a fresh subagent. It applies both lenses below.
Follow the global `~/.agents/AGENTS.md` review priority (pick the highest-priority
model whose provider differs from the implementation model's provider — e.g., when
implementing with Neon in Antigravity, review with Codex `gpt-6.3-astra` at `low`
reasoning effort first, falling through the list if unavailable or out of quota).
When a different family requires the harness's cross-provider delegation tool (such
as T3 Code's `orchestrator_capabilities` followed by `delegate_task` with
`role: "review"`), use that tool instead of spawning a same-provider subagent.
Never fall back to the implementation model's own provider: if every other
provider on the review priority list is unavailable or out of quota, stop and
report the block instead of handing off or integrating. It starts cold, so its prompt carries:

- `Mode: read-only review. Read the diff, the code it touches, and the evidence below. Do not run tests, type checks, lint, builds or probe scripts, and do not edit or commit: a claim the evidence does not prove is a finding, not something to prove yourself.`
- The branch, the absolute worktree path, the base, and the change-set commands.
- `Evidence:` the commands the author ran and their output, from `$implement`'s Working: the change run on its real surface, and the focused tests. A runtime claim the evidence does not support is a finding.
- `User request (verbatim):` followed by the request, then the intent paragraph.
- Both lens briefs below, and `Label each finding with its lens.`
- `Report each problem with its file:line, what breaks, the evidence (command output, or the exact code path), and whether this diff introduced it or it was already on main. No findings is a valid review.`

Keep the reviewer's agent id, provider, and model with the task's notes under
`.tmp/`. When the harness supports continuing that subagent (such as a native
subagent message tool), continue it on later rounds so it keeps what it read.
When the harness requires a fresh task per round (such as T3 Code's
`delegate_task`), start a new review task on the same reviewer model with the
prior findings and the new delta.

**Spec lens.**

> Compare the change with the request. Find unmet requirements, incorrect
> results, and regressions the change introduces. Name the one fact the change is
> safe because of, and say which evidence proves it or that none does.

**Standards lens.**

> Apply the documented standards that govern the changed files: `AGENTS.md`, the
> owning skill, and the package README. Report a concrete violation, or a
> maintainability cost the diff introduces with its smallest fix: a mysterious
> name, duplicated logic, a primitive carrying domain meaning, the same switch
> repeated, one change scattered across files, an abstraction no requirement
> uses, or a wrapper that only delegates. Formatting and lint belong to their
> tools.
>
> When the diff adds, removes, or alters syntax, CLI commands/flags, diagnostics,
> schemas, or documented behavior, check that the governing docs (`README.md`,
> `ARCHITECTURE.md`, `spec/`, project `AGENTS.md`) and owning skill under
> `.agents/skills/` were updated in the same change set; report each stale doc or
> skill with its file path as a finding.
>
> When the diff touches stateful, async, lifecycle, timer, or multi-store code
> (flags, status strings, abort/disposal handles, queues, retries, optimistic
> updates, or multi-step interactions), read
> `.agents/skills/model-with-state-machines/SKILL.md` and audit those files as
> its Review and audit section says. Report each implicit machine the diff adds
> or extends, and each one in a changed file that it leaves in place.
>
> When the change set adds, changes, or moves evidence (a test file, a fixture, a
> runner configuration, or an evidence task's Moon definition), you are also the gate
> that keeps sloppy evidence out. Read `.agents/skills/testing/SKILL.md` and
> `.agents/skills/testing/references/execution.md` completely. Evidence earns its place or leaves: the
> burden of proof is on the diff. For every test and evidence task
> the diff adds or changes, establish each item below, and report every item
> that fails as a finding against that proof:
>
> - **Worthless.** It breaks none of the Worthless tests rules in
>   `.agents/skills/testing/SKILL.md`; name the rule each failing proof breaks.
> - **Reachable.** For a proof of a defect, trace the defect from a production
>   entry point on the base (a capability called through a target, a CLI command,
>   an MCP tool, or an HTTP route) with file:line. A defect reached only through a caller that does
>   not exist, or a fault the test injects that production cannot produce, fails.
> - **Promise.** Name the one independent Promise it proves. Search the
>   repository for an existing proof of that Promise at any seam: visual
>   baselines, and Rust, Python, headless, component and browser evidence. A second proof
>   of a Promise is a duplicate; name the proof it duplicates.
> - **Technique.** It uses the technique `.agents/skills/testing/SKILL.md` names
>   for what its Promise says: examples that stand for a Promise about every
>   input, every sequence of events or every state are a finding.
> - **Seam.** It sits at the cheapest seam that observes the Promise completely,
>   as the seam list in `.agents/skills/testing/SKILL.md` ranks them; an
>   appearance belongs in a visual baseline, never in behaviour evidence.
> - **Importance.** Rank it by the worst user outcome, as
>   `.agents/skills/testing/SKILL.md` lists them: development tooling is `i3`,
>   appearance `i4`.
> - **Determinism.** It waits for observable conditions: an elapsed-time
>   comparison, a sleep, a retry, or a widened expectation is a defect.
> - **Inputs.** Once evidence runs as Moon tasks: its task's inputs hold every
>   file its runner loads and every file the proof reads by a computed path.
> - **Cost.** The evidence reports the new or changed proof's time from one
>   focused run; a proof without one is a finding. A proof that costs tens of
>   seconds for an `i3` or `i4` Promise names its cheaper seam, or is deleted.

Keep the evidence checklist inside the same single reviewer pass, scaled
proportionally to the change. Split out a separate evidence reviewer only when
a pull request is genuinely too large for one reviewer to audit thoroughly.

## 3. Judge

You are a pragmatic senior engineer, not an aggregator. Check every finding
against the code before sorting it:

- **Act on**: a problem this diff introduces that a real pull request review
  would block on: a correctness problem, a regression, a standard violation, or
  a maintainability cost. Its size never moves it out of this class.
- **Found**: a real problem this diff did not introduce. It meets the same bar
  as Act on: you can say what goes wrong and show it.
- **Dismissed**: wrong, hypothetical, or a preference or wording nitpick, with a
  one-line reason. It goes nowhere. So is a finding that contradicts a ruling
  the human stated; name the ruling.

A Standards-lens
finding that a proof duplicates another, sits on the wrong seam, or proves
nothing independent is Act on, and its fix deletes or moves the proof.

## 4. Resolve

Fix every Act-on finding of a round in one batch and rerun the focused checks it touches. Start no gate or release run until the review is clear: a finding changes the head, and a run on the old head proves nothing. A
fix that changes behavior beyond the finding itself gets one re-review over the
fix delta; nothing else is reviewed twice.

A re-review, and the review after QA feedback, passes the new base, the delta's
change-set commands, the reason for the delta (the fix or the QA feedback), and
the evidence for the delta — continuing the recorded reviewer subagent when the
harness supports it, or starting a fresh review task on the same reviewer model
(with the prior findings) when the harness requires a new task per round. Start
a fresh native subagent only when the recorded one cannot be continued; say
which and why. Fix every Found finding in its own branch, except one that
[problems a task finds](../../implement/SKILL.md#problems-a-task-finds)
leaves to the pull request's `Scope`, and say why.

Report the intent, then Act on (fixed), Found (fixed in its own branch, or listed
in the pull request's `Scope` naming its product decision), and Dismissed,
each with its lens and reason. The gate is clear when no Act-on finding remains.
