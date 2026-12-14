# Swimble plugin SDK (Rust)

A separate Cargo workspace (own `Cargo.lock`; it does not depend on
`mumble_core`):

| Crate | What |
|---|---|
| `swimble-plugin-sys` | Raw `#[repr(C)]` bindings of Mumble's `MumblePlugin.h` (API 1.0/1.2) and `rust-core/include/swimble_plugin.h` (Extension ABI v1). `tests/layout.rs` compiles the host's C layout fixtures and checks every size, offset, constant and (with `clang`) function signature. |
| `swimble-plugin` | Safe wrapper: `trait SwimblePlugin`, typed `Event`s, a `sui/1` builder (`sui::`), typed service handles (ui, chat, settings, storage, timers, net, notify, prompts, shortcuts, audio, video, overlay, connections, permissions, server actions, capture), a `Mumble` API wrapper, and `export_swimble_plugin!`, which emits every mandatory and optional Mumble export plus the two `swimble_plugin_*` exports, each wrapped in `catch_unwind`. |

```rust
use swimble_plugin::prelude::*;

struct Hello;

impl SwimblePlugin for Hello {
    fn name() -> &'static str { "Hello" }
    fn requested_caps() -> Caps { Caps::UI }
    fn on_init(ctx: &Context) -> Result<Self, MumbleError> {
        if let Some(ui) = ctx.host().and_then(|h| h.ui()) {
            ui.set_tree(Slot::Settings, &sui::doc(sui::form().child(sui::label("Hi")))).ok();
        }
        Ok(Hello) // without Swimble, ctx.host() is None: a plain Mumble plugin
    }
}

export_swimble_plugin!(Hello);
```

Build the crate as `crate-type = ["cdylib"]` and keep `panic = "unwind"`.

```sh
cargo test --manifest-path rust-core/sdk/Cargo.toml --locked --workspace
```
