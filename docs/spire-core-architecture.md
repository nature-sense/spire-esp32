# spire-core

> **Draft.** A descriptive section for the master architecture document, covering
> what `spire-core` is, what it provides, and how it is used. Code samples are
> drawn from the actual repository (README, `docs/architecture.md`, `config.rs`,
> and `spire-esp32`'s `actors/mod.rs`).

## What it is

`spire-core` is a Rust **library crate** (not a binary). It packages the shared
platform services that every Spire application is built on: an actor system, a
knowledge graph, retrieval-augmented generation (RAG), local embeddings, an LLM
client, an MCP client, tool orchestration, filesystem/git/process/search/terminal
modules, spatial queries, and vector-tile serving.

The important distinction is this: `spire-core` deliberately contains **no domain
knowledge**. It knows nothing about ESP-IDF, boards, components, or any specific
kind of project. It is the *platform* layer — the message-passing runtime and the
generic data/retrieval machinery. The domain actors that understand a particular
problem space (for example, the ESP32 coordinator, project scaffolder, and build
manager in `spire-esp32`) are separate crates that *consume* `spire-core`.

`spire-core` sits above **`spire-actor`**, the generic, domain-agnostic actor
runtime (the `Actor`, `ChildActorSystem`, `ActorSystem`, and
`ServiceRegistry` primitives). `spire-core` depends on it and supplies the
*domain actors* of the platform — the chat actor, the memory-graph actor, the LLM
actor, the MCP client, the RAG actor, and so on.

```
spire-actor   (generic actor runtime)
    ▲
spire-core    (shared platform services — no domain knowledge)   ← this crate
    ▲
spire-code / spire-esp32   (domain crates: coding actors / ESP32 actors)
```

The actor runtime itself — its design principles and abstractions — is described
separately in `spire-actor-architecture.md`.

## What it provides

`spire-core`'s public surface is organised into a small number of modules:

| Module | Purpose |
| --- | --- |
| `actors` / `subsystems` | Directly-spawned actors and domain groups (chat, graph, llm, mcp, tools, rag, tile) |
| `modules` | Long-lived child actors for general-purpose services: filesystem, git, process, search, terminal |
| `models` | Data models: embeddings, memory-graph nodes/relationships, analysis |
| `graph` | `GraphDb` — a SeleneDB-backed graph store with WAL/snapshot persistence and GQL |
| `config` | User-level configuration, scoped by application, under `~/.spire/<app>/` |
| `spatial` / `tiles` | WGS84 geometry predicates and Mapbox Vector Tile (MVT) encoding |
| `embedder` | Local text embeddings via Candle (`all-MiniLM-L6-v2`, 384-dim) |
| `mcp` | The MCP client manager for connecting to external MCP servers |
| `analyzer` | Filesystem scanning and semantic file-tree building |
| `transport` | A JSON-RPC 2.0 TCP transport for talking to the host (e.g. the VS Code extension) |

The headline services are:

- **Actor framework** — every service is an actor running on Tokio, communicating
  through typed `mpsc` mailboxes and oneshot request/reply channels. The runtime
  is `spire-actor`; `spire-core` supplies the actors.
- **Knowledge graph** — `MemoryGraphActor` is the *sole* data store. It wraps
  SeleneDB's `GraphDb` and exposes GQL query/write operations. Nothing else in
  the system touches the low-level graph handle directly.
- **RAG knowledge store** — `ingest.yaml`-driven ingestion (`rag_ingest`) plus
  cosine-similarity retrieval (`RagActor`). Corpora are user-level and
  domain-scoped, not project-scoped.
- **Spatial queries + vector tiles** — graph nodes can carry WGS84 coordinates or
  geometries; `MemoryGraphActor` answers bounding-box, radius, k-nearest,
  contains, and intersects questions over them, and `TileActor` serves the same
  features as MVT tiles for map UIs.
- **Embedding** — local text embeddings via Candle, shared as `Arc<dyn Embedder>`
  so multiple actors reuse one model.
- **LLM client** — DeepSeek-compatible completions, streaming, and tool/role-aware
  calls. A *role* (`base`, `planning`, `coding`, `freeform`) is a pointer to a
  named profile, not a model name.
- **MCP client** — connects to external MCP servers over stdio or HTTP and
  aggregates their tools.
- **Tool orchestration** — a registry/dispatcher (`ToolRouterActor`,
  `ToolsActor`) plus a multi-step plan executor (`ToolOrchestrator`).
- **Platform modules** — filesystem, git, process, search, and terminal, each a
  long-lived actor exposing its own message enum and a uniform `ListTools` so the
  LLM tool layer can discover capabilities.

## How it's used

`spire-core` is consumed as a library. A domain crate declares it as a dependency
and then *wires the actors together* itself. In `spire-esp32`'s `Cargo.toml`, for
example:

```toml
# Spire — sibling repos, resolved by path (must exist next to this repo)
spire-actor = { path = "../spire-actor" }
spire-core  = { path = "../spire-core" }
```

The basic lifecycle of using it is: create an `ActorSystem`, spawn actors,
register their senders in the shared `ServiceRegistry` under stable names, then
send request/reply messages through typed channels.

```rust
use spire_core::actors::{Actor, ActorSystem, ChatActor, ChatMessage};
use tokio::sync::oneshot;

#[tokio::main]
async fn main() {
    let system = ActorSystem::new();

    // Spawn the chat actor and register its sender as a named service.
    let (chat_tx, _handle) = system.spawn(ChatActor::new());
    system.register("chat", chat_tx.clone()).unwrap();

    // Request/reply: pass a oneshot sender inside the message.
    let (reply_tx, reply_rx) = oneshot::channel();
    chat_tx
        .send(ChatMessage::GetActive { reply_to: reply_tx })
        .await
        .unwrap();

    let dialog = reply_rx.await.unwrap();
    println!("active dialog: {:?}", dialog);
}
```

Dependencies are resolved through the registry by *name and type*, and lookups
are type-checked via `TypeId`:

```rust
registry.register::<ChatMessage>("chat", chat_tx)?;
let tx: mpsc::Sender<ChatMessage> = registry.get::<ChatMessage>("chat")?;
```

Because the registry is `Mutex`-backed, lookups belong at construction/`init`
time (cached in an actor's `ChildSystemContext`), never on the hot message path.

Two details matter for how a consuming crate behaves:

1. **Actors are spawned by the consumer, not by `spire-core`.** The crate ships
   actors and subsystems; the application crate decides which to spawn and how to
   connect them. A domain crate like `spire-esp32` typically re-exports the
   `spire-core` types it needs so its own actors keep flat import paths:

   ```rust
   // crates/spire-esp32/src/actors/mod.rs
   pub use spire_core::actors::{
       Actor, ActorError, ActorSystem, ChatActor, ChatMessage, FileWatcherActor,
       LlmActor, LlmConfig, McpClientActor, MemoryGraphActor, MemoryGraphMessage, /* … */
   };
   ```

2. **Configuration is app-scoped, and the app must name itself.** All of
   `spire-core`'s config lives under `~/.spire/<app>/`. Since `spire-core` is a
   library, `CARGO_PKG_NAME` *inside* it would wrongly read `spire-core`, so the
   consuming application calls `set_app_name` once at startup:

   ```rust
   // The app names its own scope; SPIRE_APP_NAME still wins when it is set.
   spire_core::config::set_app_name(env!("CARGO_PKG_NAME"));
   ```

   After that, calls like `spire_core::config::knowledge_dir()` and
   `spire_core::config::resolve_llm_configs()` resolve against the correct
   application scope.

## What it does *not* do

A final clarifying boundary: `spire-core` owns the *platform* tool metadata and
generic actors, but the **coding/development actors** (build, project, planning,
HAL, coordinator) deliberately live in the consumer crates — `spire-code` for the
original coding platform, and `spire-esp32` for the ESP32 domain. `spire-core`'s
own `actors/mod.rs` states this outright:

> Coding/development actors (build, project, planning, HAL, coordinator) live in
> `spire-code`'s `actors` module and depend on this crate.

So `spire-core` is best understood as the **shared platform engine**: the actor
runtime, the graph store, the retrieval and embedding stack, the LLM/MCP/tool
plumbing, and the generic modules — everything that is domain-agnostic and reused
verbatim by each Spire application built on top of it.

