---
name: integrate
description: "Integrate one task branch, or a stack of them, by carrying out the integration steps, like a CI merge. Run it only once `$implement`'s Acceptance lets the work merge: the owner accepted the handed-off work, or the owner's current message says to merge without review."
---

# Integrate

**You own what lands.** While this repository is private, local verification is
the merge gate (once public, GitHub Actions CI must also be green on `main`).
Carry out each step below yourself, in order, and report once. Every step either
passes or names the `$implement` state to go to.

## Steps

1. **Acceptance.** Confirm that [`$implement`'s Acceptance](../implement/SKILL.md#states) lets the work merge.
   When more than one accepted branch waits, integrate them as one batch. In a new worktree, create `batch/<name>` from `main`, merge each accepted branch into it (`git merge --no-ff <branch>`), resolve conflicts as `$implement`'s Reconciling step says, push it, and open one pull request against `main` whose body lists the batched pull requests with `Refs: <KEY-n>` lines for their issues. Each branch's acceptance covers the batch, as a reconciliation does: it needs no new Review or QA unless resolving a conflict changes behaviour. Integrate `batch/<name>` once; it squashes into one commit, so one verification covers every batched branch. Then close each batched pull request with a comment naming the batch's. A stack is never batched: it integrates as itself and lands through each of its own pull requests.
2. **Check**, in the task worktree. From here on, commit nothing to the branch unless a step sends you back to `Working`. In a stack, a pull request already merged is no longer part of it, and the top is the highest pull request that lands: the stack's top, or the highest accepted one when the owner accepted only the lower part.
   - The worktree is clean (`git status --porcelain` prints nothing) and the branch is pushed: `git rev-parse HEAD` equals `git rev-parse origin/<branch>` after `git fetch origin`. Otherwise commit and push it.
   - `git merge-base --is-ancestor origin/main HEAD` exits 0, and in a stack each branch contains the one below it. Otherwise go to `Reconciling`.
   - Every pull request, from the bottom of the stack to its top is open at the pushed head and based on `main` or on the branch below it: `gh pr view <branch> --json number,state,baseRefName,headRefOid,title,body`.
   - In a stack, the pull requests are one stack on GitHub, in order: run `gh stack link` with the number of every pull request of the stack, bottom to top, those that already merged included, as [`$gh-stack`](../gh-stack/SKILL.md#the-stack-on-github) shows; it exits 0. When it refuses, go to `Working` and make the record and GitHub agree as `$gh-stack`'s Drop or move a layer does.
   - The top pull request's body follows the [`$pr`](../pr/SKILL.md) template: the sections in order, each at most once, Summary always, Evidence and Scope on Implementation work, a Merge Danger with its door and blast radius, at most three Scope items. Otherwise fix the body with `gh pr edit`.
3. **Verify**, for Implementation work and a stack. While this repository is private, local verification is the merge gate. Run `moon run :check` and the Moon tasks of each crate/project the branch touches (`git diff --name-only origin/main...HEAD` names the files), and confirm that every command the pull request's Evidence names ran on the pushed head, or on a head whose diff to it touches none of that command's inputs; rerun the ones that did not. A red check goes to `Working`; rerun it once on `origin/main` and record whether it is red there too.
4. **Publish.** A single pull request squash-merges with its title as the commit subject, pinned to the head you checked:
   `gh pr merge <number> --squash --subject "<title> (#<number>)" --match-head-commit <pushed head>`.
   A stack lands with `gh stack merge <top pull request number> --yes --squash`, as [`$gh-stack`](../gh-stack/SKILL.md#the-stack-on-github) describes: the whole stack, unless the owner accepted only its lower part. Read `gh pr view <number> --json headRefOid` for every pull request before and after the merge to confirm each landed at the head you checked (keep those heads in case only the lower part lands; stop and tell the owner if a landed head differs). Name in the report each squash commit whose subject is not its pull request's title, which the repository's squash settings decide.
   If the merge fails with a conflict or head mismatch, go to `Reconciling`. Otherwise `git fetch origin` and continue to Close — concurrent commits from other sessions landing on `main` are normal.
   After only the lower part of a stack lands, bring the branches that remain back as `$gh-stack`'s After part of a stack lands says, with the heads you kept. They are a new stack: once `$implement`'s Acceptance lets it merge, it integrates from Check, with its own Verify on its own top.
5. **Close.** Every pull request that landed merged into `main`, the default branch, a stack's through `gh stack merge` too, so Quadratique marks `merged` every issue it names with `Refs: <KEY-n>`. Confirm each and set it to done as the [`$quadratique`](../quadratique/SKILL.md) skill's After the review says. The issues of the pull requests that remain stay open.
6. **Clean up.** Stop every process you started from the task worktree, by the process id you saved. Update the main checkout with `git -C /home/heb/GitHub/rustarrr pull --ff-only origin main`; when it refuses, stop and tell the owner. Then `git -C /home/heb/GitHub/rustarrr worktree remove .worktrees/<branch>` and `git -C /home/heb/GitHub/rustarrr branch -d <branch>`, unless part of a stack remains: its worktree and remaining branches stay.
7. **Release.** Once this repository has a release or container-build workflow on `main`, confirm every triggered workflow run passes (`gh run list --branch main`) before reporting done.

When the same step fails twice on one premise, write the premise down and test it before a third run.

A real finding while integrating accepted work, from a check or a review, is fixed on the task branch and reviewed before the merge continues. It keeps the acceptance unless it changes what a human sees or reads, which goes back to Awaiting-QA. A defect outside the task that blocks the merge is a found fix, as `$implement`'s States say.

Keep the integration log (below), then report once (Reporting).

## Integration log

From the first run that does not pass, keep the log as one comment on the task's
pull request, edited in place (`gh pr comment <number> --edit-last --body-file -`,
or a new comment the first time): one row per run (the pushed head, the step it
stopped at, each failed check and scenario, and whether it is red on
`origin/main` too), then each cause found and how it was fixed. A run that
passes adds nothing. The log is session context, so it never goes in the
repository.

Before diagnosing a verify failure, read the logs of the ten pull requests
merged most recently
(`gh pr list --state merged --base main --limit 10 --json number,title,comments`):
a check that failed for them too points at the test or the machine.

## Ask the owner only when

- the work needs a product decision;
- an external action is unavailable to you;
- the correction would change product behavior the owner has not asked for (a check red for a cause in the tree never qualifies, and a dependency advisory is always yours to correct);
- a landed pull request's merged `headRefOid` differs from the head you checked.

Ask one concrete question offering only paths you would carry out yourself. Never
hand the owner a check to run, rerun, waive, or bypass.

## Reporting

Report once, at the end, under 150 words, with no progress updates, narration, or menu of choices before it. Lead with whether it merged; then the pull request, each fix the merge needed with its pull request, and the resulting `main` commit. End with the numbered **Not done** list: anything still wrong with what it needs from the owner, and the task's `Scope` items that leave work out. The reply offers no further work.
