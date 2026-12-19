# Refactor

**You own the contract. The structure changes; the behavior does not.** A
bug or a missing feature the refactor reveals is fixed in its own branch, as
[problems a task finds](../SKILL.md#problems-a-task-finds) says.

1. Pin the behavior first: run the existing evidence before any structure moves. Where none covers the area, the pin is an equivalence script under `.tmp/` that compares the output before and after, never a committed test. Type check and lint are not a pin.
2. Name the structure the code is missing and the target shape. The reshape must delete branches, layers, or invalid states, not add indirection.
3. Subtract first: delete dead code, one-caller wrappers, and redundant validators before introducing the new shape.
4. Move in small steps, each keeping the pin green. Migrate every caller and delete the old API in the same change; no compatibility path.
5. Prove behavior is unchanged on the real artifact: the same evidence before and after, or the equivalence script's output. Add no new proof for unchanged behavior.
6. Keep it only if reader load dropped somewhere: fewer layers to trace or less state to hold. Otherwise revert it.
7. `$implement`'s Working steps before Review, then Review.

**Reply:** the structure that changed, the pin and its result before and after, the reader-load change, and what you reverted.
