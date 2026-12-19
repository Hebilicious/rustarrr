---
name: model-with-state-machines
description: MUST be used when writing, changing, reviewing, or auditing code whose outcome depends on both current state and an event, in any layer — Rust crates and daemons (such as rustarrr or aircon), TypeScript services and web apps, Python tools, adapters, tooling and scripts — and inside an existing state machine, including when that behavior emerges inside an otherwise unrelated task. Triggers include async work that can be superseded, cancelled, fail, or settle late; timers, debounce, autosave, and polling; optimistic updates; pointer, drag, and multi-step interactions; lifecycle, disposal, and owned handles (workers, maps, AbortControllers, subscriptions, child processes); retries and recovery; writes that span two stores or a store and a cache; queues and concurrency; and flags, status strings, nullable fields, request counters, or machine context fields that encode modes. Model states and events first, then choose the smallest clear implementation for the project's established ecosystem.
---

# Model with state machines

Treat state machines as a modeling paradigm, not only as state-management or
workflow infrastructure.

## Model the behavior first

Before choosing a tool:

1. Name the meaningful states or modes.
2. Name the events that can occur.
3. Identify events whose validity or meaning depends on the current state.
4. Identify invalid combinations represented by flags, nullable values, or
   status strings.
5. Account for ordering, duplication, cancellation, timeout, retry, late
   settlement, recovery, and disposal.
6. Identify nested, parallel, queued, or communicating behavior.
7. Identify resources acquired and released by each state.

Use a state machine when correctness depends on both the current state and an
event.

Common state-machine candidates include:

- ordered, multi-step interactions;
- application and entity lifecycles;
- protocols and handshakes;
- async work with failure, cancellation, timeout, or retry;
- transactions, rollback, reconciliation, and recovery;
- queues, schedulers, workers, and communicating actors;
- authentication, connection, and synchronization behavior;
- editors, media, games, devices, and other event-driven entities;
- state-dependent commands and temporal business rules.

Look for implicit machines expressed as:

- scattered conditionals or repeated switches;
- several booleans with invalid combinations;
- nullable fields and status strings encoding modes;
- watchers and callbacks coordinating phases;
- duplicated transition guards;
- request IDs suppressing stale async results;
- cleanup spread across success, failure, and cancellation paths;
- an ordered write across two stores, or a store and a cache, with no state
  for the step that succeeded before the next one failed;
- an optimistic value shown before its write settles, with no failed state;
- a handle (worker, map, timer, AbortController) kept after it broke or was
  disposed;
- inside an XState machine: context fields valid only in some states, root
  handlers that branch on `matches(...)`, and IDs compared to drop results
  that the machine could cancel instead;
- around an XState machine: a facade, Vue ref, or closure that re-checks its
  guards or tracks its modes beside it.

A machine count is never the target.

## Review and audit

A review or audit covers every file in its scope, whatever the task's topic.
Classify each place that shows a sign above as one of: an explicit machine
that owns the behavior, presentation or data state the sections below leave to
plain code, or an implicit machine. Report each implicit machine with its
location, its states and events, and the invalid combination or event ordering
it allows. The audit is complete when every such place is classified.

## Follow the project ecosystem

Use an established state-machine or actor ecosystem when the repository already
has one. A machine that a PRD describes matches the PRD; change the PRD and the
machine together. Do not introduce a competing machine, actor, reducer, or
event-store abstraction without an interoperability requirement.

A domain facade may hide library details from clients, but it must not duplicate
the machine's states, guards, or transition authority.

When no library is established, prefer the language's native types and the
smallest explicit transition model. Add a dependency when it materially helps
with actors, hierarchy, parallel states, delayed events, persistence,
visualization, or effect lifecycles.

## TypeScript and JavaScript

Use the smallest tool that clearly describes your logic.

### Use XState

When XState is installed or adopted by the repository, use XState for
state-machine candidates.

Use XState when behavior depends on both the current state and an event. XState
is a good fit when your logic includes:

- steps that must happen in a specific order;
- async work with loading, success, failure, cancellation, or retry states;
- rules about which events are allowed;
- parallel or nested behavior;
- long-running or persisted workflows;
- actors that communicate with each other.

Common examples include:

- a checkout with payment, confirmation, failure, and retry states;
- a file upload that can finish, fail, time out, or be canceled;
- a media player with playback and volume controls;
- an order workflow restored from storage between requests.

Also use XState when the model benefits from guards, invoked work, actors,
hierarchy, parallel states, delayed events, subscriptions, cancellation, or
machine composition.

Keep control modes in machine states and data in context. Do not replace
meaningful states with status fields inside context.

### Use XState Store

Use `@xstate/store` when you need simple event-based state management. A store
is a good fit when events update data without a statechart.

```ts
import { createStore } from "@xstate/store";

const counter = createStore({
  context: { count: 0 },
  on: {
    increment: (context) => ({ count: context.count + 1 }),
  },
});
```

A shopping cart, editable table, or shared set of filters often fits a store.
The important part is how events update data, not which events are allowed in
each state.

Use XState Store when:

- events update context independently of a lifecycle phase;
- the same events are valid throughout the store's lifetime;
- no meaningful nested, parallel, or mutually exclusive modes exist;
- predictable data updates and subscriptions are the main concern.

When the repository uses the XState ecosystem, prefer XState Store over an
incompatible custom event-store abstraction.

### Use Vue state

Use typed `ref`, `reactive`, and `computed` state for component-owned
presentation concerns:

- local field values and drafts;
- a menu that is only open or closed;
- focus, hover, selection, tooltip, and layout state;
- short-lived derived presentation values.

Keep durable rules, cross-component application state, and environment
orchestration outside Vue.

Do not mirror an actor or store in Vue refs. Observe its snapshot instead. Use
`@xstate/vue` when a component naturally creates, observes, and disposes an
ephemeral actor. Keep durable or multi-client actors behind a typed application
boundary.

### Use ordinary TypeScript or JavaScript

Use local variables, functions, or framework state when behavior is small and
has few meaningful transitions. A menu that is only open or closed and a text
field that only stores its value do not usually need a state machine.

Use ordinary code for:

- calculations and algorithms;
- validation and normalization;
- codecs and migrations;
- formatting and projections;
- independent configuration;
- behavior where a transition model adds no useful constraints.

Start with events when you are unsure. If the logic becomes difficult to change,
list its possible states and transitions. That list will show whether a state
machine would make the behavior clearer.

## Rust

Use exhaustive enums and pattern matching to represent states and events. Make
invalid states unrepresentable where practical.

Prefer:

- an enum for mutually exclusive states;
- an enum for events;
- explicit transition functions returning the next state and typed effects;
- ownership and type-state patterns for resource or compile-time lifecycle
  constraints;
- the repository's established actor or state-machine library when runtime
  actors, hierarchy, concurrency, or supervision are needed.

Use ordinary structs and functions when events only update data and no
state-dependent transition rules exist.

Do not reproduce an existing project actor system with a separate custom
machine interface.

## Python

Use enums, dataclasses, typed events, and explicit transition functions to make
states and transitions visible.

Prefer:

- an enum or tagged class hierarchy for mutually exclusive states;
- dataclasses for state-specific data;
- typed event classes;
- explicit transition functions;
- the repository's established state-machine or actor library when hierarchy,
  concurrency, persistence, or supervision justifies it.

Avoid loosely coordinated status strings, dictionaries, and boolean flags when
they permit invalid combinations.

Use ordinary classes and functions when behavior has few meaningful transitions
or events only update data.

## Other languages

Use the language's native modeling tools:

- algebraic data types;
- enums or sealed types;
- pattern matching;
- transition functions;
- actors or established state-machine libraries.

Preserve the same distinction:

- a state machine controls allowed state-dependent transitions;
- a store manages event-driven data without a statechart;
- framework state owns local presentation concerns;
- ordinary code owns calculations and behavior without meaningful transitions.

## Design one transition authority

Write a state-and-event table before implementing a non-trivial machine.

For each relevant state and event, decide whether the event is:

- accepted;
- rejected;
- ignored idempotently;
- deferred;
- interpreted differently in that state.

Use hierarchy for behavior shared by related states. Use parallel regions only
for genuinely independent concurrent state. Use child actors when an entity has
its own identity, lifecycle, or communication boundary.

Keep application machines independent of UI and environment-specific APIs.
Inject storage, workers, network, time, IDs, navigation, and other capabilities
through language-appropriate ports or interfaces.

The machine owns:

- active states and modes;
- allowed transitions;
- guards and event ordering;
- invoked operations;
- cancellation and settlement;
- actor and resource lifecycles.

Plain domain code owns calculations, validation, codecs, formatting,
normalization, and projections.

Do not mirror machine state in controller flags, status strings, callbacks, or
framework state.

## Persist domain records

Persist validated, versioned domain records rather than raw runtime actor
snapshots unless the runtime snapshot is an intentional stable contract.

Restore machines from domain data so their internal structure can evolve.
Provide explicit migrations for older formats.

Retryable failures must preserve the current user data and immutable retry
input. Replacement publications remain inactive until their complete commit
succeeds.

## Verify behavior

Evidence follows `$testing`. A conversion that keeps behavior adds no test: the
existing evidence of the area is its pin. A fix adds one proof of the outcome a
user or caller sees, committed before the fix and failing on it, where `$testing`
finds a cheap seam; otherwise the fix is verified on its real surface, as
`$testing` says. A transition,
an event ordering, or a cleanup that no user or caller observes on its own is
not a Promise, so it gets no proof of its own.

## Report the decision

In the implementation plan, state:

- the selected tool or language-native representation;
- the proposed ownership boundary;
- the important states and events;
- the invalid states or temporal rules the model prevents;
- why the choice is the smallest clear abstraction.
