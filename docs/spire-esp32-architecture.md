# spire-esp32

> **Draft.** A descriptive section for the master architecture document, covering
> what `spire-esp32` is and, in detail, how the application constructs, wires,
> and runs its actor graph. The generic runtime it builds on is described in
> `spire-actor-architecture.md`; the platform services in
> `spire-core-architecture.md`.

## What it is

`spire-esp32` is the ESP32/C++ **domain** of Spire: the layer that knows what an
ESP-IDF project is. It packages three things — a Rust core that plans,
scaffolds, and fills ESP-IDF projects; a macOS SwiftUI app that loads that core
as `libspire_esp32.dylib` and drives it; and the ESP-IDF **component library**
(`idf/`) those projects are built against, whose contract is `idf/SPIRE.md`.

It is a *domain* crate, not runtime or platform. It depends on `spire-core` for
the generic actors (LLM, tools, MCP, RAG, chat, memory graph, file watcher,
progress, prompt handler, system prompt, tool router) and on its own build
modules, then adds the actors that understand ESP32 development — the
coordinator, the build manager, project creation / analysis / build / install /
lint / sync / test, the intent router, the plan orchestrator, and the system
actor. Nothing here is generic: every actor's message enum is about an embedded
C++ project.

## How an application is built and run

A real application is a **directed graph of actors**. Setting one up is four
steps: create a single `ActorSystem`, spawn each actor to get back a typed
`Sender`, wire the graph (by constructor injection and/or through the registry),
then **drive** it by sending request/reply messages and awaiting the answers.

The canonical, end-to-end example is
`crates/spire-esp32/examples/recreate_application.rs`. Its `wire()` function
builds the app's entire graph headlessly, and its `main()` runs the full
create-project loop through it.

### The runtime it stands on

The primitives come from `spire-actor` (see `spire-actor-architecture.md` for the
full treatment):

- **`Actor`** — `type Message` plus `async fn handle(&mut self, msg)`. Its
  provided `spawn(receiver)` runs a mailbox loop on a Tokio task:
  ```rust
  tokio::spawn(async move {
      while let Some(msg) = rx.recv().await {
          self.handle(msg).await;
      }
  })
  ```
  The loop exits when the **last sender** to `rx` is dropped — that is the whole
  lifecycle.
- **`ActorSystem`** — `spawn(actor) -> (mpsc::Sender<Message>, JoinHandle<()>)`,
  with a **bounded mailbox of 32**, and it owns an `Arc<ServiceRegistry>`.
- **`ServiceRegistry`** — name-keyed stores of typed senders and `Arc<T>`
  services, every entry tagged with its `TypeId`. `register` returns `Err` on a
  duplicate name; `get::<M>(name)` returns `None` on a name *or type* mismatch.

### Construction — the `wire()` function

`wire()` builds the whole graph. It opens with one system and one registry for
the process:

```rust
let system = ActorSystem::new();
```

Then it spawns the "spine" actors one at a time. Note the recurring pattern —
`system.spawn(X::new(...))` returns `(tx, _handle)`, and that `tx` becomes the
**constructor argument** of the next actor:

```rust
let (memory_graph_tx, _) = system.spawn(MemoryGraphActor::new());
let (bm_tx, _)           = system.spawn(BuildManagerActor::new(memory_graph_tx.clone()));
let (chat_tx, _)         = system.spawn(ChatActor::new());
let (mcp_tx, _)          = system.spawn(McpClientActor::new());
let (llm_tx, _)          = system.spawn(LlmActor::new(configs));
let (system_tx, _)       = system.spawn(SystemActor::new());
```

The **coordinator** — the hub — is spawned by injecting many senders into its
constructor:

```rust
let (coord_tx, _) = system.spawn(CoordinatorActor::new(
    chat_tx,
    tools_tx,
    mcp_tx,
    llm_tx,
    system_tx,
    memory_graph_tx.clone(),
    project_query_tx.clone(),
    idle(),          // IDE transport — unused in a headless run
    tool_router_tx,
    idle(),          // plan orchestrator — unused here
    idle(),
));
```

That `CoordinatorActor::new(...)` argument list **is the wiring**. There is no
config file describing the graph — the dependency edges are Rust,
type-checked constructor arguments. Two helpers make the bookkeeping bearable:

- **`idle()`** returns a `Sender` whose receiver is drained forever — a stand-in
  for a dependency this particular run never exercises (the IDE transport, the
  plan orchestrator). You must still supply *some* sender, so the actor can be
  constructed.
- **Cloning senders** (`x_tx.clone()`) is how one actor's mailbox is shared with
  several consumers: each clone is another handle that keeps the actor alive.

A separate **tool registry** (the `tools/call` dispatch table) is built and given
to the router as a constructor argument:

```rust
let tool_registry = build_default_registry(/* many idle() senders, bm_tx.clone() */).await?;
let (tool_router_tx, _) = system.spawn(ToolRouterActor::new(tool_registry, mcp_tx.clone()));
let (tools_tx, _)       = system.spawn(ToolsActor::new(tool_router_tx.clone()));
```

The tool registry is **not** the `ServiceRegistry` — it is the catalog of callable
tools, kept distinct from the actor dependency table.

### The two wiring mechanisms

The app uses both ways of resolving dependencies, and the distinction matters.

**A. Constructor injection — the direct spine.** Pass `mpsc::Sender<M>` into
`X::new(...)`. This is compile-time checked and covers the main flow — the
concrete graph spawned above.

**B. Registry lookup — the late-bound parts.** Some components cannot be handed
their collaborators at construction time. Here the `createProject/*` handlers
(the "FFI dispatch" method set) resolve their actors **at request time** from a
registry, not from constructor arguments. So `wire()` builds an
`Arc<ServiceRegistry>` and registers named, typed senders:

```rust
let registry = Arc::new(ServiceRegistry::new());

let (project_analyzer_tx, _) = system.spawn(ProjectAnalyzerActor::new());
let _ = registry.register::<ProjectAnalyzerMessage>("project.analyzer", project_analyzer_tx);
let _ = registry.register::<BuildManagerMessage>("build.manager", bm_tx.clone());
let _ = registry.register::<MemoryGraphMessage>("memory_graph", memory_graph_tx.clone());
let _ = registry.register::<MemoryGraphMessage>("knowledge_graph", memory_graph_tx.clone());
let _ = registry.register::<ProjectQueryMessage>("project.query", project_query_tx);
```

…and then hands that registry to the coordinator to attach as "FFI deps":

```rust
coord_tx.send(CoordinatorMessage::SetFfiDeps {
    registry,
    state: Box::new(FfiSharedState { /* project_root, analysis, watcher_out_tx */ }),
}).await?;
```

`SetFfiDeps` is the **wiring that arrives after the graph is up**: a component
(the FFI layer) that could not be wired by constructor now receives the registry
and calls `registry.get::<T>(name)` when it needs a collaborator. Because lookups
are `TypeId`-checked, a misspelled name or wrong message type returns `None`, and
the handler fails with "FFI dispatch deps not attached" rather than misbehaving.

Two subtleties:

- The `ServiceRegistry` above is for **actors**. The `build_default_registry`
  table is for **tools** — a different concept, passed to the router by
  constructor, never into the `ServiceRegistry`.
- The `ServiceRegistry` the app registers into here is **its own** `Arc`, not
  `system.registry()`. The registry is a general-purpose late-binding table; it
  can be stood up wherever a set of name-keyed, type-checked handles is needed.

### Running it

Running is a loop of request/reply messages against one entry point. The driver
holds only `coord_tx` and never touches any actor's internals. The request/reply
envelope is a oneshot channel carried *inside* the message:

```rust
async fn call(coord_tx, method, params) -> Result<serde_json::Value> {
    let (tx, rx) = oneshot::channel();
    coord_tx.send(CoordinatorMessage::HandleRequest {
        method: method.to_string(),
        params,
        response_tx: tx,
    }).await?;
    Ok(rx.await?)   // block until the coordinator (and everything behind it) answers
}
```

`main()` opens the Tokio runtime, scopes config, wires the graph, and drives the
whole create-project pipeline as four sequential calls:

```rust
#[tokio::main]
async fn main() -> Result<()> {
    spire_core::config::set_app_name("spire-esp32");     // scope config to this app
    let configs = spire_core::config::resolve_llm_configs();
    let wired = wire(configs).await?;
    let coord = &wired.coord;

    call(coord, "createProject/ParseComposition", ...).await?;  // design
    call(coord, "createProject/Scaffold",         ...).await?;  // tree
    call(coord, "createProject/Fill",             ...).await?;  // plan (LLM agent loop)
    call(coord, "createProject/ExecutePlan",      ...).await?;  // write
    Ok(())
}
```

Each call is synchronous from the caller's view: send → the coordinator fans out
to the actors it was injected with (LLM, tools, memory graph, build manager,
project creation, filesystem) → everything resolves through nested send/reply
chains → the original `response_tx` fires → `call` returns the JSON.

### Lifecycle

Two facts, both visible in the code:

- The `_handle`s from `system.spawn(...)` are dropped immediately
  (`let (tx, _) = …`). Dropping a `JoinHandle` **detaches** the task — it keeps
  running. The actors stay alive not because of the handles but because the
  **senders** are held: the coordinator holds clones of almost every `tx`, so
  every mailbox stays open and every loop keeps running. When `main` returns and
  `coord_tx` (the last sender) drops, downstream senders drop in turn, each
  `recv().await` returns `None`, and the graph tears itself down. Shutdown is
  simply "drop the entry-point sender."
- `Actor::handle` returns `()`, not `Result`. Failure travels back through the
  channel as a value (`Responder<T> = oneshot::Sender<Result<T, ActorError>>`),
  never as a panic or an unwound task.

### The graph, visually

```mermaid
graph TD
    CALL["call(createProject/…)"] --> COORD["CoordinatorActor — the hub<br/>chat · tools · mcp · llm · system<br/>memory_graph · tool_router · project_query<br/>+ FFI registry"]

    COORD --> TOOLS["ToolsActor"]
    COORD --> LLM["LlmActor"]
    COORD --> ROUTER["ToolRouterActor<br/>(tool registry + mcp)"]

    COORD -->|"SetFfiDeps"| FFI["FFI handlers createProject/*"]
    FFI --> SR["ServiceRegistry — typed, named"]
    SR --> PA["project.analyzer → ProjectAnalyzerActor"]
    SR --> BM["build.manager → BuildManagerActor"]
    SR --> MG["memory_graph → MemoryGraphActor"]
    SR --> PQ["project.query → ProjectQueryActor"]
    SR --> FS["filesystem → FilesystemModule"]
```

Constructor injection forms the spine (the top of the graph); the registry wires
the parts attached after startup (the bottom).

This section is the "how a real application uses the runtime" counterpart to the
runtime-focused `spire-actor-architecture.md` and the platform-focused
`spire-core-architecture.md`.
