# ADR format

Never create an ADR unasked: offer an ADR in chat when all three bars below hold, write or
update a file only after the owner explicitly says yes, and keep it on `main` only after direct
owner review.

## Template

```md
# NNNN — {Short title of the decision}

Date: {YYYY-MM-DD}

## Context

{The forces and constraints that make a decision necessary.}

## Decision

{Why the owner chose this option, pointing to the code, spec, or README that owns what the system does.}

## Rejected alternatives

{Which real alternatives were rejected and why.}
```

- **NNNN**: monotonic four-digit numbering (never reuse a retired number).
- **Date**: the day the owner made the decision.
- **Decision / Rejected alternatives**: explain **why** the choice was made and which real
  alternatives were rejected, never duplicating what the code or spec already states. Length is
  set by that explanation, not by a word target.

Add a section only when the decision needs it, such as the options measured
before it. A decision that is not the owner's is a proposal: it stays in the PRD
or the conversation that raised it until the owner decides.

When a later ADR supersedes an earlier one, name the replaced number (`Replaces 0007.`) and mark or remove the retired file cleanly.

## Content boundary

Verify every repository claim against the current tree. Write the decision in
terms of enduring forces, not repository history: explain what the system must
do and which constraints shape the choice, rather than narrating what the code
used to do and how it was changed. Preserve the details that define the
decision.

Leave benchmark scoreboards, branch or commit logs, WIP status notes, rollout
notes, migration diaries, incident post-mortems, checklists, and speculative
follow-up designs out of ADRs — keep them in the pull request or in `research/`.
Never duplicate what the code or spec already states; an ADR records **why** a
non-obvious decision was made and which alternatives were rejected.

## When to offer a decision

All three of these must be true:

1. **Hard to reverse**: the cost of changing your mind later is meaningful
2. **Surprising without context**: a future reader will look at the code and wonder "why on earth did they do it this way?"
3. **The result of a real trade-off**: there were genuine alternatives and you picked one for specific reasons

If a decision is easy to reverse, skip it: you'll just reverse it. If it's not surprising, nobody will wonder why. If there was no real alternative, there's nothing to record beyond "we did the obvious thing."

Only the owner makes a decision. Offer it to the owner with the alternatives and
their trade-offs, and record it only once the owner has made it.

### What qualifies

- **Architectural shape.** "We're using a monorepo." "The write model is event-sourced, the read model is projected into Postgres."
- **Integration patterns between contexts.** "Ordering and Billing communicate via domain events, not synchronous HTTP."
- **Technology choices that carry lock-in.** Database, message bus, auth provider, deployment target. Not every library: just the ones that would take a quarter to swap out.
- **Boundary and scope decisions.** "Customer data is owned by the Customer context; other contexts reference it by ID only." The explicit no-s are as valuable as the yes-s.
- **Deliberate deviations from the obvious path.** "We're using manual SQL instead of an ORM because X." Anything where a reasonable reader would assume the opposite. These stop the next engineer from "fixing" something that was deliberate.
- **Constraints not visible in the code.** "We can't use AWS because of compliance requirements." "Response times must be under 200ms because of the partner API contract."
- **Rejected alternatives when the rejection is non-obvious.** If you considered GraphQL and picked REST for subtle reasons, record it; otherwise someone will suggest GraphQL again in six months.
- **A conflict in the canon.** Two sources of the canon disagree, and the owner decides between them, as `prd/canon.md` asks.
