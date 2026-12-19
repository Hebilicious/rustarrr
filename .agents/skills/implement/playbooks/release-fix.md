# Release-fix

**You own the red release.** `main` is published and its Release Verification is
red. Fix it in this session, on exactly one fix branch. The repository has no release
yet; this playbook applies once `main` has a Release Verification.

1. Branch and worktree from `main`, open its pull request, and correct the cause. A dependency advisory is corrected by upgrading to the patched release, with an override in the dependency manager's workspace configuration for a transitive package, or, when no patched release exists, by adding it to the audit's ignore list with its reason.
2. Take it through Review until it is clear.
3. Run the whole Release Verification, continuing past failures, in the fix branch's worktree on that reviewed head, and commit nothing while it runs. While it is red, fix every failed task in one commit, review that delta, and run it again.
4. Hand it off with its pull request: it merges only once the owner accepts it.
5. Integrate it with `$integrate`.
6. If that fails, keep the same branch: recreate its worktree with `git worktree add <path> <fix-branch>` when `$integrate` removed it, reconcile with `main`, correct it, open a new pull request, and take it through the same gates. Never branch from the fix branch, and never open a second one.

**Reply:** the cause, the fix, the green release run, and the pull request.
