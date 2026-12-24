//! What the core reports for people who look for the cause of a problem: on
//! stderr, and in the developer console of the app.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct LogLine {
    /// Counts up; ask for what follows the last one you know.
    pub id: u64,
    /// Milliseconds since 1970.
    pub timestamp: u64,
    pub text: String,
}

const KEPT_LINES: usize = 2000;
static LINES: Mutex<(u64, VecDeque<LogLine>)> = Mutex::new((0, VecDeque::new()));
static PROTOCOL: AtomicBool = AtomicBool::new(false);

/// Report a line. Never name passwords, tokens or what people write.
#[macro_export]
macro_rules! log {
    ($($part:tt)*) => {{
        let line = format!($($part)*);
        eprintln!("{line}");
        $crate::log::keep(line);
    }};
}

pub fn keep(text: String) {
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |t| t.as_millis() as u64);
    let mut lines = LINES.lock().unwrap_or_else(|e| e.into_inner());
    lines.0 += 1;
    let id = lines.0;
    lines.1.push_back(LogLine {
        id,
        timestamp,
        text,
    });
    if lines.1.len() > KEPT_LINES {
        lines.1.pop_front();
    }
}

/// The kind and size of a message to or from the server, if someone is
/// watching; never what it says.
pub(crate) fn protocol(direction: char, kind: u16, bytes: usize) {
    use crate::framing::*;
    if !PROTOCOL.load(Ordering::Relaxed) || kind == TYPE_UDP_TUNNEL || kind == TYPE_PING {
        return;
    }
    keep(format!(
        "[protocol] {direction} {} ({bytes} bytes)",
        message_name(kind)
    ));
}

/// Lines after the one with the id `after`, oldest first.
#[uniffi::export]
pub fn developer_log(after: u64) -> Vec<LogLine> {
    let lines = LINES.lock().unwrap_or_else(|e| e.into_inner());
    lines.1.iter().filter(|l| l.id > after).cloned().collect()
}

/// Also note every message to and from the server.
#[uniffi::export]
pub fn set_protocol_log(enabled: bool) {
    PROTOCOL.store(enabled, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_lines_follow_the_last_known_one() {
        // Other tests write lines too.
        let mine = |after| -> Vec<LogLine> {
            let mut lines = developer_log(after);
            lines.retain(|l| l.text.starts_with("test-log"));
            lines
        };
        keep("test-log 1".into());
        crate::log!("test-log {}", 2);
        let lines = mine(0);
        assert_eq!(lines[1].text, "test-log 2");
        assert!(lines[0].id < lines[1].id && lines[0].timestamp > 1_700_000_000_000);
        assert_eq!(mine(lines[0].id).len(), 1);
        assert_eq!(mine(lines[1].id).len(), 0);
    }

    #[test]
    fn old_lines_are_dropped() {
        for _ in 0..KEPT_LINES + 10 {
            keep("filler".into());
        }
        assert!(developer_log(0).len() <= KEPT_LINES);
    }
}
