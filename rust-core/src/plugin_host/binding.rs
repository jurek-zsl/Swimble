//! Multi-connection binding policy (plan §1.4). Pure logic, no I/O.
//!
//! Mumble has one connection; Swimble has one per window. Each plugin owns a
//! [`Binding`] that decides which connection lifecycle callbacks it receives
//! and which connection ids its API calls may use.
//!
//! **`BoundConnection`** (default, all stock plugins):
//! * The plugin sees exactly one connection. Before `mumble_init`,
//!   [`Binding::bind_before_init`] binds to the focused synchronized connection,
//!   else the first synchronized one, so `getActiveServerConnection` is right
//!   inside init.
//! * While unbound, the first connection that connects is bound (so the plugin
//!   receives that connection's complete initial-sync callbacks).
//! * Losing the bound connection yields `Disconnected(old)`, then a rebind to
//!   the focused synchronized connection (else the first synchronized, else the
//!   first connected) with synthetic `Connected(new)` (+ `Replay(new)` and
//!   `Synchronized(new)` if it already synced). `Replay` makes the manager
//!   synthesize `onChannelAdded` for every channel, then `onUserAdded` and
//!   `onChannelEntered(prev = -1)` for every user, from the connection's
//!   snapshot, so a plugin attaching to an already-synced connection sees the
//!   same world as after a real Mumble connect.
//! * Other connection ids are invisible ([`Binding::admits`] is false → API
//!   code returns `MUMBLE_EC_CONNECTION_NOT_FOUND`).
//! * Optional follow-focus and explicit [`Binding::bind_to`] ("Use ‹plugin› in
//!   this window") rebind with the same synthetic sequence.
//! * [`Binding::set_policy`] switches policy at runtime and returns the
//!   deliveries that make the plugin's view consistent with the new policy.
//!
//! **`AllConnections`** (extension plugins granted `SWIMBLE_CAP_MULTI_CONNECTION`):
//! every lifecycle event passes through 1:1; the "bound" connection (used for
//! `getActiveServerConnection` and audio hooks) is the focused one, else the
//! first live one.

use super::connections::ConnId;

/// Which connections a plugin sees.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingPolicy {
    #[default]
    BoundConnection,
    AllConnections,
}

/// Snapshot of the world the binding decides against.
#[derive(Clone, Copy, Debug)]
pub struct WorldView<'a> {
    /// Connection of the focused window, if any.
    pub focused: Option<ConnId>,
    /// Live connections `(id, synchronized)` in registration order.
    pub conns: &'a [(ConnId, bool)],
}

impl WorldView<'_> {
    fn is_synced(&self, c: ConnId) -> bool {
        self.conns.iter().any(|&(id, s)| id == c && s)
    }

    fn is_live(&self, c: ConnId) -> bool {
        self.conns.iter().any(|&(id, _)| id == c)
    }

    /// Focused synced connection, else first synced, else (if `allow_unsynced`)
    /// the first live one; never `exclude`.
    fn pick(&self, exclude: Option<ConnId>, allow_unsynced: bool) -> Option<ConnId> {
        let ok = |c: ConnId| Some(c) != exclude;
        if let Some(f) = self.focused.filter(|&f| ok(f) && self.is_synced(f)) {
            return Some(f);
        }
        if let Some(&(c, _)) = self.conns.iter().find(|&&(c, s)| s && ok(c)) {
            return Some(c);
        }
        if allow_unsynced {
            return self.conns.iter().map(|&(c, _)| c).find(|&c| ok(c));
        }
        None
    }
}

/// Lifecycle input to the state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lifecycle {
    Connected(ConnId),
    Synchronized(ConnId),
    Disconnected(ConnId),
    FocusChanged(Option<ConnId>),
}

/// Callback the plugin must receive, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    Connected(ConnId),
    /// Replay the connection's current channels and users (synthetic
    /// `onChannelAdded` / `onUserAdded` / `onChannelEntered`); always directly
    /// before a synthetic `Synchronized`.
    Replay(ConnId),
    Synchronized(ConnId),
    Disconnected(ConnId),
}

/// Per-plugin binding state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub policy: BindingPolicy,
    /// Rebind to the focused synchronized connection on focus changes.
    pub follow_focus: bool,
    bound: Option<ConnId>,
}

impl Binding {
    pub fn new(policy: BindingPolicy) -> Self {
        Self {
            policy,
            follow_focus: false,
            bound: None,
        }
    }

    /// The bound connection (`BoundConnection`) or `None`.
    pub fn bound(&self) -> Option<ConnId> {
        self.bound
    }

    /// Bind before `mumble_init` (no callbacks are delivered for it: inside
    /// init the plugin queries state itself). Returns the chosen connection.
    pub fn bind_before_init(&mut self, world: &WorldView<'_>) -> Option<ConnId> {
        if self.policy == BindingPolicy::AllConnections {
            self.bound = None;
            return self.active_connection(world);
        }
        self.bound = world.pick(None, false);
        self.bound
    }

    /// Whether events/API calls for `conn` are visible to the plugin.
    pub fn admits(&self, conn: ConnId) -> bool {
        match self.policy {
            BindingPolicy::AllConnections => true,
            BindingPolicy::BoundConnection => self.bound == Some(conn),
        }
    }

    /// What `getActiveServerConnection` returns.
    pub fn active_connection(&self, world: &WorldView<'_>) -> Option<ConnId> {
        match self.policy {
            BindingPolicy::BoundConnection => self.bound,
            BindingPolicy::AllConnections => world
                .focused
                .filter(|&f| world.is_live(f))
                .or_else(|| world.conns.first().map(|&(c, _)| c)),
        }
    }

    /// Feed one lifecycle event. `world` must already reflect it (a
    /// disconnected connection is no longer in `world.conns`).
    pub fn on_lifecycle(&mut self, ev: Lifecycle, world: &WorldView<'_>) -> Vec<Delivery> {
        if self.policy == BindingPolicy::AllConnections {
            return match ev {
                Lifecycle::Connected(c) => vec![Delivery::Connected(c)],
                Lifecycle::Synchronized(c) => vec![Delivery::Synchronized(c)],
                Lifecycle::Disconnected(c) => vec![Delivery::Disconnected(c)],
                Lifecycle::FocusChanged(_) => vec![],
            };
        }
        match (ev, self.bound) {
            (Lifecycle::Connected(c), None) => {
                self.bound = Some(c);
                vec![Delivery::Connected(c)]
            }
            (Lifecycle::Synchronized(c), None) => {
                // A plugin enabled between connect and sync binds here; the
                // initial state was filtered while unbound, so replay it.
                self.bound = Some(c);
                vec![
                    Delivery::Connected(c),
                    Delivery::Replay(c),
                    Delivery::Synchronized(c),
                ]
            }
            (Lifecycle::Synchronized(c), Some(b)) if c == b => vec![Delivery::Synchronized(c)],
            (Lifecycle::Disconnected(c), Some(b)) if c == b => {
                self.bound = None;
                let mut out = vec![Delivery::Disconnected(c)];
                if let Some(next) = world.pick(Some(c), true) {
                    out.extend(self.attach(next, world));
                }
                out
            }
            (Lifecycle::FocusChanged(Some(f)), Some(b))
                if self.follow_focus && f != b && world.is_synced(f) =>
            {
                self.rebind(f, world)
            }
            (Lifecycle::FocusChanged(Some(f)), None) if world.is_synced(f) => self.attach(f, world),
            _ => vec![],
        }
    }

    /// Explicit rebind ("Use ‹plugin› in this window"). No-op if already
    /// bound there or if `conn` is not live.
    pub fn bind_to(&mut self, conn: ConnId, world: &WorldView<'_>) -> Vec<Delivery> {
        if self.policy == BindingPolicy::AllConnections
            || self.bound == Some(conn)
            || !world.is_live(conn)
        {
            return vec![];
        }
        self.rebind(conn, world)
    }

    /// Change policy and follow-focus at runtime. Returns the deliveries that
    /// reconcile the plugin's view:
    /// * `AllConnections` → `BoundConnection`: bind to the focused synced
    ///   connection (else first synced, else first live) and deliver
    ///   `Disconnected` for every other live connection.
    /// * `BoundConnection` → `AllConnections`: deliver `Connected` (+ `Replay`
    ///   and `Synchronized` when synced) for every live connection other than
    ///   the previously bound one.
    /// * Same policy with follow-focus newly on: rebind to the focused synced
    ///   connection if it differs from the bound one.
    pub fn set_policy(
        &mut self,
        policy: BindingPolicy,
        follow_focus: bool,
        world: &WorldView<'_>,
    ) -> Vec<Delivery> {
        let was_following = self.follow_focus;
        self.follow_focus = follow_focus;
        let mut out = Vec::new();
        match (self.policy, policy) {
            (BindingPolicy::AllConnections, BindingPolicy::BoundConnection) => {
                self.policy = policy;
                self.bound = world.pick(None, true);
                for &(c, _) in world.conns {
                    if Some(c) != self.bound {
                        out.push(Delivery::Disconnected(c));
                    }
                }
            }
            (BindingPolicy::BoundConnection, BindingPolicy::AllConnections) => {
                self.policy = policy;
                let prev = self.bound.take();
                for &(c, synced) in world.conns {
                    if Some(c) == prev {
                        continue;
                    }
                    out.push(Delivery::Connected(c));
                    if synced {
                        out.push(Delivery::Replay(c));
                        out.push(Delivery::Synchronized(c));
                    }
                }
            }
            (BindingPolicy::BoundConnection, BindingPolicy::BoundConnection)
                if follow_focus && !was_following =>
            {
                if let Some(f) = world.focused.filter(|&f| world.is_synced(f)) {
                    if self.bound != Some(f) {
                        out = self.rebind(f, world);
                    }
                }
            }
            _ => {}
        }
        out
    }

    fn rebind(&mut self, to: ConnId, world: &WorldView<'_>) -> Vec<Delivery> {
        let mut out = Vec::new();
        if let Some(old) = self.bound.take() {
            out.push(Delivery::Disconnected(old));
        }
        out.extend(self.attach(to, world));
        out
    }

    fn attach(&mut self, to: ConnId, world: &WorldView<'_>) -> Vec<Delivery> {
        self.bound = Some(to);
        let mut out = vec![Delivery::Connected(to)];
        if world.is_synced(to) {
            out.push(Delivery::Replay(to));
            out.push(Delivery::Synchronized(to));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Delivery as D;
    use Lifecycle as L;

    const A: ConnId = ConnId(0);
    const B: ConnId = ConnId(1);
    const C: ConnId = ConnId(2);

    fn w(focused: Option<ConnId>, conns: &[(ConnId, bool)]) -> WorldView<'_> {
        WorldView { focused, conns }
    }

    #[test]
    fn bind_before_init_prefers_focused_synced() {
        let conns = [(A, true), (B, true), (C, false)];
        let mut b = Binding::new(BindingPolicy::BoundConnection);
        assert_eq!(b.bind_before_init(&w(Some(B), &conns)), Some(B));
        assert_eq!(b.bind_before_init(&w(Some(C), &conns)), Some(A));
        assert_eq!(b.bind_before_init(&w(None, &[(C, false)])), None);
    }

    #[test]
    fn first_connection_binds_and_others_are_hidden() {
        let mut b = Binding::new(BindingPolicy::BoundConnection);
        assert_eq!(
            b.on_lifecycle(L::Connected(A), &w(None, &[(A, false)])),
            vec![D::Connected(A)]
        );
        let conns = [(A, false), (B, false)];
        assert_eq!(b.on_lifecycle(L::Connected(B), &w(None, &conns)), vec![]);
        assert_eq!(
            b.on_lifecycle(L::Synchronized(B), &w(None, &[(A, false), (B, true)])),
            vec![]
        );
        assert_eq!(
            b.on_lifecycle(L::Synchronized(A), &w(None, &[(A, true), (B, true)])),
            vec![D::Synchronized(A)]
        );
        assert!(b.admits(A));
        assert!(!b.admits(B));
    }

    #[test]
    fn rebind_on_loss_produces_synthetic_sequence() {
        let mut b = Binding::new(BindingPolicy::BoundConnection);
        b.bind_before_init(&w(Some(A), &[(A, true), (B, true), (C, true)]));
        // A drops; C is focused and synced.
        let after = [(B, true), (C, true)];
        assert_eq!(
            b.on_lifecycle(L::Disconnected(A), &w(Some(C), &after)),
            vec![
                D::Disconnected(A),
                D::Connected(C),
                D::Replay(C),
                D::Synchronized(C)
            ]
        );
        assert_eq!(b.bound(), Some(C));
    }

    #[test]
    fn rebind_falls_back_to_unsynced_connection() {
        let mut b = Binding::new(BindingPolicy::BoundConnection);
        b.bind_before_init(&w(None, &[(A, true)]));
        let after = [(B, false)];
        assert_eq!(
            b.on_lifecycle(L::Disconnected(A), &w(None, &after)),
            vec![D::Disconnected(A), D::Connected(B)]
        );
        assert_eq!(
            b.on_lifecycle(L::Synchronized(B), &w(None, &[(B, true)])),
            vec![D::Synchronized(B)]
        );
    }

    #[test]
    fn loss_with_nothing_left_unbinds() {
        let mut b = Binding::new(BindingPolicy::BoundConnection);
        b.bind_before_init(&w(None, &[(A, true)]));
        assert_eq!(
            b.on_lifecycle(L::Disconnected(A), &w(None, &[])),
            vec![D::Disconnected(A)]
        );
        assert_eq!(b.bound(), None);
        // The next connection to come up binds again.
        assert_eq!(
            b.on_lifecycle(L::Connected(B), &w(None, &[(B, false)])),
            vec![D::Connected(B)]
        );
    }

    #[test]
    fn disconnect_of_other_connection_is_ignored() {
        let mut b = Binding::new(BindingPolicy::BoundConnection);
        b.bind_before_init(&w(None, &[(A, true), (B, true)]));
        assert_eq!(
            b.on_lifecycle(L::Disconnected(B), &w(None, &[(A, true)])),
            vec![]
        );
        assert_eq!(b.bound(), Some(A));
    }

    #[test]
    fn follow_focus_is_opt_in() {
        let conns = [(A, true), (B, true)];
        let mut b = Binding::new(BindingPolicy::BoundConnection);
        b.bind_before_init(&w(Some(A), &conns));
        assert_eq!(
            b.on_lifecycle(L::FocusChanged(Some(B)), &w(Some(B), &conns)),
            vec![]
        );
        b.follow_focus = true;
        assert_eq!(
            b.on_lifecycle(L::FocusChanged(Some(B)), &w(Some(B), &conns)),
            vec![
                D::Disconnected(A),
                D::Connected(B),
                D::Replay(B),
                D::Synchronized(B)
            ]
        );
        // Focusing an unsynced window does not rebind.
        let conns2 = [(A, true), (B, true), (C, false)];
        assert_eq!(
            b.on_lifecycle(L::FocusChanged(Some(C)), &w(Some(C), &conns2)),
            vec![]
        );
    }

    #[test]
    fn explicit_bind_to() {
        let conns = [(A, true), (B, false)];
        let mut b = Binding::new(BindingPolicy::BoundConnection);
        b.bind_before_init(&w(None, &conns));
        assert_eq!(b.bind_to(A, &w(None, &conns)), vec![]);
        assert_eq!(b.bind_to(C, &w(None, &conns)), vec![]);
        assert_eq!(
            b.bind_to(B, &w(None, &conns)),
            vec![D::Disconnected(A), D::Connected(B)]
        );
    }

    #[test]
    fn unbound_plugin_binds_at_sync_or_focus() {
        let mut b = Binding::new(BindingPolicy::BoundConnection);
        assert_eq!(
            b.on_lifecycle(L::Synchronized(B), &w(None, &[(B, true)])),
            vec![D::Connected(B), D::Replay(B), D::Synchronized(B)]
        );
        let mut b2 = Binding::new(BindingPolicy::BoundConnection);
        assert_eq!(
            b2.on_lifecycle(L::FocusChanged(Some(A)), &w(Some(A), &[(A, true)])),
            vec![D::Connected(A), D::Replay(A), D::Synchronized(A)]
        );
    }

    #[test]
    fn set_policy_reconciles_view() {
        let conns = [(A, true), (B, false), (C, true)];
        let mut b = Binding::new(BindingPolicy::AllConnections);
        // All → Bound: bind to focused synced C, the others disappear.
        assert_eq!(
            b.set_policy(BindingPolicy::BoundConnection, false, &w(Some(C), &conns)),
            vec![D::Disconnected(A), D::Disconnected(B)]
        );
        assert_eq!(b.bound(), Some(C));
        assert!(b.admits(C) && !b.admits(A));
        // Bound → All: the other connections appear (synced ones replayed).
        assert_eq!(
            b.set_policy(BindingPolicy::AllConnections, false, &w(Some(C), &conns)),
            vec![
                D::Connected(A),
                D::Replay(A),
                D::Synchronized(A),
                D::Connected(B)
            ]
        );
        assert_eq!(b.bound(), None);
        assert!(b.admits(A) && b.admits(B));
        // Turning follow-focus on rebinds to the focused synced connection.
        let mut b = Binding::new(BindingPolicy::BoundConnection);
        b.bind_before_init(&w(None, &conns));
        assert_eq!(b.bound(), Some(A));
        assert_eq!(
            b.set_policy(BindingPolicy::BoundConnection, true, &w(Some(C), &conns)),
            vec![
                D::Disconnected(A),
                D::Connected(C),
                D::Replay(C),
                D::Synchronized(C)
            ]
        );
        assert_eq!(
            b.set_policy(BindingPolicy::BoundConnection, true, &w(Some(A), &conns)),
            vec![]
        );
    }

    #[test]
    fn all_connections_passes_through() {
        let mut b = Binding::new(BindingPolicy::AllConnections);
        let conns = [(A, true), (B, true)];
        assert_eq!(
            b.on_lifecycle(L::Connected(B), &w(None, &conns)),
            vec![D::Connected(B)]
        );
        assert_eq!(
            b.on_lifecycle(L::Disconnected(A), &w(None, &conns[1..])),
            vec![D::Disconnected(A)]
        );
        assert!(b.admits(A) && b.admits(B));
        assert_eq!(b.active_connection(&w(Some(B), &conns)), Some(B));
        assert_eq!(b.active_connection(&w(None, &conns)), Some(A));
        assert_eq!(b.bind_to(B, &w(None, &conns)), vec![]);
    }
}
