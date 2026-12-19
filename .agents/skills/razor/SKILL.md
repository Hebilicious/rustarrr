---
name: razor
description: "Apply Occam's razor to a change set before QA handoff, cutting overkill, scope creep, and avoidable weight. Use after `$code-review` clears, or when asked to trim a diff."
---

# Razor

Spawn Occam, then cut what it flags. Defer to its fresh perspective: it has not
invested effort writing the diff or answering review rounds, so it is not
attached to the lines.

Correctness reviews catch missing guards and bugs, which makes diffs grow across
authoring and fix rounds. This pass runs in the opposite direction: every added
unit starts guilty and survives only when it earns its keep.

## Scope

In [`$implement`](../implement/SKILL.md), this pass runs on Implementation
change sets after `$code-review` clears; Documentation work uses
[`$doc-review`](../doc-review/SKILL.md) and [`$unslop`](../unslop/SKILL.md)
instead, though a human may invoke `$razor` on any branch directly.

Audit the whole task change set from `git merge-base HEAD main` to `HEAD`, plus
untracked files (`git ls-files --others --exclude-standard`), never just the
latest fix delta. Review-fix accretion only shows up across the full diff.

Skip reading vendored files, `node_modules`, and generated file bodies. Read
generated paths in `git diff --stat` only to check whether an unnecessary code
or test change pulled them into the diff, and flag that driver.

## Steps

1. Spawn one read-only subagent on the task's branch and worktree, named as such
   in its prompt. Give it [`references/occam.md`](references/occam.md) verbatim,
   followed by:
   - the user's request verbatim and the issue's acceptance criteria (if any),
   - the branch, absolute worktree path, and merge base (`git merge-base HEAD main`),
   - the change-set commands (`git diff --stat <base>`, `git diff <base>`,
     `git ls-files --others --exclude-standard`, and `git log <base>..HEAD`).
   The subagent reads files and reports verdicts only; it does not edit files or
   run commands that build or test.
2. Judge every `KILL` and `SHRINK` verdict with an inverted default: **apply the
   cut unless you can overrule it with proof.**
   - Overrule a `KILL` or `SHRINK` only by naming the exact keep-list clause in
     [`references/occam.md`](references/occam.md) AND the concrete requirement,
     reachable bug, failing test, or repository check that breaks without it.
   - "More thorough", "defensive", "might help later", or "already passes" is
     never grounds to overrule.
   - Reject a verdict whose claim misstates the code (for example, calling a
     symbol unused when a live caller depends on it).
   - For a `SPLIT` verdict on unrelated work that the human did not ask for in
     this pull request, drop it from this branch (or move it to its own branch)
     and report it; keep it only when the human explicitly requested it in the
     same task.
3. Apply every accepted `KILL` and `SHRINK` in one batch, deleting any helper,
   hook, test fixture, or generated artifact the cut makes unnecessary.
4. Re-run format, lint, type-check, and focused tests for every touched project
   through its Moon tasks (`moon run :check`, `moon run <project>:<task>`, e.g. `<project>:check`, `<project>:test`).
5. Run one [`$code-review`](../code-review/SKILL.md) delta round over the trim
   commit unless every cut is a pure deletion, a wrapper inlining, or a test
   trim.
6. Report the `KILL`, `SHRINK`, `SPLIT`, and `KEEP` counts, net lines removed,
   and every overruled verdict with its keep-list clause and concrete failure.
