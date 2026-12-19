---
name: doc-review
description: "Review Documentation work before its human QA handoff: skills, `AGENTS.md`, `CLAUDE.md`, PRDs, READMEs, and comments. Use at `$implement`'s Doc-review state."
---

# Doc review

One reviewer, one lane, before the human sees the change.

1. **Pin the change.** The base is the merge base with `main`, or the head of the
   previous handoff after QA feedback. The change set is `git diff <base>` and
   `git ls-files --others --exclude-standard`.
2. **Dispatch one reviewer**, read-only, following the cross-model selection,
   dispatch, and re-review continuation rules in
   [`$code-review`'s dispatch](../code-review/references/review.md#2-dispatch-one-reviewer)
   (use a different model family than your own whenever available, e.g. Claude or
   Codex when authoring with Neon). Its prompt carries the branch, the
   absolute worktree path, the base, the change-set commands, the user's request
   verbatim, the mode line and `Evidence:` item of `$code-review`'s dispatch,
   and this brief:

   > Check that every statement is true of the repository: the commands, paths,
   > flags, and links it names exist and behave as described. Find instructions
   > that contradict another instruction, sit beside the one they should replace,
   > or leave a stale reference behind. Find wording an agent could misread, and
   > anything the request did not ask for. Check each new or changed doc against
   > the rules of `AGENTS.md` (no secrets, no private infrastructure or personal
   > data, clean-room license boundary). Report each problem with its file:line
   > and evidence. No findings is a valid review.

   Record the reviewer's agent id, provider, and model; a later round passes the
   new base, the delta's change-set commands, the reason for the delta, and its
   evidence as described in `$code-review`'s dispatch.
3. **Judge and fix.** Check each finding against the files. Fix the real ones and
   dismiss the rest with a one-line reason. A fix that goes beyond what its
   finding asks gets one re-review over the fix delta; nothing else is reviewed
   twice.

Report the fixed and dismissed findings. The review is clear when no real finding
remains.
