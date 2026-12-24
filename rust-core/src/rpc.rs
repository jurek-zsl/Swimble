//! Per-user local control socket. It accepts a fixed command vocabulary only.

/// Told when the local-control queue gains commands, so the app can drain it
/// with `take_local_commands` instead of polling. Called from the socket
/// thread; implementations should hop to their own executor.
#[uniffi::export(callback_interface)]
pub trait LocalCommandListener: Send + Sync {
    fn on_local_commands_available(&self);
}
#[cfg(all(unix, not(target_os = "ios")))]
use std::{
    collections::VecDeque,
    io::{Read, Write},
    os::unix::{
        fs::{MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::PathBuf,
    sync::{Mutex, OnceLock},
};
#[cfg(all(unix, not(target_os = "ios")))]
static COMMANDS: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
#[cfg(all(unix, not(target_os = "ios")))]
static LISTENER: Mutex<Option<std::sync::Arc<dyn LocalCommandListener>>> = Mutex::new(None);
#[cfg(all(unix, not(target_os = "ios")))]
static STARTED: OnceLock<Result<String, String>> = OnceLock::new();
#[cfg(all(unix, not(target_os = "ios")))]
pub fn socket_path() -> PathBuf {
    std::env::temp_dir()
        .join(format!("swimble-control-{}", unsafe { libc::geteuid() }))
        .join("control.sock")
}
#[cfg(all(unix, not(target_os = "ios")))]
fn valid(command: &str) -> bool {
    match command {
        "mute" | "unmute" | "togglemute" | "deaf" | "undeaf" | "toggledeaf" | "starttalking"
        | "stoptalking" => true,
        _ => command
            .strip_prefix("join ")
            .or_else(|| command.strip_prefix("listen "))
            .is_some_and(|id| id.parse::<u32>().is_ok()),
    }
}
#[cfg(all(unix, not(target_os = "ios")))]
#[uniffi::export]
pub fn start_local_control() -> String {
    STARTED
        .get_or_init(|| {
            let path = socket_path();
            let parent = path.parent().unwrap();
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            let meta = std::fs::symlink_metadata(parent).map_err(|e| e.to_string())?;
            if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } {
                return Err("Unsafe local-control directory".into());
            }
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| e.to_string())?;
            if path.exists() {
                if UnixStream::connect(&path).is_ok() {
                    return Err("Another Swimble instance owns local control".into());
                }
                std::fs::remove_file(&path).map_err(|e| e.to_string())?;
            }
            let listener = UnixListener::bind(&path).map_err(|e| e.to_string())?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                .map_err(|e| e.to_string())?;
            std::thread::Builder::new()
                .name("Swimble local control".into())
                .spawn(move || {
                    for mut stream in listener.incoming().flatten() {
                        let _ =
                            stream.set_read_timeout(Some(std::time::Duration::from_millis(200)));
                        let mut bytes = [0u8; 1024];
                        let n = stream.read(&mut bytes).unwrap_or(0);
                        let command = String::from_utf8_lossy(&bytes[..n]).trim().to_string();
                        let queued = {
                            let mut queue = COMMANDS.lock().unwrap();
                            if valid(&command) && queue.len() < 64 {
                                queue.push_back(command);
                                true
                            } else {
                                false
                            }
                        };
                        let reply = if queued {
                            "queued\n"
                        } else {
                            "invalid command or queue full\n"
                        };
                        let _ = stream.write_all(reply.as_bytes());
                        if queued {
                            notify_listener();
                        }
                    }
                })
                .map_err(|e| e.to_string())?;
            Ok(path.display().to_string())
        })
        .clone()
        .unwrap_or_else(|e| format!("Unavailable: {e}"))
}
#[cfg(all(unix, not(target_os = "ios")))]
#[uniffi::export]
pub fn take_local_commands() -> Vec<String> {
    COMMANDS.lock().unwrap().drain(..).collect()
}
#[cfg(all(unix, not(target_os = "ios")))]
fn notify_listener() {
    // Clone out of the lock so the callback never runs with a guard held.
    let listener = LISTENER.lock().unwrap().clone();
    if let Some(listener) = listener {
        listener.on_local_commands_available();
    }
}
/// Registers the listener told about newly queued commands (replacing any
/// previous one). If commands are already waiting it is called once right
/// away, so nothing queued before registration is stranded.
/// Without local control (iOS) the listener is never called.
#[uniffi::export]
pub fn set_local_command_listener(listener: Box<dyn LocalCommandListener>) {
    #[cfg(all(unix, not(target_os = "ios")))]
    {
        *LISTENER.lock().unwrap() = Some(std::sync::Arc::from(listener));
        let pending = !COMMANDS.lock().unwrap().is_empty();
        if pending {
            notify_listener();
        }
    }
    #[cfg(not(all(unix, not(target_os = "ios"))))]
    drop(listener);
}
#[cfg(not(all(unix, not(target_os = "ios"))))]
#[uniffi::export]
pub fn start_local_control() -> String {
    "Local control is not supported on this platform".into()
}
#[cfg(not(all(unix, not(target_os = "ios"))))]
#[uniffi::export]
pub fn take_local_commands() -> Vec<String> {
    Vec::new()
}
#[cfg(all(test, all(unix, not(target_os = "ios"))))]
mod tests {
    use super::*;
    #[test]
    fn commands_are_not_arbitrary_shell_input() {
        assert!(valid("mute"));
        assert!(valid("join 123"));
        assert!(!valid("join -1"));
        assert!(!valid("mute; touch /tmp/file"));
        assert!(!valid("eval code"));
    }
}

#[cfg(all(test, all(unix, not(target_os = "ios"))))]
mod socket_tests {
    use super::*;
    #[test]
    fn local_control_socket_is_private_and_rejects_unknown_commands() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        struct Counter(Arc<AtomicUsize>);
        impl LocalCommandListener for Counter {
            fn on_local_commands_available(&self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        // Globals are shared, so the listener checks live in this one test.
        // A listener registered with an empty queue is not called; one
        // registered late still learns about already queued commands.
        let early = Arc::new(AtomicUsize::new(0));
        take_local_commands();
        set_local_command_listener(Box::new(Counter(early.clone())));
        assert_eq!(early.load(Ordering::SeqCst), 0);
        COMMANDS.lock().unwrap().push_back("deaf".into());
        let late = Arc::new(AtomicUsize::new(0));
        set_local_command_listener(Box::new(Counter(late.clone())));
        assert_eq!(late.load(Ordering::SeqCst), 1);
        assert_eq!(take_local_commands(), vec!["deaf"]);
        let calls = Arc::new(AtomicUsize::new(0));
        set_local_command_listener(Box::new(Counter(calls.clone())));
        assert_eq!(early.load(Ordering::SeqCst), 0);

        let status = start_local_control();
        // A separately running app owns its own socket; do not alter it.
        if status.starts_with("Unavailable:") {
            return;
        }
        assert_eq!(
            std::fs::metadata(socket_path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        let mut socket = UnixStream::connect(socket_path()).unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        socket.write_all(b"not-a-command").unwrap();
        let mut reply = String::new();
        socket.read_to_string(&mut reply).unwrap();
        assert!(reply.starts_with("invalid"));
        assert_eq!(calls.load(Ordering::SeqCst), 0, "rejected command notified");
        let mut socket = UnixStream::connect(socket_path()).unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        socket.write_all(b"mute").unwrap();
        let mut reply = String::new();
        socket.read_to_string(&mut reply).unwrap();
        assert_eq!(reply, "queued\n");
        // The socket thread notifies just after replying.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while calls.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(take_local_commands(), vec!["mute"]);
        std::fs::remove_file(socket_path()).unwrap();
    }
}
