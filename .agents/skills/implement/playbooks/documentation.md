# Documentation

**You own the reader's understanding.** Prose that nothing runs: skills,
`AGENTS.md`, `CLAUDE.md`, `prd/`, ADRs in `context/decisions/`, comments.
Configuration, data files, and fixture text that something reads or executes are
Implementation work.

1. Name the kind of document the change is and where it lives, from [AGENTS.md](../../../../AGENTS.md): a device or service note (`<device>/README.md`), a product requirement (`<project>/PRD.md`), agent instructions (`AGENTS.md` or `.agents/skills/`). Plans and session logs are never committed: they go under the task worktree's `.tmp/`, and what a reviewer needs goes in the pull request body.
2. Find the one file that owns the rule. Change it there, and replace any copy elsewhere with a pointer.
3. Write agent-facing prose with `$writing-for-agents` and human-facing prose with `$unslop`. A rule a check could enforce gets the check, not prose.
4. Every link, anchor and path the change names resolves, and every skill it names exists in `.agents/skills/`. The repository has no instructions check yet, so check them with a throwaway script under `.tmp/`; once a formatter exists, the format gate passes too.
5. `$no-comments` when the change touches comments.
6. Doc-review, then hand off for QA with the pull request; integrate with `$integrate` after acceptance.

**Reply:** what changed for the reader, the files that now own each rule, and the checks run.
