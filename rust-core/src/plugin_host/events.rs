//! Host events and the non-blocking event sink.
//!
//! Connections (`client.rs`), Swift (through `plugin_ffi`) and host services
//! post [`HostEvent`]s into the process-wide [`EventSink`]. Posting:
//!
//! * never blocks and never calls into plugins — call it **after** releasing
//!   your own locks;
//! * uses two lanes. *Reliable* events (lifecycle, focus, user/channel
//!   add/remove/enter/exit, plugin data, chat, routed results) go to an
//!   unbounded lane and are **never** dropped: losing one would leave the
//!   binding state machine or a plugin's world model wrong for good.
//!   *Droppable* high-rate events ([`HostEvent::is_droppable`]: talking state,
//!   user/channel/transmission state) go to a bounded lane; when it is full the
//!   *oldest droppable* event is discarded and [`EventSink::dropped`] counts it;
//! * drains both lanes in posting order (a global sequence number), so a
//!   single producer's events are always delivered in the order posted;
//! * schedules at most one drain job on plugin-main at a time (via the notifier
//!   installed with [`EventSink::set_notifier`]).
//!
//! [`EventSink::post`] is **not** real-time safe (scheduling a drain allocates
//! a job). Audio threads use [`EventSink::post_rt`] instead: lock- and
//! allocation-free, it only enqueues into the bounded lane and raises a flag
//! that a periodic tick ([`EventSink::take_rt_pending`]) turns into a drain.
//!
//! The consumer ([`super::PluginManager::pump_events`]) drains on plugin-main,
//! filters per plugin through its binding and invokes the Mumble callbacks and
//! extension events. Initial-sync ordering must match Mumble: producers post
//! `UserAdded`/`ChannelAdded`/`ChannelEntered` for the initial state *before*
//! `ServerSynchronized`.

use super::connections::ConnId;
use super::ids::PluginId;
use crossbeam_channel::{bounded, unbounded, Receiver, Sender, TrySendError};
use parking_lot::RwLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

/// Default capacity of the droppable lane of the global sink.
pub const DEFAULT_CAPACITY: usize = 8192;

/// User fields reported in [`HostEvent::UserStateChanged`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UserField {
    Name,
    Channel,
    Mute,
    Deaf,
    SelfMute,
    SelfDeaf,
    Suppressed,
    PrioritySpeaker,
    Recording,
    Comment,
    Texture,
    ListeningChannels,
}

/// Channel fields reported in [`HostEvent::ChannelStateChanged`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChannelField {
    Name,
    Parent,
    Description,
    Position,
    Links,
    Permissions,
    MaxUsers,
}

/// Everything the plugin host reacts to. Variants mirroring Mumble callbacks
/// come first; the richer typed events after them are delivered only to
/// attached extension plugins.
#[derive(Clone, Debug, PartialEq)]
pub enum HostEvent {
    // -- Mumble callbacks ---------------------------------------------------
    /// TCP/TLS established (`onServerConnected`).
    ServerConnected { conn: ConnId },
    /// `ServerSync` processed (`onServerSynchronized`).
    ServerSynchronized { conn: ConnId },
    /// Connection gone (`onServerDisconnected`). The producer awaits delivery
    /// (bounded, 1 s) before tearing the connection down.
    ServerDisconnected { conn: ConnId },
    /// `onChannelEntered`; `prev` is `None` when the user just appeared
    /// (Mumble passes -1).
    ChannelEntered {
        conn: ConnId,
        user: u32,
        prev: Option<i32>,
        new: i32,
    },
    /// `onChannelExited`.
    ChannelExited {
        conn: ConnId,
        user: u32,
        channel: i32,
    },
    /// `onUserAdded`.
    UserAdded { conn: ConnId, user: u32 },
    /// `onUserRemoved`.
    UserRemoved { conn: ConnId, user: u32 },
    /// `onChannelAdded`.
    ChannelAdded { conn: ConnId, channel: i32 },
    /// `onChannelRemoved`.
    ChannelRemoved { conn: ConnId, channel: i32 },
    /// `onChannelRenamed`.
    ChannelRenamed { conn: ConnId, channel: i32 },
    /// `onUserTalkingStateChanged`; `state` is a `MUMBLE_TS_*` value. Audio
    /// threads post it with [`EventSink::post_rt`].
    UserTalkingStateChanged { conn: ConnId, user: u32, state: i32 },
    /// `onReceiveData` (already validated: sender, data and id present).
    ReceiveData {
        conn: ConnId,
        sender: u32,
        data: Arc<[u8]>,
        data_id: Arc<str>,
    },
    /// `onKeyEvent`; `code` is a `MUMBLE_KC_*` value. Only for plugins that
    /// opted in to keyboard events.
    KeyEvent { code: u32, pressed: bool },

    // -- Extension-only events ------------------------------------------------
    /// A user's state changed (`SWIMBLE_EV_USER_STATE`).
    UserStateChanged {
        conn: ConnId,
        user: u32,
        fields: Vec<UserField>,
    },
    /// A channel's state changed (`SWIMBLE_EV_CHANNEL_STATE`).
    ChannelStateChanged {
        conn: ConnId,
        channel: i32,
        fields: Vec<ChannelField>,
    },
    /// A text message arrived or is about to be sent (`SWIMBLE_EV_TEXT_MESSAGE`).
    TextMessage {
        conn: ConnId,
        actor: Option<u32>,
        channels: Vec<i32>,
        trees: Vec<i32>,
        users: Vec<u32>,
        html: Arc<str>,
        outgoing: bool,
    },
    /// Our own transmission changed (`SWIMBLE_EV_TRANSMISSION`); `mode` is a
    /// `MUMBLE_TM_*` value.
    TransmissionChanged {
        conn: ConnId,
        talking: bool,
        mode: i32,
    },
    /// The focused window's connection changed (`SWIMBLE_EV_FOCUSED_CONNECTION`).
    FocusChanged {
        old: Option<ConnId>,
        new: Option<ConnId>,
    },
    /// App went to foreground/background (`SWIMBLE_EV_APP_STATE`).
    AppState { foreground: bool },
    /// Outcome of a server action a plugin requested
    /// (`SWIMBLE_EV_SERVER_ACTION_RESULT`), delivered **only** to `plugin`.
    /// `status` is a `swimble_status_t` (Murmur `PermissionDenied` →
    /// `SWIMBLE_DENIED`); `json` is the payload: `{}` on success,
    /// `{"error":"..."}` on failure, and for `query_users` the reply as
    /// `{"users":[{"id":N,"name":"..."}]}`.
    ServerActionResult {
        conn: ConnId,
        plugin: PluginId,
        request: u64,
        status: i32,
        json: Arc<str>,
    },
}

impl HostEvent {
    /// The connection the event belongs to, if any.
    pub fn conn(&self) -> Option<ConnId> {
        use HostEvent::*;
        match self {
            ServerConnected { conn }
            | ServerSynchronized { conn }
            | ServerDisconnected { conn }
            | ChannelEntered { conn, .. }
            | ChannelExited { conn, .. }
            | UserAdded { conn, .. }
            | UserRemoved { conn, .. }
            | ChannelAdded { conn, .. }
            | ChannelRemoved { conn, .. }
            | ChannelRenamed { conn, .. }
            | UserTalkingStateChanged { conn, .. }
            | ReceiveData { conn, .. }
            | UserStateChanged { conn, .. }
            | ChannelStateChanged { conn, .. }
            | TextMessage { conn, .. }
            | TransmissionChanged { conn, .. }
            | ServerActionResult { conn, .. } => Some(*conn),
            FocusChanged { new, .. } => *new,
            KeyEvent { .. } | AppState { .. } => None,
        }
    }

    /// True for events that drive the binding state machine.
    pub fn is_lifecycle(&self) -> bool {
        matches!(
            self,
            HostEvent::ServerConnected { .. }
                | HostEvent::ServerSynchronized { .. }
                | HostEvent::ServerDisconnected { .. }
                | HostEvent::FocusChanged { .. }
        )
    }

    /// True for high-rate state events that may be dropped under overflow
    /// (a later event of the same kind supersedes them). Everything else is
    /// reliable.
    pub fn is_droppable(&self) -> bool {
        matches!(
            self,
            HostEvent::UserTalkingStateChanged { .. }
                | HostEvent::UserStateChanged { .. }
                | HostEvent::ChannelStateChanged { .. }
                | HostEvent::TransmissionChanged { .. }
        )
    }

    /// True for events only extension plugins receive.
    pub fn is_extension_only(&self) -> bool {
        matches!(
            self,
            HostEvent::UserStateChanged { .. }
                | HostEvent::ChannelStateChanged { .. }
                | HostEvent::TextMessage { .. }
                | HostEvent::TransmissionChanged { .. }
                | HostEvent::FocusChanged { .. }
                | HostEvent::AppState { .. }
                | HostEvent::ServerActionResult { .. }
        )
    }

    /// The single plugin an event is routed to, if it is not a broadcast.
    pub fn target_plugin(&self) -> Option<PluginId> {
        match self {
            HostEvent::ServerActionResult { plugin, .. } => Some(*plugin),
            _ => None,
        }
    }
}

type Notifier = Arc<dyn Fn() + Send + Sync>;

/// An event tagged with its global posting order.
struct Sequenced {
    seq: u64,
    event: HostEvent,
}

/// Two-lane MPSC queue of [`HostEvent`]s (see the module docs).
pub struct EventSink {
    reliable_tx: Sender<Sequenced>,
    reliable_rx: Receiver<Sequenced>,
    lossy_tx: Sender<Sequenced>,
    lossy_rx: Receiver<Sequenced>,
    seq: AtomicU64,
    dropped: AtomicU64,
    scheduled: AtomicBool,
    rt_pending: AtomicBool,
    notifier: RwLock<Option<Notifier>>,
}

impl EventSink {
    /// A sink holding at most `capacity` (>= 1) undelivered *droppable*
    /// events; reliable events are unbounded.
    pub fn new(capacity: usize) -> Self {
        let (reliable_tx, reliable_rx) = unbounded();
        let (lossy_tx, lossy_rx) = bounded(capacity.max(1));
        Self {
            reliable_tx,
            reliable_rx,
            lossy_tx,
            lossy_rx,
            seq: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            scheduled: AtomicBool::new(false),
            rt_pending: AtomicBool::new(false),
            notifier: RwLock::new(None),
        }
    }

    /// Install the function that schedules a drain (normally: post
    /// `pump_events` to plugin-main). Called at most once per pending batch.
    pub fn set_notifier(&self, notifier: impl Fn() + Send + Sync + 'static) {
        *self.notifier.write() = Some(Arc::new(notifier));
    }

    /// Enqueue without scheduling a drain. Lock- and allocation-free for
    /// droppable events (bounded array channel).
    fn enqueue(&self, event: HostEvent) {
        let item = Sequenced {
            seq: self.seq.fetch_add(1, Ordering::Relaxed),
            event,
        };
        if !item.event.is_droppable() {
            let _ = self.reliable_tx.send(item);
            return;
        }
        let mut item = item;
        loop {
            match self.lossy_tx.try_send(item) {
                Ok(()) => return,
                Err(TrySendError::Full(back)) => {
                    if self.lossy_rx.try_recv().is_ok() {
                        self.dropped.fetch_add(1, Ordering::Relaxed);
                    }
                    item = back;
                }
                Err(TrySendError::Disconnected(_)) => return,
            }
        }
    }

    /// Enqueue an event without blocking and schedule a drain. Reliable
    /// events are never dropped; on overflow of the droppable lane its oldest
    /// event is discarded. Not real-time safe (see [`Self::post_rt`]).
    pub fn post(&self, event: HostEvent) {
        self.enqueue(event);
        self.schedule();
    }

    /// Real-time safe post for audio threads: no locks, no allocation, no
    /// drain scheduling. Only droppable events are accepted (others are
    /// routed through the reliable lane, which may allocate). Delivery
    /// happens at the next drain, which the periodic tick triggers via
    /// [`Self::take_rt_pending`].
    pub fn post_rt(&self, event: HostEvent) {
        debug_assert!(event.is_droppable(), "post_rt is for droppable events");
        self.enqueue(event);
        self.rt_pending.store(true, Ordering::Release);
    }

    /// For the periodic tick: if [`Self::post_rt`] enqueued anything since
    /// the last call, clear the flag and schedule a drain. Returns whether a
    /// drain was requested.
    pub fn take_rt_pending(&self) -> bool {
        if self.rt_pending.swap(false, Ordering::AcqRel) {
            self.schedule();
            true
        } else {
            false
        }
    }

    fn schedule(&self) {
        if !self.scheduled.swap(true, Ordering::AcqRel) {
            let notifier = self.notifier.read().clone();
            match notifier {
                Some(n) => n(),
                // Nobody to wake: leave the flag clear so a later notifier
                // installation plus post still schedules a drain.
                None => self.scheduled.store(false, Ordering::Release),
            }
        }
    }

    /// Drain all queued events of both lanes in posting order, calling `f`
    /// for each. Intended for plugin-main (single consumer). Returns the
    /// number of events handled.
    pub fn drain(&self, mut f: impl FnMut(HostEvent)) -> usize {
        // Clear first so events posted while draining schedule a new drain.
        self.scheduled.store(false, Ordering::Release);
        let mut reliable: Option<Sequenced> = None;
        let mut lossy: Option<Sequenced> = None;
        let mut n = 0;
        loop {
            if reliable.is_none() {
                reliable = self.reliable_rx.try_recv().ok();
            }
            if lossy.is_none() {
                lossy = self.lossy_rx.try_recv().ok();
            }
            let next = match (&reliable, &lossy) {
                (None, None) => break,
                (Some(_), None) => reliable.take(),
                (None, Some(_)) => lossy.take(),
                (Some(r), Some(l)) if r.seq <= l.seq => reliable.take(),
                _ => lossy.take(),
            };
            if let Some(item) = next {
                f(item.event);
                n += 1;
            }
        }
        n
    }

    /// Number of droppable events discarded because their lane was full.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Number of events currently queued (both lanes).
    pub fn len(&self) -> usize {
        self.reliable_rx.len() + self.lossy_rx.len()
    }

    /// True when no event is queued.
    pub fn is_empty(&self) -> bool {
        self.reliable_rx.is_empty() && self.lossy_rx.is_empty()
    }
}

impl Default for EventSink {
    fn default() -> Self {
        Self::new(DEFAULT_CAPACITY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// A droppable event.
    fn ev(n: u32) -> HostEvent {
        HostEvent::UserTalkingStateChanged {
            conn: ConnId(0),
            user: n,
            state: 1,
        }
    }

    /// A reliable event.
    fn rel(n: u32) -> HostEvent {
        HostEvent::UserAdded {
            conn: ConnId(0),
            user: n,
        }
    }

    #[test]
    fn fifo_order() {
        let s = EventSink::new(16);
        for i in 0..5 {
            s.post(ev(i));
        }
        let mut got = vec![];
        assert_eq!(s.drain(|e| got.push(e)), 5);
        assert_eq!(got, (0..5).map(ev).collect::<Vec<_>>());
    }

    #[test]
    fn overflow_drops_oldest_and_counts() {
        let s = EventSink::new(3);
        for i in 0..5 {
            s.post(ev(i));
        }
        assert_eq!(s.dropped(), 2);
        let mut got = vec![];
        s.drain(|e| got.push(e));
        assert_eq!(got, vec![ev(2), ev(3), ev(4)]);
    }

    #[test]
    fn reliable_events_survive_overflow_in_order() {
        let s = EventSink::new(2);
        let lifecycle = HostEvent::ServerSynchronized { conn: ConnId(0) };
        s.post(ev(0));
        s.post(rel(100));
        s.post(lifecycle.clone());
        for i in 1..10 {
            s.post(ev(i));
        }
        s.post(HostEvent::ServerDisconnected { conn: ConnId(0) });
        assert_eq!(s.dropped(), 8);
        let mut got = vec![];
        s.drain(|e| got.push(e));
        assert_eq!(
            got,
            vec![
                rel(100),
                lifecycle,
                ev(8),
                ev(9),
                HostEvent::ServerDisconnected { conn: ConnId(0) }
            ]
        );
    }

    #[test]
    fn lanes_merge_in_posting_order() {
        let s = EventSink::new(16);
        let order = [ev(1), rel(2), ev(3), ev(4), rel(5), ev(6)];
        for e in &order {
            s.post(e.clone());
        }
        let mut got = vec![];
        assert_eq!(s.drain(|e| got.push(e)), 6);
        assert_eq!(got, order.to_vec());
    }

    #[test]
    fn post_rt_defers_scheduling_to_the_tick() {
        let s = EventSink::new(4);
        let n = Arc::new(AtomicUsize::new(0));
        let n2 = Arc::clone(&n);
        s.set_notifier(move || {
            n2.fetch_add(1, Ordering::SeqCst);
        });
        s.post_rt(ev(1));
        assert_eq!(n.load(Ordering::SeqCst), 0);
        assert!(s.take_rt_pending());
        assert!(!s.take_rt_pending());
        assert_eq!(n.load(Ordering::SeqCst), 1);
        assert_eq!(s.len(), 1);
    }

    #[test]
    fn notifier_fires_once_per_batch() {
        let s = EventSink::new(16);
        let n = Arc::new(AtomicUsize::new(0));
        let n2 = Arc::clone(&n);
        s.set_notifier(move || {
            n2.fetch_add(1, Ordering::SeqCst);
        });
        s.post(ev(1));
        s.post(ev(2));
        assert_eq!(n.load(Ordering::SeqCst), 1);
        s.drain(|_| {});
        s.post(ev(3));
        assert_eq!(n.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn post_without_notifier_then_with() {
        let s = EventSink::new(4);
        s.post(ev(1));
        let n = Arc::new(AtomicUsize::new(0));
        let n2 = Arc::clone(&n);
        s.set_notifier(move || {
            n2.fetch_add(1, Ordering::SeqCst);
        });
        s.post(ev(2));
        assert_eq!(n.load(Ordering::SeqCst), 1);
        assert_eq!(s.len(), 2);
    }

    #[test]
    fn post_never_blocks_under_contention() {
        let s = Arc::new(EventSink::new(8));
        let hs: Vec<_> = (0..4)
            .map(|t| {
                let s = Arc::clone(&s);
                std::thread::spawn(move || {
                    for i in 0..1000 {
                        s.post(ev(t * 1000 + i));
                    }
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        let mut n = 0;
        s.drain(|_| n += 1);
        assert_eq!(n as u64 + s.dropped(), 4000);
    }

    #[test]
    fn event_classification() {
        assert_eq!(rel(1).conn(), Some(ConnId(0)));
        assert_eq!(HostEvent::AppState { foreground: true }.conn(), None);
        assert!(HostEvent::ServerDisconnected { conn: ConnId(1) }.is_lifecycle());
        assert!(HostEvent::AppState { foreground: true }.is_extension_only());
        assert!(!rel(1).is_extension_only());
        assert!(ev(1).is_droppable());
        assert!(!rel(1).is_droppable());
        assert!(!HostEvent::ReceiveData {
            conn: ConnId(0),
            sender: 1,
            data: Arc::from(&b"x"[..]),
            data_id: Arc::from("id"),
        }
        .is_droppable());
    }
}
