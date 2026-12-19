# A capability in each core

Each example is the same capability: `aircon.power.set` turns the unit on or off, for the targets `cli` and `mcp`, and can fail with `Offline`. The README of each core has the full API:

- core-ts: https://github.com/Hebilicious/acidcat/blob/main/packages/core-ts/README.md
- core-effect: https://github.com/Hebilicious/acidcat/blob/main/packages/core-effect/README.md
- core-rust: https://github.com/Hebilicious/acidcat/blob/main/packages/core-rust/README.md
- core-go: https://github.com/Hebilicious/acidcat/blob/main/packages/core-go/README.md

In these examples, the code of the core owns the catalog. When another owner writes the catalog file, generate the declarations from it, as [Where the catalog comes from](../SKILL.md#where-the-catalog-comes-from) tells.

## HTTP client credential refresh

Pair dynamic request headers with `onUnauthorized` in TypeScript and Effect, `OnUnauthorized` in Go or `on_unauthorized` in Rust. The hook gets the capability id after a 401. Return false for sign-in and renewal calls. Otherwise refresh the credentials and return true to retry once with the same input. The client reads the headers again. A second 401 ends the call. If concurrent calls share credentials, the hook can wait for the same renewal.

## Access

Declare `scopes` in the catalog. Set `access` on each capability and event to `"public"`, a scope name or a nested `all` or `any` expression. Run `acid-cat check --strict` to find missing access and unknown scopes. Generate the typed `Scopes` contract. The session resolves a scope on first use and keeps the result until the session closes. A denied capability is unavailable and absent from MCP tool lists. Return `unauthenticated` for missing credentials (HTTP 401) and `forbidden` for insufficient permission (HTTP 403). Guards run in order on every call or subscription. A call failure stops the chain before the handler runs.

## core-ts

```ts
import { writeFile } from "node:fs/promises";
import { capabilitiesFor, defineApp, fail, ok, renderCatalog } from "@acid-cat/core-ts";
import { z } from "zod";

const Offline = z.object({ _tag: z.literal("Offline") });
const capability = capabilitiesFor<{ unit: Unit }>();

export const powerSet = capability({
  id: "aircon.power.set",
  description: "Turn the unit on or off.",
  audience: ["cli", "mcp"],
  input: z.object({ on: z.boolean() }),
  failures: { Offline },
  run: async ({ on }, { context, signal }) => ((await context.unit.setPower(on, signal)) ? ok(null) : fail({ _tag: "Offline" })),
});

export const aircon = defineApp<{ unit: Unit }>({
  targets: { cli: { surfaces: ["cli"] }, mcp: { surfaces: ["mcp"] } },
  capabilities: [powerSet],
});

const toJsonSchema = (schema) => z.toJSONSchema(schema, { target: "draft-2020-12" });
await writeFile("acidcat.catalog.json", renderCatalog(aircon, { toJsonSchema }));
```

- Surfaces: `httpHandler`, `mcpHandler`, `runMcpStdio`, `cliMain`, `installWebMcp`, and the opt-in [Cap'n Proto surface](https://github.com/Hebilicious/acidcat/blob/main/spec/surfaces/capnp.md) (`serveCapnpTransport`, `capnpClient`, `capnpProvider` from `@acid-cat/core-ts/capnp`, and `serveCapnp`, `serveCapnpConnectionSocket`, `serveTlsAlpn`, `connectCapnp` from `@acid-cat/core-ts/node-capnp`, with optional peer `capnp-es`).
- `run` gets the decoded input, the `AbortSignal` of the call, the context, the target of the session, and `application`: the application of the session. `httpHandler(application, settings)`, `mcpHandler(application, settings)`, `runMcpStdio(application, settings)`, and `capnpDirectHandler(application, settings)` / `capnpGateHandler(application, settings)` serve the application of the session with the context of the session, for example to serve another target. `application.use((app, context) => …)` gives them to another function that takes an application, such as `createSession`. It returns `ok(value)`, `ok(report, { verdict: "negative" })` or `fail(failure)`, or a call failure, `callFailure("unavailable", "The pump is starting.")`, which each surface gives to the client with its kind and its message.
- A cancellation aborts the signal, and the call ends as `cancelled` at once. With `finishAfterCancel: true`, the session waits for `run`, and the call ends with its outcome. Use it for work that runs until a client stops it, such as a server. `serveUntilCancelled(handler, { port, signal, listening })` from `@acid-cat/core-ts/node` is that work: it tells a port in use as `unavailable` (`The port <port> is in use.`), calls `listening` with the server, waits for the signal, and closes the server.
- `availability: (context) => observable` makes the capability available or not. `state: { schema, source }` gives a value that clients observe.
- A capability with [filters](https://github.com/Hebilicious/acidcat/blob/main/spec/extensions/filters.md) gets `where` in its input. With generated declarations, its type is an array of a union with one member for each field, such as `{ field: "mode"; op: "=" | "!="; values: ReadonlyArray<Mode> }`. `whereMatches(where, item)` tells whether an item matches each filter: filter, then take the page, so a cursor is a position in the items that match. A provider that reads a database gives the filters to its query. `Filter` is the type of one filter.
- `toJsonSchema` is optional. A schema that `withJsonSchema` made gives its JSON Schema unchanged, also when you give `toJsonSchema`. With no `toJsonSchema`, a schema that implements Standard JSON Schema, for example a Zod schema, gives its own JSON Schema. The catalog takes its input JSON Schema for `input` schemas, and its output JSON Schema for `output`, `failures`, `state` and `payload` schemas.
- Attachments: pass `{ attachments, attachmentOwner, releaseAttachmentsOnClose }` to `createSession` and `attachments: { store, maximumBytes, owner }` to `httpHandler` / `mcpHandler` / `runMcpStdio`. Inside `run(input, { attachments })`, use `get`, `head`, `put` (retained), `keep`, and `release`. Implement `AttachmentStore` with Web `ReadableStream<Uint8Array>` to stream directly to object storage such as Cloudflare R2, or use `memoryAttachmentStore()`.
- Skills of the MCP surface: `defineApp({ targets, capabilities, skills: { aircon: await readSkill(new URL("./skills/aircon/", import.meta.url)) } })`, with `readSkill` from `@acid-cat/core-ts/node`. In a Worker, `skill(files)` from `@acid-cat/core-ts/skills` makes a skill from files by path, as bytes or text. Only these two entries contain a YAML parser; the main entry has none. `mcpHandler` and `runMcpStdio` serve the skills that the target names in `options.mcp.skills`, and throw a `TypeError` when a skill has no files, no `SKILL.md`, or a frontmatter `name` that is not its name.

### An event in core-ts

```ts
import { eventsFor } from "@acid-cat/core-ts";

const event = eventsFor<{ unit: Unit }>();

export const statusChanged = event({
  id: "aircon.status.changed",
  description: "The status of the unit changed.",
  audience: ["app", "mcp"],
  payload: Status, // an object schema
  async *subscribe(_input, { context, signal }) {
    for await (const status of context.unit.changes(signal)) yield { data: status };
  },
});

export const aircon = defineApp<{ unit: Unit }>({ targets, capabilities: [powerSet], events: [statusChanged] });
```

- `subscribe` gets the decoded input and `{ signal, context, cursor, maxAgeMs }`. The session rejects a `maxAgeMs` that is not an integer of 0 or more as `invalid-input`, so the source gets only a valid one. It gives an async iterable of `{ data, eventId?, timestamp?, cursor?, truncated? }`, or `callFailure(kind, message)` to refuse the subscription. The iterable can throw a `CallFailureError`: the client gets `internal` with its message, also before the first occurrence. The signal aborts when the subscription ends: stop the work then.
- The session checks each `data` against the payload schema. Data that does not agree, or an iterable that throws, ends the subscription with `internal`. When the iterable ends, the subscription is complete.
- When the source can replay, give each occurrence a `cursor`, and start after `cursor` when it is given. Poll leases, webhook subscriptions and `watch --cursor` resume with it. With no cursor, a client that comes back gets only new occurrences: for example, the first poll after a lease ended gets `truncated: true`.
- A poll lease or a webhook subscription holds its subscription in a session of its own, with the context of the request that started it. With `createContext`, that context lives as long as the lease or the subscription.
- `run` and `subscribe` also get `target`, the target of the session. For the caller, give `createContext(request)` to `httpHandler` or `mcpHandler`: it reads the headers and gives the context, or `refuse(401, "Give a valid token.", { "WWW-Authenticate": "Bearer" })`, which answers the request before a session opens. It is the place to authenticate.
- `session.eventHandle(statusChanged).subscribe({})` gives an async iterator of occurrences. Its `return()` cancels the subscription, also while a `next()` waits. A GraphQL `subscribe` resolver can return this promise.

## core-effect

```ts
import { writeFile } from "node:fs/promises";
import { App, Capability } from "@acid-cat/core-effect";
import { Schema } from "effect";

const Offline = Schema.TaggedStruct("Offline", {});

export const powerSet = Capability.make({
  id: "aircon.power.set",
  description: "Turn the unit on or off.",
  audience: ["cli", "mcp"],
  input: Schema.Struct({ on: Schema.Boolean }),
  failures: [Offline],
  run: ({ on }) => Unit.setPower(on), // an Effect that can fail with Offline
});

export const aircon = App.make({
  targets: { cli: { surfaces: ["cli"] }, mcp: { surfaces: ["mcp"] } },
  capabilities: [powerSet],
});

await writeFile("acidcat.catalog.json", App.render(aircon));
```

- A cancellation interrupts `run`: its finalizers run, and the call ends as `cancelled`. With `finishAfterCancel: true`, the session does not interrupt `run`. `run` waits for `Session.cancelled`, stops its work, and ends the call with its own outcome, for example a server that closes its scope. `NodeServer.serveUntilCancelled(handler, { port, listening })` is that work for a server: it tells a port in use as `unavailable` (`The port <port> is in use.`), runs `listening` with the address, waits for `Session.cancelled`, and closes the server.
- `run` can fail with `new Session.CallFailed({ kind, message })`: each surface gives the client that call failure. `subscribe` can give an Effect of the stream that fails with it to refuse the subscription with its kind. The stream can fail with it: the client gets `internal` with its message, also before the first occurrence.
- A failure is a `Schema.TaggedStruct`. Use `Schema.Finite` or `Schema.Int` for numbers, because `Schema.Number` accepts `Infinity` and `NaN`.
- Services are layers. Make each `SubscriptionRef` of availability or state in a layer, so that all sessions share it.
- Give a shared type an `identifier` annotation. It becomes a named type in `$defs`.

An event is a `Stream` of the things that happen:

```ts
import { Event } from "@acid-cat/core-effect";
import { Schema, Stream } from "effect";

export const statusChanged = Event.make({
  id: "aircon.status.changed",
  description: "The status of the unit changed.",
  audience: ["app", "mcp"],
  payload: Status, // a Schema.Struct
  subscribe: (_input, resume) => Unit.statusChanges.pipe(Stream.map((status) => ({ data: status }))),
});

export const aircon = App.make({ targets, capabilities: [powerSet], events: [statusChanged] });
```

- A capability with [filters](https://github.com/Hebilicious/acidcat/blob/main/spec/extensions/filters.md) gets `where` in its input. With generated declarations (`acid-cat generate --core effect`), its schema is a `Schema.Array` of a `Schema.Union` with one struct for each field, such as `{ field: Schema.Literal("mode"), op: Schema.Literals(["=", "!="]), values: Schema.Array(Mode) }`. `App.whereMatches(where, item)` tells whether an item matches each filter: filter, then take the page.
- The stream has no error channel. Put the problems of the source in the payload. A defect ends the subscription with `internal`.
- The client cancels by interruption. Release the source with `Stream.ensuring` or a scoped resource.
- `session.follow(event, input)` gives a typed `Stream` of occurrences in a scope. `session.event(event).subscribe(input)` of `Handles.open` gives an async iterable, which a GraphQL `subscribe` resolver can return.
- `yield* Session.Target` gives the target of the session, in a capability and in the stream of an event. `yield* Session.Application` gives the application of the session with its services, which each surface takes, for example to serve another target. It needs no services, so `Http.toWebHandler(application, options)` takes no layer. For the caller, use `services: "per-request"`: the layer reads the head of the request with `yield* Remote.IncomingRequest`, and fails with `Remote.refuse(401, "Give a valid token.", { "WWW-Authenticate": "Bearer" })` to answer the request before a session opens. It is the place to authenticate.
- Surfaces: `Http`, `Mcp`, `Cli`, `WebMcp`, and the opt-in [Cap'n Proto surface](https://github.com/Hebilicious/acidcat/blob/main/spec/surfaces/capnp.md) (`Capnp.serve`, `Capnp.client`, `Capnp.provider` from `@acid-cat/core-effect/Capnp`, and `NodeCapnp.serve`, `NodeCapnp.serveSocket`, `NodeCapnp.serveTlsAlpn`, `NodeCapnp.connect` from `@acid-cat/core-effect/NodeCapnp`, with optional peer `capnp-es`).
- `Mcp.toWebHandler` serves push and poll. Set `principal: (request) => Effect<Option<string>>` so that each client has its own poll leases. For webhooks, add `webhooks: { sender: NodeWebhook.sender() }` from `@acid-cat/core-effect/NodeWebhook`; it needs `principal`. Call `handler.dispose()` or use `await using` to end the leases and the webhook subscriptions. `Mcp.handle` keeps no state, so it serves only push; use `Mcp.makeHandle` in its place.
- An MCP server of your own, with `effect/ai/McpServer`, serves the events of the application with `Mcp.withEvents(app, layer, server, options)`: it answers the requests of the events extension, and gives each other request to your server. Give your server `extensions: Mcp.eventsExtensions`, so that `server/discover` declares the extension. Do not write the events methods yourself.
- Attachments: pass `{ attachments, attachmentOwner, releaseAttachmentsOnClose }` to `Session.make` and `attachments: { store, maximumBytes, owner }` to `Http.toWebHandler` / `Mcp.toWebHandler` / `Mcp.serveStdio`. Inside `run`, `yield* Session.Attachments` gives `get`, `head`, `put` (retained), `keep`, and `release`. When declaring an attachment handle schema by hand in Effect Schema, put `.annotate({ format: "acidcat-attachment" })` before `.check(...)`. Implement `Session.AttachmentStore` with Web `ReadableStream<Uint8Array>`, or use `Session.memoryAttachmentStore()`.
- Skills of the MCP surface: `App.make({ targets, capabilities, skills: { aircon: skill } })`, with the skill from `Skill.read(new URL("./skills/aircon/", import.meta.url))` of `@acid-cat/core-effect/Skill` and the `FileSystem` and `Path` services (`NodeServices.layer`), or from `Skill.make(files)` in a Worker. The main entry does not export `Skill`, and has no YAML parser. `Mcp.toWebHandler`, `Mcp.withEvents` and `Mcp.serveStdio` serve the skills that the target names in `options.mcp.skills`, and stop when a skill has no files, no `SKILL.md`, or a frontmatter `name` that is not its name.

## core-rust

The crate `acid-cat-core`. Types give the schemas: each input, value, failure and payload derives `serde` and `schemars::JsonSchema`. Declare type aliases with the services of the application, so that the work of each capability knows their type.

```rust
use acid_cat_core::{App, Availability, Emitted, fail};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

struct Unit {
    online: watch::Sender<Availability>,
}

type Capability = acid_cat_core::Capability<Unit>;
type Event = acid_cat_core::Event<Unit>;

#[derive(Deserialize, JsonSchema)]
struct Power {
    on: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(tag = "_tag")]
enum Failures {
    Offline {},
}

#[derive(Serialize, JsonSchema)]
struct Status {
    power: bool,
}

let aircon = App::new()
    .target("cli", ["cli"])
    .target("mcp", ["mcp"])
    .capability(
        Capability::new("aircon.power.set", "Turn the unit on or off.")
            .audience(["cli", "mcp"])
            .input::<Power>()
            .failures::<Failures>()
            .run(|Power { on }, call| async move {
                if !call.context().online.borrow().is_available() {
                    return fail(Failures::Offline {});
                }
                Ok(())
            }),
    )
    .event(
        Event::new("aircon.status.changed", "The status of the unit changed.")
            .audience(["mcp"])
            .payload::<Status>()
            .subscribe(|(), subscription| futures::stream::iter([Ok(Emitted::new(Status { power: true }))])),
    )
    .build()?;
```

- `run` gives `Ok(value)`, `fail(failure)`, `fail_call(CallFailure::new(Kind::Unavailable, "…"))` (each surface gives the client that call failure), or an error with `?`, which is a defect: the call failure `internal`. `?` on a `CallFailure` ends the call with that call failure. A panic is a defect too.
- In `subscribe`, an `Err` item whose cause is a `CallFailure` ends the subscription with `internal` and its message, also before the first occurrence. `try_subscribe` can refuse the subscription before it starts, with the kind of its call failure.
- With no `input`, the work gets `()`. With no `output`, it gives `()`, and the value is `null`.
- A capability with [filters](https://github.com/Hebilicious/acidcat/blob/main/spec/extensions/filters.md) types `where` as `Option<Vec<Filter>>`, where `Filter` is an enum with `#[serde(tag = "field")]` and one variant for each filterable field, such as `Mode { op: FilterOp, values: Vec<Mode> }` (`#[schemars(length(min = 1))]` on `values`). `acid-cat generate --core rust` writes this enum. A field such as `self` or `2nd` gets the variant `Self2` or `Field2nd`, with the field name as its tag. `FilterOp` of `acid_cat_core` is `OneOf` (`"="`) or `NoneOf` (`"!="`); `op.keeps(&values, &value)` checks a scalar field, and `op.keeps_list(&values, &items)` checks an array field (`OneOf` keeps at least one match, `NoneOf` keeps none). Filter, then take the page.
- An `Option` field is an optional property. Add `#[serde(skip_serializing_if = "Option::is_none")]` to the fields of a value, because a value must agree with the output schema.
- When a call is cancelled, the core drops the future of the work. Release resources in `Drop`, not after an `await`. With `.finish_after_cancel()`, the core does not drop it: the work waits for `call.cancel_token().cancelled()`, stops cleanly, and its outcome is the outcome of the call. `remote::serve_until_cancelled(listen, routes, call.cancel_token(), listening)` is that work for a server: it tells a port in use as `unavailable` (`The port <port> is in use.`), calls `listening` with the base URL, waits for the token, and closes the server.
- `call.target()` and `subscription.target()` give the target of the session. `call.application()` and `subscription.application()` give the application of the session, which each surface takes, for example to serve another target. For the caller, make a context for each request: `HttpSurface::with_request_context` and `McpSurface::with_request_context` take a function of the head of the request that gives the context, or a `Refusal` (for example `401`) that answers the request. It is the place to authenticate. The context is dropped when the session of the request ends; a poll lease or a webhook subscription keeps it until it ends.
- The provider of an event gives a `Stream` of `Result<Emitted<P>, Defect>`. The end of the stream is complete. An `Err` is `internal`. When the client cancels, the core drops the stream.
- `state(|unit| unit.status.subscribe())` gives the state of a capability from a `tokio::sync::watch::Receiver`. Use a `broadcast` channel, not a `watch`, for an event that must give each change: a `watch` keeps only the last value.
- `build()` checks the application and gives `Arc<Application<C>>`. `render_catalog()` gives the catalog in canonical form. A type with a `title` used in two or more places becomes a shared type in `$defs`.
- Surfaces: `mcp::McpSurface` (MCP through HTTP, with the handshake, poll, and webhooks with `McpOptions::webhooks` and `principal`), `mcp::serve_stdio`, `http::HttpSurface`, `capnp` (`capnp::serve`, `capnp::serve_tcp_listener`, `Server::serve_stream`, `capnp::serve_tls_alpn`, `capnp::dial`, `capnp::Client` over TCP, TLS 1.3 with ALPN `acidcat-capnp`, Unix sockets, or WebSocket binary framing, gated behind the default-enabled `capnp` Cargo feature), `cli::cli_main`. `remote::serve(address, routes)`, `remote::serve_tls(address, tls, routes)`, `remote::serve_tcp_listener`, and `remote::serve_listener` serve the remote surfaces with hyper (supporting TLS 1.3 via `remote::TlsConfig::from_pem_tls13` and HTTP/2 ALPN), and `remote::serve_unix(path, routes)` serves them on a Unix socket. `serve_unix` and `HttpClient::unix_socket` exist on each system: on a system that is not Unix, `serve_unix` fails with an error of kind `Unsupported`, and the client gives `unavailable`. The core has no WebMCP surface. Rust code in the same process uses the [Rust surface](https://github.com/Hebilicious/acidcat/blob/main/spec/surfaces/rust.md): `Session::open`, then `invoke` (an `Outcome`), `subscribe` (`Occurrences`), `availability`, `availability_changes`, `state` and `close`.
- WebAssembly and edge runtimes: disable default features (`acid-cat-core = { version = "…", default-features = false }`) to exclude the `native` feature (Tokio networking/runtime/signals, `hyper`, `rustls`, `tokio-tungstenite`, `capnp`, `mcp`, `cli`, and `Session::availability_changes`). `App`, `Application`, `Session`, generated catalog declarations, transport-agnostic `http::HttpSurface` (JSON and SSE), `remote::Handler`/`Refusal`/`sse_message`, and WebSocket event framing in `http::ws` (`SUBPROTOCOL`, `ACK`, `PING`, `PONG`, `close_codes`, `merge_init_headers`, `parse_client_message`, `parse_server_message`, `SubscribeRequest::subscribe_options`, `subscribed_frame`, `next_frame`, `complete_frame`, `error_frame`, `close_reason`) build cleanly for `wasm32-unknown-unknown`.
- Attachments: implement `AttachmentStore` over `AttachmentStream` (`Pin<Box<dyn Stream<Item = Result<Bytes, AttachmentError>> + Send>>`) or use `MemoryAttachmentStore::new()` (portable on both native Tokio and `wasm32-unknown-unknown`). Open sessions with `Session::with_attachments`, access `call.attachments()` inside `run`, and set `HttpOptions::attachments` / `McpOptions::attachments` / `McpStdioOptions::attachments`.
- Skills of the MCP surface: `.skill(Skill::read_dir("aircon", "skills/aircon")?)` on the `App` builder gives the files of a skill that a target names in `options.mcp.skills`. `Skill::new(name).file(path, bytes)` gives one file. `build()` gives an error when a skill of a target has no files, no `SKILL.md`, or a frontmatter `name` that is not its name.

## core-go

The Go module `github.com/Hebilicious/acidcat/packages/core-go`. Capabilities and events take Go types with `json` and `acidcat` tags, or carried JSON Schemas from `acid-cat generate --core go`.

```go
type Unit struct {
	online *acidcat.Watch[acidcat.Availability]
}

type Power struct {
	On bool `json:"on"`
}

type Offline struct{}

func (Offline) FailureTag() string { return "Offline" }

type Status struct {
	Power bool `json:"power"`
}

aircon, err := acidcat.NewApp[*Unit]().
	Target("cli", "cli").
	Target("mcp", "mcp").
	Capability(
		acidcat.NewCapability[*Unit, Power, acidcat.NoOutput, Offline](
			"aircon.power.set", "Turn the unit on or off.",
		).Audience("cli", "mcp").Run(func(_ context.Context, in Power, call *acidcat.Call[*Unit, Offline]) (acidcat.NoOutput, error) {
			if !call.Context().online.Get().Available {
				return acidcat.NoOutput{}, call.Fail(Offline{})
			}
			return acidcat.NoOutput{}, nil
		}),
	).
	Event(
		acidcat.NewEvent[*Unit, acidcat.NoInput, Status](
			"aircon.status.changed", "The status of the unit changed.",
		).Audience("mcp").Subscribe(func(_ context.Context, _ acidcat.NoInput, _ *acidcat.Subscription[*Unit], emit func(acidcat.Emitted[Status]) error) error {
			return emit(acidcat.Emit(Status{Power: true}))
		}),
	).
	Build()
```

- `Run` returns `(value, nil)`, `call.Fail(failure)` / `acidcat.Fail(failure)`, `call.FailCall(kind, message)` / `acidcat.FailCall(kind, message)`, or any other `error` (or panic), which becomes an `internal` call failure.
- Use `acidcat.NoInput`, `acidcat.NoOutput`, `acidcat.NoPayload` and `acidcat.NoFailure` for absent slots. Use `acidcat.Nullable[T]` for nullable fields such as `nextCursor`.
- In `TrySubscribe`, setup runs synchronously before `Session.Subscribe` returns, so listeners register before any later call and initial refusals return a `*acidcat.CallFailure`.
- For [filters](https://github.com/Hebilicious/acidcat/blob/main/spec/extensions/filters.md), `acid-cat generate --core go` generates a slice of filter wrapper structs with a sealed interface of typed variant structs. `acidcat.Keeps(op, values, item)` checks a scalar field, and `acidcat.KeepsList(op, values, items)` checks a slice field.
- Cancellation cancels `ctx`. Wait on `<-ctx.Done()` to stop cleanly. With `.FinishAfterCancel()`, the session waits for `Run` and returns its outcome. `remote.ServeUntilCancelled(ctx, listen, routes, onListen)` serves until cancelled.
- `call.Target()` and `call.Application()` give the target and application of the session. `httpapi.NewSurfaceWithContexts` and `mcp.NewSurfaceWithContexts` authenticate each request and return `*remote.Refusal` on rejection.
- `acidcat.NewWatch(initial)` provides `.Subscribe()` for `.Availability(...)`, `acidcat.WithState(...)` and `acidcat.WithStateSource(...)`.
- `Build()` validates the application and returns `*acidcat.Application[C]`. `RenderCatalog()` writes canonical JSON.
- Surfaces: `mcp.NewSurface`, `mcp.ServeStdio`, `httpapi.NewSurface`, `capnpapi.Serve`, `capnpapi.ServeListener`, `(*capnpapi.Server).ServeConn`, `capnpapi.ServeTLSALPN`, `capnpapi.Dial` (TCP, TLS 1.3 with ALPN `acidcat-capnp`, Unix sockets, and WebSocket binary framing), `cli.CLIMain` and `cli.RunCLIProcess`. `remote.Serve`, `remote.ServeTLS`, `remote.ServeListener`, and `remote.ServeUnix` (plus `remote.Listen{Address, UnixSocket, TLSConfig, Listener}` for `remote.ServeUntilCancelled`) serve HTTP and MCP handlers with optional TLS 1.3 and HTTP/2. No WebMCP surface. Go code in the same process uses the [Go surface](https://github.com/Hebilicious/acidcat/blob/main/spec/surfaces/go.md): `acidcat.OpenSession`, then `Invoke`, `Subscribe`, `Availability`, `AvailabilityChanges`, `State` and `Close`.
- Attachments: implement `acidcat.AttachmentStore` over `io.Reader` / `io.ReadCloser` or use `acidcat.NewMemoryAttachmentStore()`. Open sessions with `acidcat.OpenSessionWithAttachments`, access `call.Attachments()` inside `Run`, and set `httpapi.Options.Attachments`, `mcp.Options.Attachments`, or `mcp.StdioOptions.Attachments`.
- Skills of the MCP surface: `app.Skill(skill)` with `acidcat.ReadSkillDir(name, dir)` or `acidcat.SkillFromMap(name, files)`. `Build()` rejects invalid skills.

## Forward to a provider

A program can run some capabilities and events itself, and [forward](https://github.com/Hebilicious/acidcat/blob/main/spec/invocation.md#forwarding) the others to a provider, for example to the HTTP surface of the application on a server. A provider is the code that does the operations of a target. It has three operations: the capabilities of a target with their availability, a call, and a subscription with a cursor and `maxAgeMs`. The HTTP client of each core is a provider, and so is a session. A forwarded declaration needs no handler, so a generated declaration works. Give a handler only to what the program runs itself, and forward the rest of the generated `declarations` with one call.

- core-ts: `forwardCapability(declaration, (context) => provider)` and `forwardEvent(declaration, (context) => provider)` forward one declaration. `forwardRest(app, catalog.declarations, (context) => provider)` forwards each declaration that `app` does not have. A provider is an object with `capabilities`, `invoke` and `subscribe` (the type `Provider`); `httpClient(url)` is one. A forwarded session accepts both the forwarded objects and the generated declarations in `session.handle`, `session.call` and `session.eventHandle`, validating remote outputs, failures and payloads with Standard Schema. `InputOf`, `OutputOf`, `FailuresOf`, `StateOf`, `PayloadOf`, `HandleOf` and `EventHandleOf` default omitted `input` to `EmptyInput` and omitted `output` to `null`.
- core-effect: `Capability.forward(declaration)` and `Event.forward(declaration)` forward one declaration, and `App.forwardRest(app, catalog.declarations)` each declaration that `app` does not have. They use the service `Provider.Provider`: give it with `Layer.succeed(Provider.Provider, Http.client(url))`, or a per-request layer. A last argument gives the provider from other services. A provider is a `Provider.Shape`. A forwarded `Session` and `Handles.open` accept both the forwarded objects and the generated declarations in `execute`, `call`, `outcome`, `follow`, `handle` and `event`, encoding decoded inputs and decoding remote outputs, failures and payloads with Effect Schema. `Capability.InputOf`, `Capability.OutputOf`, `Capability.FailureOf`, `Capability.StateOf`, `Event.InputOf`, `Event.PayloadOf`, `Handles.HandleOf` and `Handles.EventHandleOf` default omitted `input` to `{}` and omitted `output` to `null`.
- core-rust: `.forward(|context| provider)` in place of `.run(…)` or `.subscribe(…)`, with an `Arc<dyn Provider>`. `CapabilityDefinition::forward` and `EventDefinition::forward` forward a definition that already has its `run` or its `subscribe`. `App::forward_rest(catalog::declarations(), |context| provider)`, after the capabilities that the program runs, forwards each declaration that the application does not have. `HttpClient` and `Session` implement the trait `Provider`.
- core-go: `.Forward(func(C) acidcat.Provider)` on a capability or event, and `app.ForwardRest(catalog.Declarations[C](), func(C) acidcat.Provider)` after the capabilities that the program runs. `*httpapi.Client` and `*acidcat.Session[C]` implement `acidcat.Provider`.
- On external calls (`invoke`, `invokeExternal`), the session validates the input, sends it without change (or `{}` with no input schema), and returns the outcome of the provider without checking values or failures against schemas. On typed calls in core-ts and core-effect, the session checks or decodes the remote value and failure against the declaration's schemas (and encodes decoded input in core-effect); a schema mismatch fails as `internal`. A cancellation of the call or the subscription reaches the provider.
- On external subscriptions (`subscribe`, `subscribeExternal`), a forwarded event gives the occurrences of the provider with their cursors without payload checks. On typed subscriptions in core-ts and core-effect (`eventHandle`, `follow`, `event`), the session checks or decodes each payload against the declaration's payload schema (or `{}` with no payload schema); a mismatch ends the subscription with `internal`. It gives the provider the cursor and `maxAgeMs` of the client. A refusal of the provider keeps its kind. A call failure of its stream ends the subscription with `internal`.
- `list` of the command line shows the availability that the provider gives. When the provider implements live observation (`observe` in core-ts and core-effect, `observe`/`supports_observe` in core-rust, `ObservableProvider` in core-go; implemented by every HTTP client and session), forwarded sessions reflect live availability updates (including `session.onChange`, `session.changes`, `installWebMcp`/`WebMcp.install`, and `GET /capabilities/stream`) and live capability state (`handle.snapshot`, `session.state`, `session.readState`/`state_value`/`StateValue`), starting lazily on first subscription and stopping when no listeners remain. When the provider does not implement observation, handles show a forwarded capability as available; a call that the provider refuses as `unavailable` still fails as `unavailable`. A forwarded capability keeps its state schema in the catalog and has no local availability of its own.
- To connect on the first call, for example to start a server in the background, forward to a lazy provider: `lazyProvider(connect)` in core-ts, `Provider.lazy(connect)` in core-effect, `lazy_provider(connect)` in core-rust, `acidcat.LazyProvider(connect)` in core-go. `connect` runs at most one time, and its call failure ends each call that needs the provider. To give each call its own call failure, for example a refusal that names the tool to call instead, use `lazyProviderWith(connect, refuse)` in core-ts, `Provider.lazyWith(connect, refuse)` in core-effect, `lazy_provider_with(connect, refuse)` in core-rust, or `acidcat.LazyProviderWith(connect, refuse)` in core-go: `connect` fails with an error of the program, and `refuse` makes the call failure from that error and the call (the operation, and the id and the input of a capability or an event).
- A provider that you write wraps a client, for example to choose who calls, or to change the input of one capability. It needs no hook: it implements the provider.
- Each capability and event that a program forwards must be in the target that the server serves.
- The generated `application` has the aliases of the catalog, and the command line stops with an error when it starts if an alias refers to a capability or an event that the application does not have. A program that spreads `application` gives each of these a handler, or forwards it. The program of each core in `examples/aircon` does this with the function that forwards the rest.
