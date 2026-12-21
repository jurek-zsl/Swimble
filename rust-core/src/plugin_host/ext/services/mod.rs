//! Service registry for `SwimbleHostV1.get_service`.
//!
//! Every service module exposes `NAME`, `VERSION` and
//! `vtable() -> Option<&'static Table>`. A module returning `None` is not
//! offered yet and lookups report `SWIMBLE_NOT_FOUND`. Adding a service means
//! adding one line to [`lookup`]; nothing else in the host changes.

pub mod audio;
pub mod capture;
pub mod chat;
pub mod connections;
pub mod core;
pub mod net;
pub mod notify;
pub mod overlay;
pub mod permissions;
pub mod prompts;
pub mod server_actions;
pub mod settings;
pub mod shortcuts;
pub mod storage;
pub mod timers;
pub mod ui;
pub mod video;

use std::ffi::c_void;

fn entry<T>(version: u32, vt: Option<&'static T>) -> Option<(*const c_void, u32)> {
    vt.map(|t| ((t as *const T).cast(), version))
}

/// Find service `name` with at least `min_version`; returns the vtable
/// pointer and the offered version.
pub fn lookup(name: &str, min_version: u32) -> Option<(*const c_void, u32)> {
    let found = match name {
        core::NAME => entry(core::VERSION, core::vtable()),
        connections::NAME => entry(connections::VERSION, connections::vtable()),
        net::NAME => entry(net::VERSION, net::vtable()),
        ui::NAME => entry(ui::VERSION, ui::vtable()),
        settings::NAME => entry(settings::VERSION, settings::vtable()),
        prompts::NAME => entry(prompts::VERSION, prompts::vtable()),
        notify::NAME => entry(notify::VERSION, notify::vtable()),
        storage::NAME => entry(storage::VERSION, storage::vtable()),
        permissions::NAME => entry(permissions::VERSION, permissions::vtable()),
        chat::NAME => entry(chat::VERSION, chat::vtable()),
        server_actions::NAME => entry(server_actions::VERSION, server_actions::vtable()),
        shortcuts::NAME => entry(shortcuts::VERSION, shortcuts::vtable()),
        timers::NAME => entry(timers::VERSION, timers::vtable()),
        overlay::NAME => entry(overlay::VERSION, overlay::vtable()),
        video::NAME => entry(video::VERSION, video::vtable()),
        capture::NAME => entry(capture::VERSION, capture::vtable()),
        audio::NAME => entry(audio::VERSION, audio::vtable()),
        _ => None,
    }?;
    (found.1 >= min_version).then_some(found)
}

/// Names of every service this build knows (offered or not), for diagnostics.
pub const ALL_SERVICES: [&str; 17] = [
    core::NAME,
    connections::NAME,
    net::NAME,
    ui::NAME,
    settings::NAME,
    prompts::NAME,
    notify::NAME,
    storage::NAME,
    permissions::NAME,
    chat::NAME,
    server_actions::NAME,
    shortcuts::NAME,
    timers::NAME,
    overlay::NAME,
    video::NAME,
    capture::NAME,
    audio::NAME,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_service_is_not_found() {
        assert!(lookup("swimble.unknown", 1).is_none());
    }

    #[test]
    fn names_match_header_constants() {
        use crate::plugin_host::ext::abi::*;
        assert_eq!(
            ALL_SERVICES,
            [
                SWIMBLE_SERVICE_CORE,
                SWIMBLE_SERVICE_CONNECTIONS,
                SWIMBLE_SERVICE_NET,
                SWIMBLE_SERVICE_UI,
                SWIMBLE_SERVICE_SETTINGS,
                SWIMBLE_SERVICE_PROMPTS,
                SWIMBLE_SERVICE_NOTIFY,
                SWIMBLE_SERVICE_STORAGE,
                SWIMBLE_SERVICE_PERMISSIONS,
                SWIMBLE_SERVICE_CHAT,
                SWIMBLE_SERVICE_SERVER_ACTIONS,
                SWIMBLE_SERVICE_SHORTCUTS,
                SWIMBLE_SERVICE_TIMERS,
                SWIMBLE_SERVICE_OVERLAY,
                SWIMBLE_SERVICE_VIDEO,
                SWIMBLE_SERVICE_CAPTURE,
                SWIMBLE_SERVICE_AUDIO,
            ]
        );
    }

    #[test]
    fn version_floor_is_respected() {
        // Whatever is offered must honour min_version.
        for name in ALL_SERVICES {
            assert!(lookup(name, u32::MAX).is_none());
        }
    }
}
