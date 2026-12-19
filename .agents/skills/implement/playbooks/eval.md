# Eval

**You own the experiment.** Test how a change to agent instructions changes agent
behavior before it merges, when the human asks for it or the change is large
enough that its effect on agents is in doubt.

1. Name the change under test and the behavior that counts as better. Write a rubric of three to six criteria for the judge only.
2. Write scenarios as ordinary requests a human would send, built from real friction in past sessions. No words that reveal the experiment (eval, test, judge, candidate, compare) in any prompt, path, or directory name the candidates see.
3. Create two detached worktrees with neutral names, one at the base and one at the change, so each session loads only its own `AGENTS.md`.
4. Run each scenario once per worktree in a fresh session started there (`claude -p --permission-mode plan "<prompt>"`), in the background, and wait for them to finish. A scenario that names state the checkout lacks says to treat it as real.
5. Shuffle the two answers per scenario under labels A and B, keep the key apart, and have a judge score them against the rubric: a fresh subagent that sees only the rubric and the two labelled answers. A judge from a different model family than the candidates is preferred when the token budget allows it, not required.
6. Read every answer yourself. Remap the scores with the key; a total summed across scenarios before remapping means nothing. Where you disagree with the judge, suspect the rubric first.
7. Fix what the answers show is missing or wrong in the change, and rerun only the scenarios it affects.

**Reply:** the change, the rubric, the scores per scenario remapped to base and change, the behaviors that differed, the gaps found and how they were fixed, and the method's limits.
