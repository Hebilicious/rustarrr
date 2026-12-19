---
description: |
    Stacked pull requests: split multi-part work into branches with one pull request each, record the chain with gh stack, link them on GitHub, and keep every branch up to date by merging up, never rebasing. Use when creating a stack or adding a layer, after part of a stack lands, when dropping or moving a layer, when a lower branch changes or main moves under a stack, when a merge-up hits a conflict, or whenever a user mentions a stack, branch layers, or dependent PRs.
name: gh-stack
---
# Stacks

A stack is an ordered chain of branches rooted on `main`, each with one pull request based on
the branch below it, so a reviewer sees only that layer's diff. It is printed trunk first:

```
(main) <- rustarrr-parser <- rustarrr-decision <- rustarrr-cli
```

Left is the **bottom**, right is the **top**. `rustarrr-parser` merges first, `rustarrr-cli`
last. Foundational work belongs at the bottom, code that depends on it above. For how to choose the
layers, read `references/stack-design.md`.

Until the stack lands, its history only grows: every change reaches the branches above it as a
**merge**, so a conflict is resolved once, in the branch where it arises, and the branches above
inherit the resolution. Integration lands each pull request as one squash commit, so a branch's
history never needs to be clean. The one rewrite is GitHub's: when only the lower part of a stack
lands, GitHub rebases the branches that remain (see [After part of a stack
lands](#after-part-of-a-stack-lands)).

## Setup

```bash
gh extension install github/gh-stack
```

`gh stack` records the chain in the clone's Git directory (`gh-stack` beside the other Git
metadata). Use it for that record and for moving between branches (`init`, `add`, `view --json`,
`checkout`, `up`, `down`, `top`, `bottom`), and on GitHub to link the pull requests (`link`), land
them (`merge`) and unlink them (`unstack`).

## Merge up

**Merge up** brings every branch of the stack up to date, bottom to top, and pushes them all at once.
The repository has no script for it yet, so run it by hand, in the stack's worktree, with a clean tree:

```bash
git fetch origin
gh stack view --json                  # the branches, bottom to top
git switch <bottom> && git merge origin/main
git switch <next> && git merge <bottom>
# ... each branch merges the one below it, up to the top
git push --atomic origin <bottom> <next> ... <top>
```

Leave out a bottom branch whose pull request GitHub records as merged
(`gh pr view <branch> --json state`): it has landed, and the branch above it merges `origin/main`
instead. The merge-up is done when every branch contains the one below it
(`git merge-base --is-ancestor <below> <branch>` exits 0 for each pair), the bottom contains
`origin/main`, and the atomic push succeeded.

## Create a stack

Create the stack before writing files, then put one dependent concern in each layer, bottom to top:

```bash
gh stack init --base main rustarrr-parser  # create the bottom branch and record it on master
git add ... && git commit -m "feat(rustarrr): parse release names"
gh stack add rustarrr-decision                # next layer, branched from the current one
git add ... && git commit -m "feat(rustarrr): score releases against profiles"
git push --atomic origin rustarrr-parser rustarrr-decision
gh pr create --base main --head rustarrr-parser --title "feat(rustarrr): parse release names" --body-file <file>
gh pr create --base rustarrr-parser --head rustarrr-decision --title "feat(rustarrr): score releases against profiles" --body-file <file>
gh stack link <bottom pr number> <next pr number>   # bottom to top; prints the stack's number
```

Pass `--base main` every time, so the record never depends on what `gh` takes as the default. Each
pull request gets its own body with its own `Refs: <KEY-n>` line; the top one carries the task's
`$pr` body. Branch names are verbatim.

## Change a lower branch

A change, such as a review fix, is a new commit in the branch that owns the code:

```bash
gh stack checkout rustarrr-parser      # or: gh stack down
git add ... && git commit -m "fix(rustarrr): preserve disambiguating series year"
```

Then merge up, as above. Merge up too when `main` has moved.

## A conflict

A merge-up stops at the first conflict and pushes nothing. Resolve it in the branch being merged
into, once:

```bash
# git switch <branch> && git merge <below> reported a conflict
# resolve each file from its sources, as $implement's Reconciling describes
git add ... && git commit --no-edit
```

Then continue the merge-up from the next branch above, and push every branch at once at the end.

## The stack on GitHub

Pull requests open with `gh pr create`, and branches go out through `git push`. Then link the pull
requests, bottom to top, so that each one shows the whole stack on GitHub:

```bash
gh stack link <bottom pr number> ... <top pr number>   # a new stack; prints its number
gh stack link <stack number> <new pr number>           # a layer added later
```

Pass pull request numbers: given a branch name, `link` pushes it and opens a pull request itself.
Linking changes no base or head, skips a pull request already in the stack and never removes one,
so running it again with every number is safe. The stack on GitHub keeps the pull requests that
have merged: name them too, since `link` refuses a list that leaves a member out and needs at
least two numbers. It is done when it exits 0 and prints the stack's number, or says the stack is
already up to date.

A linked stack lands only through `gh stack merge`, which [`$integrate`](../integrate/SKILL.md)
runs; `gh pr merge` refuses a linked pull request.

- `gh stack merge <pr number> --yes --squash` merges every pull request from the bottom up to that
  one, all or none, as one squash commit each on `main`, bottom first.
- It takes no head to pin: it merges whatever each branch holds when GitHub runs it.
- Each commit's subject and body follow the repository's squash settings
  (`gh api repos/{owner}/{repo} --jq '.squash_merge_commit_title, .squash_merge_commit_message'`).
  The subject is the pull request's title, as `AGENTS.md` requires, only when the title setting is
  `PR_TITLE`; with `COMMIT_OR_PR_TITLE`, a pull request of a single commit lands under that
  commit's message. `gh stack merge` takes no subject: to land a pull request under another
  one, change its title before the merge.
- When it stops below the top, GitHub rebases the branches that remain, force-pushes them and
  retargets the next pull request onto `main`.

`submit`, `push`, `sync`, `rebase` and `modify` stay unused: they rebase the stack, open pull
requests with generated titles, or prompt.

## After part of a stack lands

GitHub's rebase leaves each remaining local branch apart from its remote. Bring them back before
any other work on them. First commit the edits `git status --porcelain` shows, on the branch they
are on, and `git fetch origin`. Then, for each remaining branch, bottom to top, with `<before>` the
head `$integrate`'s Publish read for it just before the merge:

```bash
git switch <branch>
git rev-list --reverse --first-parent --no-merges <before>..<branch>   # its unpublished commits
```

- An empty list means the branch holds nothing that was not pushed: `git reset --hard origin/<branch>`.
- A list carries over onto the rebased branch, kept in a backup branch until it is there:

  ```bash
  git branch <branch>-unpublished
  git reset --hard origin/<branch>
  git cherry-pick <the listed commits, in order>   # a conflict: resolve as in A conflict, then --continue
  git branch -D <branch>-unpublished               # once the cherry-pick has finished
  ```

When `<before>` is not known, reset nothing and tell the owner. Unpublished merges stay behind; the
merge-up makes them again. Recovery is done when each remaining branch is `origin/<branch>` plus its
carried commits (`git rev-list origin/<branch>..<branch>` lists exactly those, and
`git rev-list <branch>..origin/<branch>` lists nothing). Then merge up.

## Drop or move a layer

Afterwards the local record, each pull request's base and the stack on GitHub agree. `link` only
adds pull requests, so the stack is unlinked first and linked again:

1. `gh stack unstack`, on a branch of the stack, unlinks it on GitHub and drops the record. It is
   done when `gh stack view --json` no longer prints the stack. When it still does, GitHub kept a
   pull request that is queued for merge or set to auto-merge, and with it the whole stack: stop
   and tell the owner.
2. `gh stack init --base main <bottom> ... <top>` records the new order with the existing branches.
3. A dropped layer's change that the branches above still hold leaves through `git revert` of each
   of its own commits (`git rev-list --first-parent --no-merges <branch below>..<dropped branch>`)
   in the lowest branch above it. A moved layer is a dropped one whose change is committed again in
   the branch where it now belongs. Then merge up.
4. `gh pr edit <number> --base <branch below>` points each pull request at the branch now below it,
   `main` for the bottom. A dropped layer's pull request closes with `gh pr close <number>` unless
   the owner keeps it.
5. Link the pull requests again, bottom to top, as [The stack on GitHub](#the-stack-on-github) shows.

It is done when `gh stack view --json` lists the branches in the new order, each
`gh pr view <number> --json baseRefName` names the branch below it, and `link` printed the stack's
number.

## Merging

Merging a stack is [`$integrate`](../integrate/SKILL.md)'s job. Its Check and Verify steps run once,
on the top branch, and its Publish step lands the linked stack whole with `gh stack merge`, one
squash commit for each pull request. Only the lower part lands when the owner accepted only that
part; what remains is then a new stack.

## Non-interactive use

Under a PTY, `gh stack` opens prompts and full-screen views that block forever. Always pass:

| Run | Instead of |
|---|---|
| `gh stack view --json` | `gh stack view` |
| `gh stack init --base main <branch>...` | `gh stack init` |
| `gh stack add <branch>` | `gh stack add` |
| `gh stack checkout <branch>` | `gh stack checkout` |
| `gh stack up` / `down` / `top` / `bottom` | `gh stack switch` |
| `gh stack merge <pr number> --yes --squash` | `gh stack merge` |

`gh stack view --json` prints `trunk`, `currentBranch`, and `branches[]` with each `name` and its
`pr` when one exists. Its `needsRebase` flag measures the rebase workflow this repository does not
use; whether a branch contains the one below it is what a merge-up settles.

## Constraints

- Stacks are strictly linear: one parent, at most one child. Use separate stacks for parallel work.
- To reorder or drop a layer, follow [Drop or move a layer](#drop-or-move-a-layer).
- A branch in two recorded stacks makes `gh stack` exit 6; check out a branch only one stack holds.
- Exit 8 means another `gh stack` process holds the stack record's lock; retry after a few seconds.
