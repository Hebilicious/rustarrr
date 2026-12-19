# Journeys

Use a Journey only for a multi-step public workflow through an app's UI (such as the remote PWA). Its proof invokes a path in an owning graph of Stages. The repository has no Journey graph runner yet; the first Journey brings one, with the ownership below.

Each Stage is independently executable, exchanges runtime-validated artifacts, and prepares through the public UI or a typed public port, such as a CLI command or typed API. Never clear, inject, or inspect raw storage, framework state, DOM internals, or runner state. Composed paths use the real UI transitions.

Within a selected Journey task, the graph owns stage dependencies, cache and resume identity, resource leases, failure propagation, and dependent skipping. Moon owns task selection; the runner's filter owns the selection of a proof. Test graph behavior through the runner; keep generic edge compatibility at the compiler gate.

A single boundary belongs to Integration. Retained screenshot assertions and baselines belong to Visual; disposable handoff and diagnostic captures belong under `.tmp/`.

A Journey is navigation-bound by definition: its Stages compose through the app's own routes, views, and history, so a whole-browser test runs it. A workflow that never leaves one surface the test renders itself is routing-free, and a component test in a real browser proves it at the Component seam instead.
