# `spire-afm-bridge` — the on-device model behind an LLM profile

A profile with `"provider": "apple_foundation_models"` sends its prompts to this helper
instead of to an HTTP endpoint. The model is Apple's on-device system model: no socket, no
API key, no account — which is the whole point, because it is the ~3 B model the per-unit
fill was designed around ([`docs/small-model-fill-plan.md`](../../docs/small-model-fill-plan.md)).

The Rust half is `AppleFoundationModelsBackend` in `spire-core`
(`src/subsystems/llm/llm.rs`). This directory is the Swift half.

## Build

```sh
tools/afm-bridge/build.sh          # macOS 26 or later
```

That writes `tools/afm-bridge/spire-afm-bridge`. Nothing builds it automatically: a machine
without the framework can still build and test Spire, and the bridge's tests use a shell
script in its place (`spire-core/tests/llm_provider_tests.rs`).

## Use

Either put the binary on `PATH` as `spire-afm-bridge`, or point a profile at it — for this
provider `api_url` is a **path**, not a URL, because an on-device model's endpoint is a
program:

```json
{
  "provider": "apple_foundation_models",
  "api_url": "/Users/me/spire/tools/afm-bridge/spire-afm-bridge",
  "api_key": "",
  "model": "on-device",
  "max_tokens": 4096,
  "temperature": 0.2
}
```

Assign it to one role in `llm-profiles.json` and leave the rest on an HTTP profile — a role
is a pointer, so the on-device model can serve `coding` while `base` stays on the cloud.

## The contract

One JSON object in on stdin, one out on stdout. `spire-core` spawns the helper per request,
writes the request, **closes stdin** (read to EOF rather than counting bytes) and reads one
line.

| Direction | Field | Meaning |
| --- | --- | --- |
| in | `prompt` | the whole prompt — one string, already assembled |
| in | `model` | the profile's name for the model; the device has only one |
| in | `max_tokens` | the profile's ceiling on the answer, in tokens |
| in | `temperature` | the profile's sampling temperature |
| out | `text` | the answer |
| out | `error` | a failure, in words the caller will show |

No `usage` is reported: Foundation Models exposes no tokenizer, so a count would be an
invention. The Rust side then leaves `prompt_tokens`/`completion_tokens` at 0 and the
measurement harness compares **characters** instead of tokens across providers.

`max_tokens` and `temperature` both reach the model, as the session's
`GenerationOptions(temperature:maximumResponseTokens:)`. That is not decoration here:
Foundation Models answers until its window runs out, so a profile with no ceiling can spend
the whole context on one reply — and a fill that a *prompt* was supposed to bound would
instead be bounded by whatever the model felt like writing. A request that omits either
field, or sends `max_tokens: 0`, keeps the framework's default.

Both are the profile's, not the request's: `spire-core` reads them from `llm-profiles.json`
and sends them on every call, so the ceiling is set once per role rather than threaded
through the prompt.

## Why a process and not FFI

Swift and Rust can meet over `extern "C"`, but that boundary has to be re-declared for
every SDK change and every toolchain combination. A JSON object per request is a contract
that changes when the *features* change, and it can be exercised — and is — by a shell
script on a machine that has no model at all.
