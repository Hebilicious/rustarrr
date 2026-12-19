---
name: testing
description: Govern repository tests and evidence. Use for any task involving tests, fixtures, property tests, fuzzing, models, browser evidence, test infrastructure, performance, or verification.
---

# Testing

A **Promise** is an independently stated public behavior, invariant, integration contract, appearance requirement, or reproduced regression. Retain one proof at the cheapest public **Test Seam** that observes it completely. Different layers, files, assertions, and failure messages do not create separate Promises.

Code-form filesystem paths in this skill and its references are repository-root-relative.

A **Domain** is the user outcome or business rule that owns the Promise; runner and seam names are not Domains. A proof lives in the project that owns its Promise, where Moon or its runner declares it. Keep retained Visual baselines beside their proof or where the runner requires them. Reusable runner mechanics live in one support directory beside the proofs that use them.

Choose the seam, where the proof observes, by the risk:

- **Headless:** rules through a public Rust, TypeScript or Python interface: a release parser, a Rego scoring policy, a subtitle guard.
- **Component:** rendered behavior and accessibility in a web UI (such as the remote PWA), in a real browser when layout, computed style, fonts, focus treatment, motion, or a retained screenshot carries the Promise.
- **Integration:** one production boundary or adapter, at whichever runner reaches it: an AcidCat surface (`acid-cat conform`), a SurrealDB query, an indexer or download client adapter.
- **Journey:** a multi-step public workflow through an app's UI. Read [Journeys](references/journeys.md).
- **Visual:** an appearance requirement proved by a retained screenshot assertion or baseline. Visual evidence is Publication-only, not Candidate Journey or Integration evidence.

These descriptions route each Promise to one seam; they are not a coverage matrix.

## Technique

Choose the technique by what the Promise says, before you write the proof. A Promise about every input, every sequence of events or every state takes a technique that searches that space: examples check only the cases they name.

| The Promise says | Technique |
| --- | --- |
| This input gives this result: a reproduced regression, a worked case from a source, a contract between two parts. | **Example:** one input and its stated result, such as a corpus release case or an API fixture. |
| Something holds for every input: a round trip, a result that no order or spacing changes, two implementations that agree, a key, an equality or a fingerprint under which two things are the same, a reader that no input crashes or hangs. | **Property:** generated inputs checked against the invariant or against an oracle. Use **`proptest`** / **`cargo-fuzz`** for Rust and **`fast-check`** for TypeScript. |
| Behaviour that depends on state and an event stays right over every sequence of events. | **Model-based:** generated sequences of events run against the implementation and a small model of its states, compared after each event (using **`proptest`** state-machine tests in Rust, or **`fast-check`** in TypeScript). The model is the one [`$model-with-state-machines`](../model-with-state-machines/SKILL.md) names. |

Fuzzing is one way to generate a Property's inputs, not a technique of its own. Two choices shape a generator, and they combine:

- **What the inputs are made from:** a structured generator for well-formed inputs; mutations of real inputs for a reader that must survive malformed ones, or for code a sanitizer watches.
- **Whether execution feedback steers it:** coverage guidance keeps the inputs that reach new code. Use it with either source where random inputs rarely get past the first checks.

A Property and a Model-based proof check the inputs they generate; a Model check covers every state inside the bounds of its model; a Proof covers every path. Keep the input a generated proof fails on as a fixed case of that proof, not as a second proof.

A Model check and a Proof observe a model or the code's text, not a run: they name that model or function where another proof names its seam.

## Classification

**Importance** is what a regression in a proof's Promise would cost a user, not how hard it is to test. The Standards reviewer of `$code-review` ranks each new or changed proof by it:

- `i0` **Wrong answer or breach.** A secret reaching an agent or a public repo; access and authentication boundaries; data loss or corruption in `~/Media` or a database; release and merge-gate integrity; a harness that would report a failure as green.
- `i1` **A primary workflow breaks.** A grab, import, subtitle guard, AcidCat surface, cluster deploy check, or a core contract between parts of the system stops holding.
- `i2` **A secondary path breaks.** Recovery, retry, cancellation, disposal, a secondary feature, or a failure the user can work around.
- `i3` **Navigation, layout or developer experience.** Browser history and deep links, focus, scrolling, loading presentation, local development tooling.
- `i4` **Cosmetic.** Appearance, animation, spacing and copy, including every Visual baseline.

Rank the Promise by its own worst outcome, even when a cheaper seam also proves part of it. Tooling ranks by what its failure lets through: a gate or harness whose failure would let a red change merge or publish, with nothing else to stop it, is `i0`; one whose failure stops the run loudly, or delays a signal another gate still gives, is `i3`.

A proof's **provenance** is where its expected value came from, and so what a red run means. A proof whose value is verified or is an assumption says which where it states the value: in its name, in its fixture's description, or beside the value.

- **Verified: an outside source.** The value was read from a published format or documentation, a cited source, or a measurement, and the proof names the source. Red means the code is wrong or the source changed: read the source before touching the value.
- **Assumption: an input no source publishes.** Red may mean the assumption moved. The proof does not claim to reproduce an outside source.
- **Neither, when the proof says nothing:** the repository stated the Promise itself, whether from a request, a report, a review or a hand-composed fixture. `git log` says who asked. Claim verified only for a source you can name.

**Routing-free** rendered evidence runs as a component test in a real browser; a whole-browser test is reserved for evidence that needs navigation or routing. Reaching an application route, changing route or URL, browser history, a deep link, query or hash state, a move between application views that the proof must make through the application, and a real external boundary such as the built bundle, a worker runtime, or a remote server each require navigation or routing. Everything else renders its own surface in a component test. This chooses the runner for evidence you author or move; it does not reclassify a retained in-process proof, such as a component test that drives the history API itself.

A proof states its observable expectation where its reader sees it: a helper adds no hidden expected value.

Keep fixture construction proportional to the Promise: prefer small, representative data with provenance over complete applications, full live libraries, or browser environments that the proof does not exercise. A **Probe** is disposable Development evidence, not a retained proof. Mark saved Probe source with `.probe.` in its filename or a standalone `@probe` comment, delete that source before handoff, and keep its output under `.tmp/`.

## Worthless tests

Judge these when a proof is written or reviewed. They never clear a red run: a proof that turns red is read, as Reliability says. Delete a proof, and do not write one, when any of these holds:

- **It restates the implementation.** Its expected value is read from, derived with, or copied from the code under test: a constant compared to itself, a list compared to the list, a mock asserted to return what it was told. Expect a literal from an independent source, or an invariant the code under test does not compute.
- **A correct change would make someone edit it.** It pins wording, layout geometry, call counts, ordering, exact option lists, which controls a surface shows, source text, selectors, generated metadata, line counts, coverage, or internal structure. A retained Visual baseline is the exception: re-recording it for an intended appearance change is its job.
- **It tests only third-party code.** Remove our code and it still passes. A proof of our own patch to a dependency tests our code.
- **It would still pass with every import returning `undefined`.**
- **Another proof already fails for the same defect.** Keep the one at the cheapest seam and delete the other. One proof per failure a user can see: a second crop, viewport, entry point, or retry variant of the same failure is the same defect.
- **It proves a defect nobody can reach.** No production caller reaches it, or it fails only through a fault the test injects that production cannot produce.
- **It guards choreography instead of an outcome.** The order of queued writes, which caller a late settlement reaches, that disposal awaits cleanup, that a lease or connection is released, which document owns navigation. Prove the outcome the user sees once; the machine, type, or lint rule that owns the sequencing carries the rest.

When no cheap seam observes a change, verify it on its real surface and report that. No proof beats a bad one.

## Waiting

Evidence must pass on a machine that is busy running every other gate, so no
proof depends on how fast work happens:

- Wait for the observable condition, never for a duration. A component wait polls
  the condition with one shared helper in the support directory, never with a
  helper that advances fake timers while it polls, as Vitest's `vi.waitFor` does.
- Never block on a network event the application may not produce: a response to
  a request the browser can abort, `networkidle`, or a request the application
  may retry. Wait for the user-visible outcome it leads to, and observe network
  facts without awaiting them.
- A deadline is a hang guard, far above healthy latency, so that a hang becomes a
  failure with a trace. It is never a pace, and never `0`: an unbounded wait
  stops a release for as long as it hangs. Reject a zero timeout in evidence and
  in runner configuration; a lint rule holds it once the repository has one.
- A measured duration is diagnostic. It belongs in the failure message that
  explains a missing observable, never in an expectation. Reject an elapsed-time
  comparison against a millisecond budget in evidence; a lint rule holds it once
  the repository has one.
- A shared resource inside one Moon run is serialized by a Moon `mutex`, so Moon
  queues its users instead of letting them race a lock wait. The machine is the
  resource every heavy gate shares, and a `mutex` does not reach across
  worktrees or sessions. The repository has no gate that serialises heavy runs across
  sessions yet: before a Release, a whole Candidate run, or a browser suite,
  check that no other session's suite is running on the machine, and wait for
  it to finish.

A failure that appears while another gate shared the machine is evidence of the
contention, not of the candidate: rerun it alone, and never edit a
deadline or the proof for it. A failure that appears under load in a run alone
is a defect in the proof, corrected by these rules, never by a retry or a
longer pace.

## Reliability

A red proof exists to be read, not edited. Evidence must fail only for a reason
a candidate controls, so that the diff which turns it green is the product
change:

- Never relax, widen, or delete an expectation, a budget, or a proof to make
  a suite pass. A proof that cannot be made deterministic for a reason the
  candidate controls is removed with its Promise reported, not weakened.
- Never add a retry. A proof that needs one is a defect in the proof; `retry: 0`
  is the policy in every runner configuration.
- Never assert a duration, a frame interval, a percentile of either, or a
  deadline that a loaded machine misses. Assert the observable outcome instead,
  and keep the measurement as diagnostic text.
- Keep the suite fast enough to run many times: a proof that costs minutes for
  one observable is replaced by the cheapest seam that observes the same
  Promise, and evidence that no Promise needs is deleted.

## Work

- **Review:** reject evidence that matches any Worthless tests rule, and retained evidence without an independent Promise and changed Moon tasks without complete input closure. Report ownership and proposed deletions, and each proof's placement, seam and technique. Do not edit or run tests unless asked.
- **Change:** locate the existing proof that owns the Promise before authoring. Amend that proof, or state the independent Promise that requires a new one; adding another layer or runner does not justify another proof. Decide what to retain, delete, or add within scope. For a retained proof, name the Promise, Domain, seam and technique, then, once Moon owns evidence, verify its Moon owner, lifecycle tag, and complete input closure before authoring. When a proof reproduces a bug or its expectation changes, show it red once before the change, then run the identical focused selection green. Remove superseded evidence and Probes in the same change. A move or deletion alone needs no red.
- **Run or diagnose:** use the narrowest selection: the runner itself with a name filter; once evidence runs as Moon tasks, its Moon target to report or diagnose a suite. Report the selection, the result, and each new or changed proof's time from that one focused run.

Read [Journeys](references/journeys.md) completely for Journey work. Read [Execution](references/execution.md) completely before authoring retained evidence, running tests, or changing Moon ownership, browser cost, test infrastructure, or verification lifecycle.
