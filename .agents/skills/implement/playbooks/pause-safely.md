# Pause safely

**You own a clean stop.** Run this on an explicit pause, before going offline, or
when the context is about to be compacted. Never on "keep going".

1. Stop at a safe boundary: finish the current atomic step or back out of it, start nothing new, and stop any subagent you started.
2. Take no irreversible action to pause: no push or pull request that was not already out.
3. Commit uncommitted work as one `wip: <what>` commit on the task branch. If the tree is broken, say so in one line of the commit body.
4. Write the resume note to `.tmp/resume.md` in the task worktree: the goal, the playbook and the current step, what is verified and how, the current state of the branch and pull request, the next steps, key files, and gotchas. Point at a `$show-me-your-work` log instead of repeating it.

**Reply:** where you are in the playbook, what is on disk and what was only in context, the commits made, whether the tree is clean, and the first action on resume.
