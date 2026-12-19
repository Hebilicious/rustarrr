---
name: tdd
description: Test-driven development. Use when the user asks for TDD, a failing test, or red-green-refactor, or when a bug or behavior has a cheap local test seam.
---

# Test-Driven Development

TDD is a red → green loop in vertical slices, used where a cheap seam exists. Follow `$testing` for evidence retention, placement, and lifecycle.

When exploring the codebase, read the vocabulary of the area (the device or project README and PRD, such as `hebmedia/rustarrr/PRD.md`) so test names and interface vocabulary match the project's domain language.

## When it applies

Use it when the behavior has a cheap, established seam: an existing runner reaches it with small data and no new harness. When the only seam needs broad harness setup, brittle mocks, a new end-to-end path, or large fixtures, skip the loop and verify on the real surface, as `$testing` says.

## What a good test is

Tests verify behavior through public interfaces, not implementation details. Code can change entirely; tests shouldn't. A good test reads like a specification: "user can checkout with valid cart" tells you exactly what capability exists, and it survives refactors because it doesn't care about internal structure.

See [tests.md](tests.md) for examples and [mocking.md](mocking.md) for mocking guidelines.

## Seams: where tests go

A **seam** is the public boundary you test at: the interface where you observe behavior without reaching inside. Tests live at seams, never against internals.

Select the seam from the requested contract and repository architecture. Ask the user only when the choice would materially change the public contract.

When the shape of that interface is itself in question (how deep the module is, where the seam belongs, what the interface should expose), use `$codebase-design` for the vocabulary. It is the shared source of the module, interface, depth, seam, adapter, leverage and locality terms, and it is a reference to consult, not a session to run.

## Anti-patterns

- **Worthless tests**: anything `$testing`'s Worthless tests rules name, such as an implementation-coupled test that breaks on a refactor while behavior holds, or a tautological one whose expected value restates the code. [tests.md](tests.md) shows examples.
- **Horizontal slicing**: writing all tests first, then all implementation. Bulk tests verify _imagined_ behavior: you test the _shape_ of things rather than user-facing behavior, the tests go insensitive to real changes, and you commit to test structure before understanding the implementation. Work in **vertical slices** instead: one test → one implementation → repeat, each test a **tracer bullet** that responds to what the last cycle taught you.

## Rules of the loop

- Use a Probe when the seam, harness, or expected observation is still being discovered. Use a retained proof directly when the Promise and seam are established. Deliberately retain or discard every tracer bullet; exploratory cycles do not accumulate retained evidence.
- **Red before green.** Write the failing test first and watch it fail for the intended reason, then write only enough code to pass it. Don't anticipate future tests or add speculative features.
- **One slice at a time.** One seam, one test, one minimal implementation per cycle.
- **Refactoring is not part of the loop.** It is its own unit of work, [`$implement`'s Refactor playbook](../implement/playbooks/refactor.md), not part of the red → green implementation cycle.
