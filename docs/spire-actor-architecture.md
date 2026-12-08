# spire-actor

> **Draft.** A descriptive section for the master architecture document.
> `spire-actor` and `spire-core` are described separately: this file covers the
> generic actor runtime and its design principles; `spire-core` (the platform
> services built on it) is covered in its own section
> (`spire-core-architecture.md`).

## What it is

`spire-actor` is a small, **domain-agnostic** async actor runtime for Rust,
built on Tokio. It provides the primitives for building services out of isolated
actors that communicate through typed mailboxes: the `Actor` trait, a
type-checked `ServiceRegistry`, the `ActorSystem` container, and
`ChildActorSystem` (a modular actor that wraps its own internal mini-system).

The defining property is what the crate deliberately does **not** contain: it
knows nothing about knowledge graphs, embeddings, LLMs, build systems, or any UI.
Its only dependencies are `tokio`, `serde`, `serde_json`, `thiserror`, and
`async-trait` — no domain types leak in. Higher-level crates (`spire-core`,
`spire-code`, `spire-esp32`) build on it and supply all domain meaning.

## Design principles

These are the rules the runtime is built around, and the rules a caller is
expected to follow.

### 1. Message-passing, never shared state

An actor is an object that owns its state and mutates it **only** from its own
mailbox loop. Actors communicate exclusively by sending messages; they never
share mutable state with each other. This is the whole concurrency story: because
only one task touches an actor's fields at a time, there is no need for locks
inside an actor.

```rust
#[async_trait]
impl Actor for Counter {
    type Message = CounterMsg;

    async fn handle(&mut self, msg: CounterMsg) {
        match msg {
            CounterMsg::Increment => self.value += 1,      // only this task touches `value`
            CounterMsg::Get(reply) => { let _ = reply.send(Ok(self.value)); }
        }
    }
}
```

### 2. Domain-agnostic by construction

The runtime is generic over a caller's message types. `Actor` has an associated
`type Message`, and nothing in `spire-actor` constrains what that type is. Domain
types (LLM, tool, build, UI) belong in the crates that own them, never in the
runtime.

### 3. Type safety at the dependency boundary

Dependencies are resolved through the `ServiceRegistry`, which is keyed by name
**and checked by `TypeId`**. A caller asking for `mpsc::Sender<ChatMessage>`
under a name registered for a different message type gets `None`, not a wrong
sender. The `None` is the runtime's type-error surface.

```rust
registry.register::<ChatMessage>("chat", chat_tx)?;        // name a typed sender
let tx: mpsc::Sender<ChatMessage> = registry.get("chat")?; // type-checked lookup
// get::<OtherMessage>("chat") would return None
```

The same applies to shared services: `register_service::<dyn Embedder>(...)` is
looked up with `get_service::<dyn Embedder>(...)`, and a type mismatch returns
`None`.

### 4. Named, stable wiring; lookups only at init

The registry is the system's dependency graph. Senders are registered under
stable string names, and dependents look them up once — in `ChildActorSystem::init`
or a constructor — then cache the sender in a struct field.
Because the registry is `Mutex`-backed, lookups are deliberately kept off the
hot message path:

```rust
fn init(&mut self, ctx: &mut ChildSystemContext) {
    self.counter_tx = ctx.service("counter");   // looked up once, cached
}
```

### 5. Request/reply via oneshot channels

An actor that must answer a question receives the reply channel **inside the
message**:

```rust
pub type Responder<T> = oneshot::Sender<Result<T, ActorError>>;
```

The actor replies with `let _ = reply_to.send(...)` — the result is deliberately
ignored because the caller's receiver may already be gone. Replies carry a typed
`ActorError` rather than a panic, so failure is a channel value, not an unwinding
task.

### 6. One message at a time; bounded mailbox for backpressure

Each actor runs on its own Tokio task and processes one message at a time.
`ActorSystem::spawn` creates a **bounded** mailbox (capacity 32); senders
`.await` when it is full, which is the system's built-in backpressure.

### 7. Lifecycle is owned by senders

An actor's task runs until the **last sender** to its mailbox is dropped, at
which point `recv()` returns `None` and the loop exits. Dropping a `JoinHandle`
only detaches the task (it keeps running); `ChildSystemContext::drop` actively aborts
all inner actors. These are distinct semantics and callers must not conflate
them.

### 8. Grouping actors — flat vs. nested

An `ActorSystem` is a graph of actors. There is exactly one grouping *construct* —
the `ChildActorSystem` — plus the plain, flat style of spawning actors and
registering them by name.

| | Flat | `ChildActorSystem` |
| --- | --- | --- |
| Kind of thing | Independent actors, each spawned and registered by name. | An **actor** — a mailbox, a message loop, a lifecycle. |
| Grouping | **Flat and visible**: every actor is registered by name on the shared `ActorSystem`. | **Nested and hidden**: inner actors live only inside it, reachable through one external mailbox. |
| Lifetime | None of its own; each actor lives until its senders are dropped. | Owns its inner actors; dropping it aborts them (`ChildSystemContext::drop`). |

- Use **flat actors** when components are independent and may be reached by name
  from anywhere.
- Use a **`ChildActorSystem`** to build one component out of several private actors
  behind a single address, so callers cannot reach the internals and the whole
  group dies together.

`ChildActorSystem` is the nesting primitive (lazy `spawn_child_system` or eager
`spawn_child_system_eager` init); a child actor system is just an actor built from
other actors.

### 9. Fail-fast wiring over silent misconfiguration

`register`/`register_service` return `Err` on duplicate names, and eager init
(`spawn_child_system_eager`) resolves all services at startup — so a missing or
misspelled service name surfaces immediately rather than on the first message.

## Core abstractions

- **`Actor`** — a `Send + 'static` component with a `Message` enum and an
  `async fn handle`. Spawned via `ActorSystem::spawn`, which returns
  `(mpsc::Sender<Message>, JoinHandle<()>)`.
- **`ActorSystem`** — spawns actors onto the ambient Tokio runtime and owns the
  shared `ServiceRegistry`.
- **`ServiceRegistry`** — a thread-safe, name-keyed store of typed senders and
  `Arc<T>` shared services, with `TypeId`-checked lookups.
- **`ChildActorSystem` / `ChildSystemContext`** — a modular actor wrapping its own internal
  system; `init` runs once, before the message loop, to spawn inner actors and
  cache parent service senders.

## Hierarchy

The runtime forms a tree. An `ActorSystem` owns one shared `ServiceRegistry` and
spawns top-level things: plain `Actor`s and `ChildActorSystem`s (each a single
mailbox to the outside, owning an internal `ActorSystem` of private inner actors
plus a read-only handle to the parent registry).

```mermaid
graph TD
    AS["ActorSystem"] -->|owns| SR["ServiceRegistry"]
    SR -->|"senders: name → Sender&lt;M&gt;"| SEND[("sender map")]
    SR -->|"services: name → Arc&lt;T&gt;"| SVC[("service map")]

    AS -->|spawn| A["Actor<br/>one mailbox → handle"]
    AS -->|spawn| CA["ChildActorSystem<br/>one mailbox outside"]

    CA -->|owns| IAS["internal ActorSystem"]
    IAS --> X["inner Actor X"]
    IAS --> Y["inner Actor Y"]
    CA -.->|"read-only Arc"| SR
```

## Message flow

1. A caller obtains an actor's `mpsc::Sender<M>` (from `spawn`, a registry
   lookup, or a cached field).
2. The caller sends a message: `sender.send(msg).await`.
3. The actor's task receives it and calls `self.handle(msg).await`.
4. If the message carries a `Responder<T>`, the actor sends `Ok(value)` or
   `Err(ActorError)` back and the caller awaits it.

## Relationship to spire-core

`spire-actor` supplies the *runtime*; `spire-core` supplies the *actors* that run
on it (chat, memory-graph, LLM, MCP, RAG, and so on), plus the platform services
around them. The boundary is strict: nothing in `spire-actor` knows about any of
those actors' message types — `spire-core` declares them and registers them with
the runtime.

