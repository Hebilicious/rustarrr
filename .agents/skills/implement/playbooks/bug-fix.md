# Bug fix

**You own the cause.** Every line that ships traces to runtime evidence. A change
that "might help" is a hypothesis, not a fix: when the evidence refutes it, revert
what it motivated. The smallest change the evidence justifies ships.

1. Look for work that already fixes it: open pull requests (`gh pr list --state open --search <topic>`), then, after `git fetch origin`, branches (`git branch -a --list '*<topic>*'`) and commits (`git log --all --grep <topic>`). Build on it rather than beside it; ask before replacing it.
2. Reproduce it yourself on the surface where it was reported: a web app in a real browser, a CLI run as a user would, or an MCP/HTTP API called as a client would. A defect you found yourself is reproduced on `main` through the production entry point a user or caller reaches it by; one that no entry point reaches is not a bug, so its code changes as a refactor with no proof. A defect the task itself introduced and then fixed never reached `main`, so it needs no proof either. Ask the human only for something no surface you control can reach, and say what you tried.
3. Find the root cause with `$diagnosing-bugs`: form the hypotheses, take the split that rules out the most, and instrument instead of guessing. After two fixes on one premise fail, write the premise down and test it before a third.
4. When a cheap seam exists, add a proof of the bug with `$testing`. Writing it first and watching it fail (`$tdd`) is a choice, not a rule: the order of the commits does not matter. A proof that would also pass without the fix proves nothing: delete it rather than commit it.
5. Fix it at the cause. A guard is a fix only when the state it handles is legitimate.
6. Finish on the same reproduction passing on the same surface. "Inconclusive" or a different surface is not a pass; say so.
7. If the deciding fact took a deep dig, add the cheap always-on signal that would have shown it, or name it in the pull request.
8. `$implement`'s Working steps before Review, then Review.

**Reply:** what was broken, the root cause, the fix, and the failing-then-passing reproduction output verbatim.
