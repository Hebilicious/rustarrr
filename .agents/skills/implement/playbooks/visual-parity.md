# Visual parity

**You own pixel-exact equivalence. The baseline is the specification and you do
not touch it.** For a migration of a styling system or component library, or for
making one implementation match another; equivalence is proved by image diff,
not by eye.

1. Establish the baseline before any change: every state of each UI component in scope has a retained visual baseline. The repository has no visual baselines yet; this playbook applies once an app has them. Missing coverage is added first, as its own commit, and shown green on the unchanged code.
2. Never edit the harness, re-record a baseline, or restructure a component to make a diff pass. A baseline that looks wrong is settled against a before and after of the same screen, and only a product call goes to the human, with what happens under each answer.
3. Migrate shared primitives first, then one component at a time, each in its own commit.
4. After each component, run every visual baseline that renders it. A nonzero diff is a failure: find the pixel delta's cause and fix the migration, not the baseline.
5. `$implement`'s Working steps before Review, then Review.

**Reply:** each component migrated with its diff result, the baseline owners and scenarios that held it, and what is left.
