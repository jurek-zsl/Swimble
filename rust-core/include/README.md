# Swimble plugin SDK headers

| File | What it is |
|---|---|
| `swimble_plugin.h` | The **Swimble Extension ABI v1** (MIT). Self-contained C11 header; include it with or without Mumble's `MumblePlugin.h`. |
| `sui-1.md` | The `sui/1` declarative UI schema used by the `swimble.ui`, `swimble.chat` (cards) and `swimble.overlay` services. |
| `swimble_bridge.h` | **Internal** Swift ↔ Rust media bridge (video presentation table, capture frame delivery). Not part of the plugin SDK. |

A Swimble extension plugin is a normal Mumble plugin (API 1.0 or 1.2) that
additionally exports:

```c
uint32_t         swimble_plugin_abi_version(void);
swimble_status_t swimble_plugin_attach(const SwimbleHostV1 *host, SwimblePluginV1 *out);
```

Stock Mumble never resolves these symbols, so the same binary works in both
hosts. In Swimble, `attach` is called before `mumble_init`; if it is not
called, run as a plain Mumble plugin.

Rules in one paragraph: majors must match, minors only append fields (probe
with `SWIMBLE_HAS`), services are looked up by name and versioned on their own,
callbacks arrive on the host's `swimble-plugin-main` thread, host functions are
callable from any thread and never block, `SwimbleStr` arguments are borrowed
for the call, `SwimbleBuf` results are released with `host->release`.

The Rust mirror of the header lives in `src/plugin_host/ext/abi.rs`; a test
compares both layouts with a C compiler, so the header is the source of truth.
The v1 header is **frozen**: changes are additive only and bump
`SWIMBLE_EXT_ABI_MINOR`.
