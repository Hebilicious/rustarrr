# Subagent brief

A template for briefing a subagent. Size it to the unit: a one-command unit
collapses to a paragraph that still names the goal, the branch and worktree, the
check, and the report.

```text
GOAL         One sentence: the outcome, executable by someone with no access to this chat.
BRANCH       The branch and absolute worktree path it works in, and whether it shares yours.
SCOPE        Paths it may write. Paths it may not.
CONTEXT      First: read `AGENTS.md` in the assigned worktree in full before any other step.
             Every path you write starts with the assigned worktree.
             Then pointers to files, pull requests, and issues. Paste in full any upstream
             report this unit depends on: it cannot see its siblings.
DESIGN       Where `$implement`'s Design first applies: that design, pasted in full from the
             issue. You decide it before the brief; the subagent builds it.
CONSTRAINTS  Each one marked (human), (repository), or (mine). Pass the human's and the
             repository's as they are; a (mine) constraint is one the subagent may challenge.
ACCEPTANCE   Checkable criteria, one per line.
VERIFY       The exact commands, or the surface to drive, that prove it, and known gotchas: the
             focused tests and the type check of what it changed, never a whole suite.
             Parallel subagents running whole suites contend for the same machine; the
             authoring session runs `$implement`'s pre-Review checks once.
FORBIDDEN    What it must not do: push, open or merge pull requests, rebase, touch `main`,
             fix outside scope, plus anything specific to this unit.
REPORT       Status, branch, head SHA, what it ran with exit codes, deviations from the brief,
             and what it left undone and why.
```

Give follow-up work to a fresh subagent with this brief consolidated: the original
fields, every later directive, and the previous agent's report and branch.
