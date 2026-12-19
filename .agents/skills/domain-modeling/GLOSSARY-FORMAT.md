# Product glossary format

A product's vocabulary lives in its PRD, in one `## Glossary`
section. Add the section when the PRD's first term is settled.

## Structure

```md
## Glossary

### {Cluster}

**Issue**:
One unit of work an agent can claim, with its blockers and its history.
_Avoid_: ticket, task, card

**Claim**:
An agent's exclusive hold on an issue, recording the agent, the branch and the worktree.
```

## Rules

- **Be opinionated.** When multiple words exist for the same concept, pick the best one and list the others under `_Avoid_`.
- **Keep definitions tight.** One or two sentences max. Define what it IS, not what it does.
- **Only include terms specific to this product.** General programming concepts (timeouts, error types, utility patterns) don't belong even if the product uses them extensively. Before adding a term, ask: is this a concept unique to this product, or a general programming concept? Only the former belongs.
- **Group terms under `###` subheadings** when natural clusters emerge. If all terms belong to a single cohesive area, a flat list is fine.
