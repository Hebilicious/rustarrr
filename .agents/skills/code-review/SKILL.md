---
name: code-review
description: "Review Implementation work before it leaves the authoring session: before every human QA handoff. Use at `$implement`'s Review state."
---

# Code review

One gate, run before the work reaches a human or `main`. The human sees reviewed
work, and acceptance goes straight to integration. `$implement` owns its place in
the order; [Review](references/review.md) is the procedure.

A Stack takes the gate once, on its top branch, with `main` as the base.
Documentation work never takes it.
