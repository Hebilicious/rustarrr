---
name: code-review
description: "Review Implementation work before it merges to `main`. Use at `$implement`'s Review state."
---

# Code review

One cross-provider gate, run before work integrates into `main`. Once clear, the
orchestrator proceeds directly to `$razor`, `Reconciling`, and `$integrate` with
no human review wait. `$implement` owns its place in the order;
[Review](references/review.md) is the procedure.

A Stack takes the gate once, on its top branch, with `main` as the base.
Documentation work never takes it.
