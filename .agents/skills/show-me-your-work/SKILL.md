---
name: show-me-your-work
description: "Keep a decision log for long, unattended, or multi-phase work so a human can audit it afterwards. Use for hillclimbs, overnight or autonomous runs, and any task the human will review after stepping away."
---

# Show me your work

Keep one decision log: a TSV file with one row per decision, so a human who was
away can follow what happened and check each claim.

## The log

Put it at `.tmp/<task-slug>/decisions.tsv` in the task worktree. It is a
working artifact, not part of the change, unless the human asks for the trail in
the pull request.

The header row, tab-separated:

```text
ts	phase	decision	why	evidence	result
```

- **ts**: ISO 8601 timestamp.
- **phase**: the phase or workstream.
- **decision**: what you chose or did, in one line.
- **why**: the reason, in plain words.
- **evidence**: a pointer, never prose: a commit SHA, a `file:line`, a command
  and its artifact path, or a screenshot path.
- **result**: the outcome, such as `tests green`, `reverted`, `−12% median`,
  `inconclusive`, or `open`.

Append a row with `printf` and keep every cell on one line without tabs:

```sh
printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$(date -u +%FT%TZ)" phase decision why evidence result >> .tmp/<task-slug>/decisions.tsv
```

## What gets a row

Log decision points, not every action: a fork chosen, a unit finished with its
verification result, a pivot or revert and what triggered it, a blocker, a gate
fixed. A loop logs one row per iteration. Write each row the way you would tell a
teammate, following `$unslop`.

The log is append-only. A wrong row is superseded by a new row that says what
actually happened; it is never edited or deleted.

## Before handing back

Read your rows against what you actually did. Every row maps to a real decision,
every evidence pointer resolves and shows what the row claims, and every fork,
pivot, or abandoned approach that shaped the work has a row. Add the missing and
superseding rows, then give the log's path in the handoff. `column -s$'\t' -t
<log>` renders it for reading.
