---
name: implement
description: "Use when implementing any change that will be merged, and at every later step of that task, including Documentation work."
---

# Implement

One task is one worktree, branch, and PR (or one [Stack](playbooks/stack.md) in
that worktree). Enter at `Working` and follow the state table to a terminal
state; run every step, including `$integrate`, yourself. Workflow and gate rules
live in [AGENTS.md](../../../AGENTS.md).

Keep one clear goal per session (stateable in one sentence). Follow-up work for
that goal joins the same task unless split into reviewable slices. Tell the
owner before taking on a second goal so it gets its own session.

## Playbooks

Pick the matching playbook under [`playbooks/`](playbooks/) for what to do inside
`Working` and what to report (guidance, not a gate).

| Playbook | For |
| --- | --- |
| [Bug fix](playbooks/bug-fix.md) | A reported defect to reproduce, root-cause, and fix. |
| [Feature](playbooks/feature.md) | New or changed behavior, built from a named data shape. |
| [Refactor](playbooks/refactor.md) | A behavior-preserving change to structure. |
| [Perf issue](playbooks/perf-issue.md) | A measured slowness to fix against a baseline. |
| [Visual parity](playbooks/visual-parity.md) | A styling or component migration that must look identical. |
| [Investigation](playbooks/investigation.md) | A read-only question; the deliverable is a cited answer. |
| [Prototype](playbooks/prototype.md) | A throwaway sketch that settles a design or behavior fork. |
| [Documentation](playbooks/documentation.md) | Prose nothing runs: skills, `AGENTS.md`, PRDs, READMEs, comments. |
| [Eval](playbooks/eval.md) | Testing how a change to agent instructions changes agent behavior. |
| [Stack](playbooks/stack.md) | A change too large for one pull request. |
| [Release-fix](playbooks/release-fix.md) | Release Verification of `main` is red, once the repository has one. |
| [Pause safely](playbooks/pause-safely.md) | An explicit pause, going offline, or imminent context compaction. |
| [Session pickup](playbooks/session-pickup.md) | Taking over another session's in-flight work, or going on after this session's context was summarised. |

Sustained work on one metric is [`$hillclimb`](../hillclimb/SKILL.md).

## States

| State         | Event                                                                      | Next          |
| ------------- | -------------------------------------------------------------------------- | ------------- |
| `Working`     | the requested change and its focused checks are complete                   | `Review`      |
| `Working`     | Documentation work is inspected and format-clean                           | `Doc-review`  |
| `Working`     | work that reconciliation exposed is complete                               | `Reconciling` |
| `Doc-review`  | real findings remain                                                       | `Working`     |
| `Doc-review`  | clear                                                                      | `Awaiting-QA` |
| `Review`      | Act-on findings remain                                                     | `Working`     |
| `Review`      | clear                                                                      | `Awaiting-QA` |
| `Awaiting-QA` | QA reports a defect                                                        | `Working`     |
| `Awaiting-QA` | the owner accepts                                                          | `Reconciling` |
| `Reconciling` | `origin/main` is an ancestor of `HEAD`                                   | `Integrating` |
| `Reconciling` | reconciliation exposes work that is still incomplete                       | `Working`     |
| `Integrating` | `$integrate` merged the pull request and cleaned up                        | terminal      |
| `Integrating` | one of its steps fails                                                     | the state that step names |

A **human surface** is anything a user sees or runs (web app, TV UI, CLI,
MCP server). Data, docs, and test-only changes have none: hand off the PR and
Review, and still wait for acceptance.

**Acceptance** is only the owner's response to an `Awaiting-QA` handoff of
finished work ("looks good", "ship it", "merge it"). Requests, plan approvals,
or prior instructions are never acceptance. Only an explicit instruction in the
owner's current message to merge without review waives remaining gates.

A **found fix** (out-of-scope bug fixed on its own branch) goes through `Review`
and `Awaiting-QA`. For shipped code, commit its proof before the fix and leave
the proof unchanged after. If accepted work depends on a found fix, say so in
both handoffs and integrate the fix first once accepted.

After acceptance, run to a terminal state unsupervised and report once
([`$integrate`'s Reporting rule](../integrate/SKILL.md#reporting)). Every branch
reaches `main` through a pull request and `$integrate`.

## Problems a task finds

Fix any verified problem you find (reproducible and explainable), regardless of
effort; do not just file it:

- **In scope:** fix in the task's branch.
- **Out of scope** (including bugs on `main`): fix in a new branch from `main`
  with its own PR, review, and handoff (a found fix). Stack it under the task
  only if the task cannot hand off or merge without it.
- **Needs a product decision:** leave out and name the decision in PR `Scope`.

Exception: a [`$no-comments`](../no-comments/SKILL.md) sweep puts its `MUST KILL`
fixes in a branch stacked above the sweep (step 4), never in the sweep's PR.

Open a GitHub issue only when asked (with `$unslop`). Handoffs report what was
fixed and what needs the owner; offer no follow-up work.

## Working

First check for existing work (`gh pr list --state open --search <topic>`, then
after `git fetch origin`, `git branch -a --list '*<topic>*'` and
`git log --all --grep <topic>`). Build on what exists; ask before replacing it.

**Design first (gate).** Before coding or briefing a subagent on stateful
behavior (state ownership) or equality/key/fingerprint logic (sameness rule),
record invariants and proofs (`$model-with-state-machines` or `$testing`
property test) in issue notes and the [subagent brief](references/brief.md)
`DESIGN` field. Run any settling prototype first ([Feature playbook](playbooks/feature.md) step 2).

Keep the inner loop tight: run only focused tests and type checks for touched
projects while iterating. Before committing and entering `Review` on code changes:

- Run [`$no-comments`](../no-comments/SKILL.md) over the change set (skip for
  pure Markdown/docs changes).
- Run `moon run :check` (once the moon workspace exists) plus the format, lint,
  and test tasks of each touched crate (`moon run <project>:<task>`).
- If touching a schema, capability, or persisted state, run the evidence of each
  project that reads it to verify stored data still decodes.
- Update every owning doc (`README.md`, `ARCHITECTURE.md`, `spec/`, project `AGENTS.md`)
  and matching skill under `.agents/skills/` whenever the change adds, removes, or alters
  syntax, CLI commands/flags, diagnostics, schemas, or documented behavior (in the same PR
  or a dedicated PR in the same stack).

Finish when the change works on its real surface (browser, CLI, or API client),
evidence is in place (new proofs need not fail on base first), and focused
checks pass. State what code or tests do only after reading and running them.

## Review

Run `$code-review` before every human handoff, including after QA feedback. Fix
Act-on findings in `Working`. Once clear, run [`$razor`](../razor/SKILL.md) over
the whole change set, then push and open or update the PR
([Pull requests](references/pull-request.md)).

## Doc-review

Run `$doc-review` before every human handoff of Documentation work, including
after QA feedback. Fix real findings in `Working`, then push and open or update
the PR.

## Awaiting-QA

Produce the handoff before asking for QA:

1. For a browser surface, keep the worktree's dev server running on an unused
   port and save its PID.
2. Include branch, worktree, completed issues, clickable PR URL, and dev-server
   URL when applicable.
3. State in plain words what changed and what the evidence showed. Settle visual
   and behavioral checks yourself; ask the owner only for product calls, showing
   each option's effect.

Wait for the owner; never advance to `Reconciling` on your own.

## Reconciling

Bring the task up to date with `main`:

1. Commit all scoped changes (clean worktree).
2. `git fetch origin`, merge `origin/main` into the task branch, and commit. For
   a stack, merge `origin/main` into the bottom branch and merge up through the
   stack ([`$gh-stack`](../gh-stack/SKILL.md)). Resolve every conflict from
   primary sources (commits, PRs, issues) without aborting or inventing new
   behavior; record trade-offs for the final report.
3. Verify `git merge-base --is-ancestor origin/main HEAD` (and each stack layer
   contains the one below it). Never advance `main` here.

Run focused verification only for inputs changed by reconciliation. If
reconciliation exposes unfinished work, return to `Working` and re-enter
`Reconciling` (do not restart `Review` or QA).

## Integrating

Stop the task's dev server (using its saved PID), then run
[`$integrate`](../integrate/SKILL.md). If a step fails, transition to the state
it names. Success updates the main checkout and removes the worktree.

## Release-fix

Once the repo has Release Verification, fix a red `main` run in this session via
the [Release-fix playbook](playbooks/release-fix.md).

## Workflows

- **Implementation:** full state machine above, integrated via `$integrate`.
  Includes config, data, capability definitions, and fixture text read or run by
  code.
- **Documentation:** prose nothing runs (skills, `AGENTS.md`, `CLAUDE.md`,
  PRDs, READMEs, comments). Inspect diff, format if a
  formatter exists, run `$doc-review` instead of `Review`, open PR and hand off
  for QA, then reconcile and integrate via `$integrate` (skips verify).
- **Stack:** Implementation for multi-PR work ([Stack playbook](playbooks/stack.md)).
  `Review` and QA run once on the whole stack at the top branch.
