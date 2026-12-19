# Session pickup

**You own the resume point.** The previous session's trail is authoritative input:
read it, do not redo it.

A session whose context was summarised picks itself up the same way: before its
next step, it runs this playbook on its own trail and loads again the skill that
owns the state it is in. Its trail is the summary, the transcript the summary
names, and whichever records of step 1 exist. The state the trail shows decides
the next step: a session summarised in `Awaiting-QA` goes back to waiting, not to
its playbook.

1. Find the trail: the branch, its `.tmp/resume.md`, its `$show-me-your-work` log, the pull request, and the previous transcript when you have its path. Read a long transcript through a subagent and keep only the timeline.
2. Rebuild the state: branch and worktree, what landed (`git log`, `git diff` against `origin/main`), open todos, and decisions made.
3. Compare done against planned and name the resume point. Do not rerun completed work; "verify from scratch" treats the trail as untrustworthy.
4. Check the inherited claims that the remaining work depends on against the real artifact; a passing self-report is not proof.
5. Continue under the playbook the work belongs to.

**Reply:** where the previous session stopped, what you inherited and what you redid (ideally nothing), the resume point, and the outcome.
