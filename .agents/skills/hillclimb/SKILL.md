---
name: hillclimb
description: "Improve one measurable metric against a target through a loop of one change, one measurement, keep or revert. Use for sustained parity, accuracy, performance, memory, or size work (such as rustarrr parser/decision oracle parity or Pi memory budgets); a one-off bug fix is `$implement`'s Bug fix."
---

# Hillclimb

One change, one measurement, keep or revert. Never stack untested changes, and
never claim a win from reading code.
[`$benchmark-checklist`](../benchmark-checklist/SKILL.md) governs every
comparison.

1. **Fix the target.** Reproduce the user's complaint on a realistic case: the
   data size, history, and state that move the result. If nothing reproduces it,
   fix the reproduction before climbing. Name one metric, the direction that
   counts as better, and a stop predicate that pairs a target with a minimum
   number of attempts, such as "at least 30% below baseline and at least 10
   attempts". Use the user's numbers when given.
2. **Freeze the harness.** One repeatable command emits the metric, sampled
   enough to clear the noise (the median of several runs, never one run), with
   output parity checked on every run. Prefer an existing benchmark task; the repository has none
   yet, so until it has, write the harness as one script under the task
   worktree's `.tmp/` and record its command in the log. Show it
   separates the target case from easier ones, and make it print its error
   count and a count of the work done, such as corpus releases checked. Vet it with the
   questions of `$benchmark-checklist`, then stop changing it. Record the
   baseline and a green run of the regression gate: the focused evidence that
   must keep passing.
3. **Open the log** with `$show-me-your-work`. Each attempt is a row: the
   hypothesis in `decision`, the mechanism in `why`, before → after and the gate
   result in `evidence` and `result`, and `kept` or `reverted`. Read the log
   before each attempt.
4. **Loop, one hypothesis at a time.** Name the mechanism each hypothesis acts
   on ("the parser resolves resolution-only anime titles to HDTV-<res> instead of
   unknown"), not "try tweaking regexes". For a performance metric, order hypotheses by the
   performance mantras, cheapest first: don't do it; do it, but don't do it
   again; do it less; do it later; do it when they're not looking; do it
   concurrently; do it cheaper. Measure before and after with the frozen harness and
   run the gate. Keep a change only when the metric moves past the noise, the
   output matches, and the gate is green; otherwise revert it in full. Commit
   each kept change on its own, staging only its files. Independent hypotheses
   may run in parallel subagents, each in its own worktree. A subagent runs the
   regression gate of its own hypothesis; the long verification of the whole
   (the project's full Moon tasks and the runs `$integrate` names) runs once,
   on the merged result, by whoever merges it. Start only as many subagents as the heaviest check they
   run leaves room for: a check that takes every core runs alone, and a second
   one beside it makes both wait.
5. **Push past the first plateau.** After several rejects in a row, change
   category, combine near-misses, re-read the source, or try something more
   radical before concluding the hill is climbed. Correctness and simplicity outrank the
   number: revert a win that changes behavior, and keep a simplification that
   holds the number.
6. **Stop** when the predicate holds, or when the remaining ideas cost more than
   they could win. Do not relax the predicate to meet it, and do not quit while
   cheap untried hypotheses remain; when stuck, say so. Then continue in
   `$implement`'s Review with the kept commits in the order they landed.

**Reply:** the metric and target, baseline → final with the percent change,
attempts kept and reverted, each kept change on one line, the log path, and the
next idea worth trying.
