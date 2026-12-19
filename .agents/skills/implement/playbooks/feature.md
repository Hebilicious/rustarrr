# Feature

**You own the design.** Name the data shape before any logic.

1. Look for work that already does it: open pull requests, branches, and commits on the topic, as the Bug fix playbook's step 1 shows. Build on it; ask before replacing it.
2. Name the data shape and the module that owns it, and choose its structure: a state machine over booleans, a table over branching, a typed model over repeated shape assumptions. For a machine, follow the lifecycle its PRD gives.
3. When several shapes are valid or the question is about feel, settle it with the Prototype playbook instead of asking. Where [`$implement`'s Design first](../SKILL.md#working) applies, write the settled design in the issue before step 4.
4. Build in vertical slices, each ending in a check, with `$tdd` where a cheap seam exists and `$testing` for what to retain.
5. Prove it on its real surface: a real browser for anything a web UI shows, the real CLI/MCP command or stored value otherwise.
6. `$implement`'s Working steps before Review, then Review.

**Reply:** what changed for the user, the data shape and why, the evidence, and open decisions.
