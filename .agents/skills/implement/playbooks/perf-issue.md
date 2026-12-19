# Perf issue

**You own the measurement.** Every change ties to a number measured before and
after on the same operation; reading the source is not measuring. Sustained work
toward a target is `$hillclimb`.

1. Name the operation and the output it must still produce. Capture the baseline on the real path: the program under production configuration (a release build, data of realistic size, such as rustarrr parsing the house's release corpus or running on the Pi) for anything the owner or an agent waits on, and the task itself, run as its gate runs it, for a check or a tooling task.
2. Vet the baseline with the seven questions of [`$benchmark-checklist`](../../benchmark-checklist/SKILL.md) before you plan from it: name what limits it, and rule out errors, cached or skipped work, and an untuned side.
3. Try fixes in this order and stop at the first that meets the need: don't do the work; don't do it again; do less; do it later; do it when the user is not waiting; do it concurrently; do it cheaper.
4. One change at a time. Measure after each, with the same command and alternating runs; keep it only when it moves past the run-to-run range and the output is unchanged. Revert the rest.
5. Verdict: faster, slower, no measurable difference, or inconclusive. Inconclusive or a different surface is not a pass.
6. `$implement`'s Working steps before Review, then Review. The pull request reports one primary number, `before → after`, with its unit.

**Reply:** the operation, the baseline and the final number with their run counts and ranges, the limiter, output parity, and what was reverted.
