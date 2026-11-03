# flatbuffers — vendored

The header-only C++ runtime of [Google FlatBuffers](https://github.com/google/flatbuffers), present in
the tree so that the `ble` component's optional typed values (`ble_flatbuffers.hpp`) compile without
the build reaching a component registry at configure time.

This is a **vendoring wrapper**, not one of the library's product components: it ships no protocol and
no algorithm of its own, only somebody else's headers. It states no `SPIRE.component.yaml` and no
`SPIRE_COMPONENT_KIND`, for the same reason `lvgl` does not.

## What was vendored

- Upstream: <https://github.com/google/flatbuffers>
- Tag: `v24.3.25`
- Licence: Apache-2.0 (see `LICENSE`)

Only the **runtime** — `flatbuffers/flatbuffers.h` and the fifteen headers it includes (the builder and
the verifier) — is vendored, under `include/flatbuffers/`:

```
allocator.h  array.h  base.h  buffer.h  buffer_ref.h  default_allocator.h
detached_buffer.h  flatbuffer_builder.h  flatbuffers.h  stl_emulation.h
string.h  struct.h  table.h  vector.h  vector_downward.h  verifier.h
```

The schema compiler (`flatc`), reflection and the IDL parser are **not** vendored: `ble_flatbuffers.hpp`
never includes them.

## Upgrading

Replace the headers under `include/flatbuffers/` with the ones from the chosen tag, byte for byte. Do
not edit them by hand: an edit here is an edit to a third-party project, with nobody to upstream it to
and nothing to carry it forward. Update the tag named here and in `CMakeLists.txt` when you do.
