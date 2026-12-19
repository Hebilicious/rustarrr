# Stack

**You own every branch in the stack.** Use a stack for a change too large for one
pull request: more than one ticket, or a diff a reviewer cannot read in one
sitting. [`$gh-stack`](../../gh-stack/SKILL.md) has the commands.

1. Create the stack in one task worktree with `gh stack init --base main <first-branch>`, and add each next branch with `gh stack add <branch>`, bottom to top.
2. Push every branch at once with `git push --atomic origin <bottom> ... <top>`, and open each pull request with `gh pr create --base <branch below> --head <branch>`, the bottom one on `main`. Give each its own body, including its `Refs: <KEY-n>` line. Then link them on GitHub with `gh stack link`, bottom to top, and link each layer added later the same way, as `$gh-stack`'s The stack on GitHub shows.
3. Commit a change, such as a review fix, to the branch that owns the code, as a new commit, then merge up, as `$gh-stack` shows: each branch merges the one below it and every branch is pushed at once; merge up too when `main` moves. A conflict is resolved once, in the branch where it arises.
4. Review and human QA each run once, on the whole stack as its top branch shows it, with the dev server, when one applies, running the top branch.
   `$implement`'s pre-Review checks run once there too: format, lint and type checks, the feature evidence, and the drive on the real surface.
   A layer, and a subagent that builds one, runs only the focused tests and the type check of what it changed. Subagents that each run whole suites contend for the same machine.
5. Check out the top branch, the highest one that lands as `$integrate`'s Check defines it, and integrate with `$integrate`; a stack is never batched. It verifies the top once and lands the linked stack with `gh stack merge`, one squash commit for each pull request, bottom first.

**Reply:** the stack bottom to top with each pull request, what each branch carries, and its state.
