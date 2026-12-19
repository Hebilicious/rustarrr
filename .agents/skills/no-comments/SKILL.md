---
name: no-comments
description: "Delete comments that code can say instead, keep the few that explain what we cannot change, and fix what the deleted ones excused. Use before Review or Doc-review, when asked to remove or audit comments, or when a sweep over a directory or the repository is asked for."
---

# No comments

Adapted from poteto's pstack `no-comments` skill. Spawn Comment Sicko, then act on
what it reports. Defer to its fresh perspective: it has not read the code with
the comments' author, so it is not persuaded by them.

A comment narrates code, goes stale the first time the code changes without it,
and buries the comment that matters. The few worth keeping are the ones that
explain something no rename or reshape could: a browser quirk, a library's API
behaviour, a protocol rule. Those stay, and stand out because nothing else is beside
them.

## Scope

Use the caller's files or diff. Otherwise use the task's change set:
`git diff $(git merge-base HEAD main)` plus `git ls-files --others --exclude-standard`.

Vendored and generated files are never in scope: any `vendor` directory, any file
named `*generated*`, `node_modules`, and Cargo's `target` directory.
Markdown is prose, not comments; `$doc-review` owns it.

A file whose comments are content is never in scope either, because its comments
end up in something else: a template, scaffold or example (`*template*`,
`*.example*`, `*scaffold*`), any file a skill, doc or tool tells an agent to
copy (search the skills and docs for "copy"), and any file whose comment text a
tool copies into its output or renders. Reading a file to parse, analyse or hash
its code does not count, and a single comment a tool reads, such as a
`SAFETY:` comment, is protected by the keep-list rather than its whole file. These comments are instructions to
whoever fills in or reads the copy, which has no `SKILL.md` beside it.

## Steps

1. Spawn one subagent on the task's branch and worktree, named as such in its
   prompt. Its prompt is [`references/comment-sicko.md`](references/comment-sicko.md)
   verbatim, then the scope. For a scope over a few hundred comment lines, split
   it by directory into disjoint file sets and spawn one subagent per set in
   parallel, each with the same prompt and its own set.
2. Inspect each report and `git diff`. Reject:
   - edits to anything but comments,
   - files outside the scope,
   - a deleted comment the keep-list protects,
   - a `MUST KILL` flag whose reason misstates the code,
   - a flag that treats deliberate code as guilty.
   A reshape flag on a surprise in our own code stays actionable, and its
   comment stays deleted. A keep survives only when it meets a keep-list
   clause; one kept for foreign behaviour must name the browser, library, vendor
   or protocol behaviour it is about. Before accepting a thin `IMPORTANT` or `do not remove` kill or
   keep, read the symbol's callers and its history (`git log -S '<symbol>'`).
   An ambiguous kill stays deleted; a refuted or still ambiguous keep is deleted.
   Revert and rerun a rejected report once with the failure named. A second
   rejection is reported open and fails this skill.
3. Prove that only comments changed: read the diff, and once the repository has a
   formatter, format the changed files. A whitespace-only reflow the formatter
   makes is expected; any other code change is a rejected report. Implementation
   work also type-checks each touched project and runs the lint, once they exist.
4. A sweep deletes comments and nothing else: a scope of whole directories or the
   repository, or one asked for as a sweep. It ships alone, and its accepted
   `MUST KILL` flags go into a branch stacked above it, each layer one concern,
   never into the sweep's own pull request.
   [Problems a task finds](../implement/SKILL.md#problems-a-task-finds)
   names this exception. After the sweep, audit every deleted
   comment with [`references/audit.md`](references/audit.md), one subagent per
   file set: its Restore findings go into the sweep; its Encode and Design
   findings go where the flags go.
   For a task's change set, fix each trivial accepted `MUST KILL` directly: delete
   a dead path, drop a parameter, use the real API, rename the symbol so the
   deleted comment is unnecessary. When a fix needs a new shape, sketch it once
   for the accepted set with [`$codebase-design`](../codebase-design/SKILL.md),
   then implement the smallest root-cause fix in scope and remove every
   workaround it names. When the root cause is outside the scope, land the
   in-scope part and fix the rest in a branch of its own, as
   [problems a task finds](../implement/SKILL.md#problems-a-task-finds)
   says. A fix to code is Implementation work
   and takes `$code-review`, even when the task started as Documentation.
5. A constraint comment (`do not remove`, `keep this wording`, `talk to X before
   changing`) that is not about something we cannot change gets encoded, then
   deleted; in a sweep it is deleted and its encoding goes where step 4 sends the
   flags. The encoding is the cheapest in-scope type, runtime check, test, or lint rule that
   holds the constraint on every run. Offer the encoding and wait for approval
   when a human is present; unattended, encode only what the caller
   pre-approved. Without an encoding, delete the comment and report the
   constraint open.
6. Report the deletion count, restored comments, reruns, the design sketch, fixes,
   encodings, unenforced constraints, and other open work.
