//! Mumble audio hooks (`onAudioInput`, `onAudioSourceFetched`,
//! `onAudioOutputAboutToPlay`) (owner: positional/audio engineer).
//!
//! # Contract
//!
//! * Hooks run only for plugins with `MUMBLE_FEATURE_AUDIO` and
//!   [`LoadedPlugin::audio_hooks_enabled`](super::LoadedPlugin::audio_hooks_enabled),
//!   and only for audio of
//!   [`LoadedPlugin::audio_connection`](super::LoadedPlugin::audio_connection)
//!   (the bound connection; under `AllConnections` the focused/first one).
//!   Both are lock-free atomics; the manager republishes the connection and
//!   calls [`refresh`] after **every** binding change (lifecycle rebinds,
//!   follow-focus, `bind_to_connection`, policy/grant changes) and after the
//!   audio-hook switch is toggled, so the hook list never goes stale.
//! * Calls are serialized per hook type, made from the audio worker thread
//!   *outside* the mixer lock (three-phase render: decode → hooks → mix), in
//!   plugin enable order; each plugin may modify the buffer in place and
//!   returns whether it did. `sampleCount` is the number of frames (samples
//!   per channel), as in Mumble.
//! * Budget: [`BUDGET_PER_FRAME`] per plugin per frame. A plugin's render
//!   cost is the sum of all its `onAudioSourceFetched` calls (one per
//!   speaking user) plus its `onAudioOutputAboutToPlay` call for a block,
//!   charged once per block by [`end_render_frame`]; its capture cost is one
//!   `onAudioInput` call per captured block. The two lanes count overruns
//!   separately (a fast hook of one lane cannot reset the other's streak).
//!   A plugin exceeding the budget [`OVERRUN_LIMIT`] times in a row on either
//!   lane is bypassed until re-enabled (documented deviation from Mumble).
//!   Re-enabling creates a new plugin id and with it a fresh budget.
//! * Shutdown: the manager calls [`quiesce`] right after a plugin enters
//!   `ShuttingDown` and before `mumble_shutdown`; it retires the plugin's
//!   targets (no new call starts) and waits for calls in flight, so no hook
//!   runs during or after `mumble_shutdown`.
//! * Single writer: the list is only built and stored on plugin-main;
//!   [`refresh`] from any other thread posts itself there.
//! * The hot path takes no allocation and no host lock: it reads an
//!   `ArcSwap` list of hook targets rebuilt by [`refresh`]; the only lock is
//!   the per-hook-type serialization mutex, which only audio workers take.

use super::connections::ConnId;
use super::dispatcher::{plugin_main, API_TIMEOUT};
use super::ids::PluginId;
use super::mumble_ffi::{
    Feature, MumbleOnAudioInputFn, MumbleOnAudioOutputAboutToPlayFn, MumbleOnAudioSourceFetchedFn,
};
use super::PluginState;
use arc_swap::ArcSwap;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// Time budget per plugin per audio frame.
pub const BUDGET_PER_FRAME: Duration = Duration::from_millis(2);
/// Consecutive overruns before a plugin is bypassed.
pub const OVERRUN_LIMIT: u32 = 50;

/// Accounting lane: capture (`onAudioInput`) or render (source + output).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lane {
    Capture = 0,
    Render = 1,
}

/// Budget bookkeeping of one plugin, kept across [`refresh`]es.
#[derive(Debug, Default)]
pub struct HookBudget {
    /// Consecutive over-budget frames per [`Lane`].
    consecutive: [AtomicU32; 2],
    /// Render time of the current block, charged by [`end_render_frame`].
    frame_ns: AtomicU64,
    /// Whether a render hook ran in the current block.
    frame_ran: AtomicBool,
    total_overruns: AtomicU64,
    bypassed: AtomicBool,
    /// Set by [`quiesce`]: the plugin is shutting down, never call it again.
    retired: AtomicBool,
}

impl HookBudget {
    /// Whether the plugin's hooks are skipped.
    pub fn bypassed(&self) -> bool {
        self.bypassed.load(Ordering::Acquire)
    }
    /// Whether the plugin was retired by [`quiesce`].
    pub fn retired(&self) -> bool {
        self.retired.load(Ordering::Acquire)
    }
    /// Over-budget frames since enable.
    pub fn total_overruns(&self) -> u64 {
        self.total_overruns.load(Ordering::Relaxed)
    }
    /// Account one frame on `lane` that took `took`; returns true when this
    /// frame tipped the plugin into bypass.
    fn account(&self, lane: Lane, took: Duration) -> bool {
        let streak = &self.consecutive[lane as usize];
        if took <= BUDGET_PER_FRAME {
            streak.store(0, Ordering::Relaxed);
            return false;
        }
        self.total_overruns.fetch_add(1, Ordering::Relaxed);
        let n = streak.fetch_add(1, Ordering::Relaxed) + 1;
        n >= OVERRUN_LIMIT && !self.bypassed.swap(true, Ordering::AcqRel)
    }
    /// Add one render-hook call to the current block.
    fn add_render(&self, took: Duration) {
        let ns = took.as_nanos().min(u64::MAX as u128) as u64;
        self.frame_ns.fetch_add(ns, Ordering::Relaxed);
        self.frame_ran.store(true, Ordering::Release);
    }
    /// Charge the current block, if any render hook ran; see [`Self::account`].
    fn end_frame(&self) -> bool {
        if !self.frame_ran.swap(false, Ordering::AcqRel) {
            return false;
        }
        let ns = self.frame_ns.swap(0, Ordering::Relaxed);
        self.account(Lane::Render, Duration::from_nanos(ns))
    }
}

/// One plugin's hooks, as seen by the audio thread.
#[derive(Clone)]
pub struct HookTarget {
    pub plugin: PluginId,
    /// Raw `audio_connection()` at refresh time (`ConnId::NONE` = none).
    pub conn: i32,
    pub input: Option<MumbleOnAudioInputFn>,
    pub source: Option<MumbleOnAudioSourceFetchedFn>,
    pub output: Option<MumbleOnAudioOutputAboutToPlayFn>,
    pub budget: Arc<HookBudget>,
}

impl HookTarget {
    fn admits(&self, conn: ConnId) -> bool {
        conn.raw() != ConnId::NONE
            && self.conn == conn.raw()
            && !self.budget.bypassed()
            && !self.budget.retired()
    }
}

fn targets() -> &'static ArcSwap<Vec<HookTarget>> {
    static T: OnceLock<ArcSwap<Vec<HookTarget>>> = OnceLock::new();
    T.get_or_init(|| ArcSwap::from_pointee(Vec::new()))
}

/// Serialization per hook type.
static INPUT_LOCK: Mutex<()> = Mutex::new(());
static SOURCE_LOCK: Mutex<()> = Mutex::new(());
static OUTPUT_LOCK: Mutex<()> = Mutex::new(());

fn report_bypass(plugin: PluginId) {
    // Rare (once per plugin); off the per-frame path.
    crate::log!(
        "[plugins] audio hooks of plugin {plugin:?} bypassed after {OVERRUN_LIMIT} consecutive frames over {BUDGET_PER_FRAME:?}"
    );
}

/// Timed call of one render hook; the time is charged at the end of the
/// block by [`end_render_frame`].
fn timed_render(t: &HookTarget, call: impl FnOnce() -> bool) -> bool {
    let start = Instant::now();
    let modified = call();
    t.budget.add_render(start.elapsed());
    modified
}

/// Charge each plugin hooked on `conn` for the render block that just ended
/// (all its `onAudioSourceFetched` calls plus its output call). Called once
/// per block by the mixer after the output hook. Lock- and allocation-free.
pub fn end_render_frame(conn: ConnId) {
    for t in targets().load().iter() {
        if t.conn == conn.raw() && t.budget.end_frame() {
            report_bypass(t.plugin);
        }
    }
}

/// Whether any hook of `kind` would run for `conn`.
/// Lock-free; lets callers skip copies and the unlocked phase.
pub fn has_hooks(conn: ConnId, kind: HookKind) -> bool {
    targets().load().iter().any(|t| {
        t.admits(conn)
            && match kind {
                HookKind::Input => t.input.is_some(),
                HookKind::SourceFetched => t.source.is_some(),
                HookKind::OutputAboutToPlay => t.output.is_some(),
            }
    })
}

/// The three Mumble audio hooks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookKind {
    Input,
    SourceFetched,
    OutputAboutToPlay,
}

fn frames_of(len: usize, channels: u16) -> u32 {
    (len / channels.max(1) as usize).min(u32::MAX as usize) as u32
}

/// Captured microphone PCM before encoding. Returns true if modified.
pub fn on_audio_input(
    conn: ConnId,
    pcm: &mut [i16],
    channels: u16,
    sample_rate: u32,
    is_speech: bool,
) -> bool {
    if pcm.is_empty() || channels == 0 {
        return false;
    }
    let list = targets().load();
    if !list.iter().any(|t| t.input.is_some() && t.admits(conn)) {
        return false;
    }
    let _serial = INPUT_LOCK.lock();
    let frames = frames_of(pcm.len(), channels);
    let mut modified = false;
    for t in list.iter() {
        let Some(f) = t.input else { continue };
        if !t.admits(conn) {
            continue;
        }
        let start = Instant::now();
        // SAFETY: plugin export; `pcm` holds `frames * channels` samples.
        modified |= unsafe { f(pcm.as_mut_ptr(), frames, channels, sample_rate, is_speech) };
        // One onAudioInput call per captured block = one capture frame.
        if t.budget.account(Lane::Capture, start.elapsed()) {
            report_bypass(t.plugin);
        }
    }
    modified
}

/// One remote user's decoded PCM before mixing. Returns true if modified.
pub fn on_audio_source_fetched(
    conn: ConnId,
    pcm: &mut [f32],
    channels: u16,
    sample_rate: u32,
    is_speech: bool,
    session: u32,
) -> bool {
    if pcm.is_empty() || channels == 0 {
        return false;
    }
    let list = targets().load();
    if !list.iter().any(|t| t.source.is_some() && t.admits(conn)) {
        return false;
    }
    let _serial = SOURCE_LOCK.lock();
    let frames = frames_of(pcm.len(), channels);
    let mut modified = false;
    for t in list.iter() {
        let Some(f) = t.source else { continue };
        if !t.admits(conn) {
            continue;
        }
        // SAFETY: plugin export; `pcm` holds `frames * channels` samples.
        modified |= timed_render(t, || unsafe {
            f(
                pcm.as_mut_ptr(),
                frames,
                channels,
                sample_rate,
                is_speech,
                session,
            )
        });
    }
    modified
}

/// The final mix before playback. Returns true if modified.
pub fn on_audio_output_about_to_play(
    conn: ConnId,
    pcm: &mut [f32],
    channels: u16,
    sample_rate: u32,
) -> bool {
    if pcm.is_empty() || channels == 0 {
        return false;
    }
    let list = targets().load();
    if !list.iter().any(|t| t.output.is_some() && t.admits(conn)) {
        return false;
    }
    let _serial = OUTPUT_LOCK.lock();
    let frames = frames_of(pcm.len(), channels);
    let mut modified = false;
    for t in list.iter() {
        let Some(f) = t.output else { continue };
        if !t.admits(conn) {
            continue;
        }
        // SAFETY: plugin export; `pcm` holds `frames * channels` samples.
        modified |= timed_render(t, || unsafe {
            f(pcm.as_mut_ptr(), frames, channels, sample_rate)
        });
    }
    modified
}

/// Budget state of `plugin`'s hooks, if it has any in the current list.
pub fn budget(plugin: PluginId) -> Option<Arc<HookBudget>> {
    targets()
        .load()
        .iter()
        .find(|t| t.plugin == plugin)
        .map(|t| Arc::clone(&t.budget))
}

/// How long [`quiesce`] waits for an in-flight hook call per hook type.
/// Longer than the API timeout, so a hook blocked on a plugin-main API call
/// (which plugin-main cannot serve while quiescing) times out and returns
/// first.
const QUIESCE_WAIT: Duration = Duration::from_millis(API_TIMEOUT.as_millis() as u64 + 400);

/// Stop all hook calls into `plugin` before its `mumble_shutdown`: retire
/// its targets (calls that have not started skip it, even from a snapshot
/// loaded earlier), drop it from the list, then take each serialization lock
/// once so calls already running drain. Call on plugin-main right after the
/// plugin entered `ShuttingDown`. Returns false if a hook was still running
/// after [`QUIESCE_WAIT`] (logged).
pub fn quiesce(plugin: PluginId) -> bool {
    let list = targets().load_full();
    if list.iter().any(|t| t.plugin == plugin) {
        for t in list.iter().filter(|t| t.plugin == plugin) {
            t.budget.retired.store(true, Ordering::Release);
        }
        let rest: Vec<HookTarget> = list
            .iter()
            .filter(|t| t.plugin != plugin)
            .cloned()
            .collect();
        targets().store(Arc::new(rest));
        crate::audio_io::wake_all_workers();
    }
    features_cache().lock().remove(&plugin);
    // Drain even when the plugin was not listed: a target dropped by an
    // earlier refresh is already retired, but a call into it may still be
    // running.
    let mut drained = true;
    for lock in [&INPUT_LOCK, &SOURCE_LOCK, &OUTPUT_LOCK] {
        match lock.try_lock_for(QUIESCE_WAIT) {
            Some(g) => drop(g),
            None => drained = false,
        }
    }
    if !drained {
        crate::log!(
            "[plugins] audio hook of plugin {plugin:?} still running after {QUIESCE_WAIT:?}; shutting it down anyway"
        );
    }
    drained
}

/// Rebuild the real-time hook list (an `ArcSwap` snapshot of
/// `(plugin, symbols, audio_connection)`) after enable/disable, binding
/// changes and switch toggles. Never called on the audio thread. The list is
/// built and stored on plugin-main only (single writer, so concurrent
/// refreshes cannot store a stale list); from any other thread this posts
/// itself there and returns. Budgets of plugins that stay in the list are
/// kept.
pub fn refresh() {
    if !plugin_main().is_current() {
        let _ = plugin_main().post(refresh);
        return;
    }
    let old = targets().load_full();
    let mut next = Vec::new();
    for p in super::manager().plugins() {
        if p.state() != PluginState::Active || !p.audio_hooks_enabled() {
            continue;
        }
        let s = &p.symbols;
        if s.on_audio_input.is_none()
            && s.on_audio_source_fetched.is_none()
            && s.on_audio_output_about_to_play.is_none()
        {
            continue;
        }
        // `getFeatures` is plugin code (we are on plugin-main); call it once
        // per plugin id.
        let cached = features_cache().lock().get(&p.id).copied();
        let features = match cached {
            Some(f) => f,
            None => {
                let f = p.symbols.features();
                features_cache().lock().insert(p.id, f);
                f
            }
        };
        if features & Feature::AUDIO == 0 {
            continue;
        }
        let conn = p.audio_connection().map_or(ConnId::NONE, ConnId::raw);
        let budget = old
            .iter()
            .find(|t| t.plugin == p.id && !t.budget.retired())
            .map(|t| Arc::clone(&t.budget))
            .unwrap_or_default();
        next.push(HookTarget {
            plugin: p.id,
            conn,
            input: s.on_audio_input,
            source: s.on_audio_source_fetched,
            output: s.on_audio_output_about_to_play,
            budget,
        });
    }
    // `plugins()` iterates in id order, which is enable order.
    // Targets that left the list are retired, so audio workers still holding
    // the previous snapshot skip them.
    for t in old.iter() {
        if !next.iter().any(|n| Arc::ptr_eq(&n.budget, &t.budget)) {
            t.budget.retired.store(true, Ordering::Release);
        }
    }
    targets().store(Arc::new(next));
    // Idle audio workers render again for new output hooks (and capture
    // closed-gate audio for new input hooks).
    crate::audio_io::wake_all_workers();
}

fn features_cache() -> &'static Mutex<HashMap<PluginId, u32>> {
    static C: OnceLock<Mutex<HashMap<PluginId, u32>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(test)]
pub(crate) fn install_for_test(list: Vec<HookTarget>) {
    targets().store(Arc::new(list));
    crate::audio_io::wake_all_workers();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::testing::fake_lock;
    use std::sync::atomic::AtomicUsize;

    static CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn negate_i16(p: *mut i16, n: u32, ch: u16, _r: u32, _s: bool) -> bool {
        CALLS.fetch_add(1, Ordering::SeqCst);
        for i in 0..(n as usize * ch as usize) {
            *p.add(i) = (*p.add(i)).saturating_neg();
        }
        true
    }
    unsafe extern "C" fn double_f32(
        p: *mut f32,
        n: u32,
        ch: u16,
        _r: u32,
        _s: bool,
        session: u32,
    ) -> bool {
        assert_eq!(session, 9);
        for i in 0..(n as usize * ch as usize) {
            *p.add(i) *= 2.0;
        }
        true
    }
    unsafe extern "C" fn untouched_out(_p: *mut f32, n: u32, ch: u16, r: u32) -> bool {
        assert_eq!((n, ch, r), (4, 2, 48000));
        false
    }
    unsafe extern "C" fn slow_out(_p: *mut f32, _n: u32, _ch: u16, _r: u32) -> bool {
        CALLS.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(3));
        false
    }
    unsafe extern "C" fn add_one(p: *mut f32, n: u32, ch: u16, _r: u32) -> bool {
        for i in 0..(n as usize * ch as usize) {
            *p.add(i) += 1.0;
        }
        true
    }

    fn target(id: u32, conn: i32) -> HookTarget {
        HookTarget {
            plugin: PluginId(id),
            conn,
            input: None,
            source: None,
            output: None,
            budget: Arc::default(),
        }
    }

    #[test]
    fn hooks_run_for_bound_connection_only() {
        let _g = fake_lock();
        let mut t = target(1, 3);
        t.input = Some(negate_i16);
        t.source = Some(double_f32);
        t.output = Some(untouched_out);
        install_for_test(vec![t]);
        let mut pcm = [1i16, -2, 3];
        assert!(!on_audio_input(ConnId(4), &mut pcm, 1, 48000, true));
        assert_eq!(pcm, [1, -2, 3]);
        assert!(on_audio_input(ConnId(3), &mut pcm, 1, 48000, true));
        assert_eq!(pcm, [-1, 2, -3]);
        let mut f = [0.5f32, 0.25];
        assert!(on_audio_source_fetched(
            ConnId(3),
            &mut f,
            1,
            48000,
            true,
            9
        ));
        assert_eq!(f, [1.0, 0.5]);
        let mut out = [0f32; 8];
        assert!(!on_audio_output_about_to_play(
            ConnId(3),
            &mut out,
            2,
            48000
        ));
        assert!(has_hooks(ConnId(3), HookKind::Input));
        assert!(!has_hooks(ConnId(4), HookKind::Input));
        assert!(!has_hooks(ConnId(ConnId::NONE), HookKind::Input));
        // Empty buffers and zero channels never reach the plugin.
        let before = CALLS.load(Ordering::SeqCst);
        assert!(!on_audio_input(ConnId(3), &mut [], 1, 48000, true));
        assert!(!on_audio_input(ConnId(3), &mut [1], 0, 48000, true));
        assert_eq!(CALLS.load(Ordering::SeqCst), before);
        install_for_test(vec![]);
    }

    #[test]
    fn hooks_chain_in_order_and_report_any_modification() {
        let _g = fake_lock();
        let mut a = target(1, 0);
        a.output = Some(untouched_out);
        let mut b = target(2, 0);
        b.output = Some(add_one);
        install_for_test(vec![a, b]);
        let mut out = [0f32; 8];
        assert!(on_audio_output_about_to_play(ConnId(0), &mut out, 2, 48000));
        assert_eq!(out, [1.0; 8]);
        install_for_test(vec![]);
    }

    #[test]
    fn overrunning_plugin_is_bypassed_after_limit() {
        let _g = fake_lock();
        let mut t = target(5, 0);
        t.output = Some(slow_out);
        let budget = Arc::clone(&t.budget);
        install_for_test(vec![t]);
        CALLS.store(0, Ordering::SeqCst);
        let mut out = [0f32; 2];
        for _ in 0..OVERRUN_LIMIT + 5 {
            on_audio_output_about_to_play(ConnId(0), &mut out, 2, 48000);
            end_render_frame(ConnId(0));
        }
        assert_eq!(CALLS.load(Ordering::SeqCst), OVERRUN_LIMIT as usize);
        assert!(budget.bypassed());
        assert_eq!(budget.total_overruns(), OVERRUN_LIMIT as u64);
        assert!(!has_hooks(ConnId(0), HookKind::OutputAboutToPlay));
        assert!(budget_of_test(5).unwrap().bypassed());
        install_for_test(vec![]);
    }

    fn budget_of_test(id: u32) -> Option<Arc<HookBudget>> {
        budget(PluginId(id))
    }

    #[test]
    fn budget_counts_consecutive_overruns_only() {
        let b = HookBudget::default();
        let r = Lane::Render;
        for _ in 0..OVERRUN_LIMIT - 1 {
            assert!(!b.account(r, Duration::from_millis(3)));
        }
        assert!(!b.account(r, Duration::from_micros(100)));
        for _ in 0..OVERRUN_LIMIT - 1 {
            assert!(!b.account(r, Duration::from_millis(3)));
        }
        assert!(!b.bypassed());
        assert!(b.account(r, Duration::from_millis(3)));
        assert!(b.bypassed());
        // Tipping over is reported once.
        assert!(!b.account(r, Duration::from_millis(3)));
        assert_eq!(b.total_overruns(), 2 * OVERRUN_LIMIT as u64);
    }

    #[test]
    fn fast_lane_does_not_reset_the_other_lanes_streak() {
        let b = HookBudget::default();
        for _ in 0..OVERRUN_LIMIT - 1 {
            assert!(!b.account(Lane::Render, Duration::from_millis(10)));
            // Fast onAudioInput between render blocks.
            assert!(!b.account(Lane::Capture, Duration::from_micros(50)));
        }
        assert!(b.account(Lane::Render, Duration::from_millis(10)));
        assert!(b.bypassed());
    }

    #[test]
    fn render_frame_sums_all_calls_and_charges_once() {
        let b = HookBudget::default();
        // No render hook ran: nothing charged, streak untouched.
        assert!(!b.end_frame());
        assert_eq!(b.total_overruns(), 0);
        // Ten users at 0.3 ms each = 3 ms in one frame: one overrun.
        for _ in 0..10 {
            b.add_render(Duration::from_micros(300));
        }
        assert!(!b.end_frame());
        assert_eq!(b.total_overruns(), 1);
        // Accumulator was reset: a cheap frame is within budget.
        b.add_render(Duration::from_micros(300));
        assert!(!b.end_frame());
        assert_eq!(b.total_overruns(), 1);
        assert_eq!(
            b.consecutive[Lane::Render as usize].load(Ordering::Relaxed),
            0
        );
    }

    static SRC_CALLS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn slowish_source(
        _p: *mut f32,
        _n: u32,
        _ch: u16,
        _r: u32,
        _s: bool,
        _u: u32,
    ) -> bool {
        SRC_CALLS.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(Duration::from_micros(500));
        false
    }

    #[test]
    fn per_user_source_cost_is_summed_per_frame() {
        let _g = fake_lock();
        let mut t = target(6, 0);
        t.source = Some(slowish_source);
        let budget = Arc::clone(&t.budget);
        install_for_test(vec![t]);
        let mut pcm = [0f32; 4];
        // 0.5 ms per user is within budget per call, but five users exceed it.
        for _ in 0..OVERRUN_LIMIT {
            for user in 0..5 {
                on_audio_source_fetched(ConnId(0), &mut pcm, 1, 48000, true, user);
            }
            end_render_frame(ConnId(0));
        }
        assert!(budget.bypassed());
        assert_eq!(budget.total_overruns(), OVERRUN_LIMIT as u64);
        // Another connection's end of frame charges nothing.
        end_render_frame(ConnId(1));
        install_for_test(vec![]);
    }

    static INPUT_FAST_CALLS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn fast_input(_p: *mut i16, _n: u32, _ch: u16, _r: u32, _s: bool) -> bool {
        INPUT_FAST_CALLS.fetch_add(1, Ordering::SeqCst);
        false
    }

    #[test]
    fn fast_input_hook_does_not_shield_a_slow_output_hook() {
        let _g = fake_lock();
        let mut t = target(7, 0);
        t.input = Some(fast_input);
        t.output = Some(slow_out);
        let budget = Arc::clone(&t.budget);
        install_for_test(vec![t]);
        let mut mic = [0i16; 4];
        let mut out = [0f32; 2];
        for _ in 0..OVERRUN_LIMIT {
            on_audio_input(ConnId(0), &mut mic, 1, 48000, true);
            on_audio_output_about_to_play(ConnId(0), &mut out, 2, 48000);
            end_render_frame(ConnId(0));
            on_audio_input(ConnId(0), &mut mic, 1, 48000, false);
        }
        assert!(budget.bypassed());
        install_for_test(vec![]);
    }

    static IN_HOOK: AtomicBool = AtomicBool::new(false);
    static HOOK_DONE: AtomicBool = AtomicBool::new(false);
    unsafe extern "C" fn blocking_out(_p: *mut f32, _n: u32, _ch: u16, _r: u32) -> bool {
        IN_HOOK.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(100));
        HOOK_DONE.store(true, Ordering::SeqCst);
        false
    }

    #[test]
    fn quiesce_retires_and_waits_for_calls_in_flight() {
        let _g = fake_lock();
        let mut t = target(8, 0);
        t.output = Some(blocking_out);
        let stale = Arc::new(vec![t.clone()]);
        install_for_test(vec![t.clone()]);
        let worker = std::thread::spawn(|| {
            let mut out = [0f32; 2];
            on_audio_output_about_to_play(ConnId(0), &mut out, 2, 48000);
        });
        while !IN_HOOK.load(Ordering::SeqCst) {
            std::thread::yield_now();
        }
        assert!(quiesce(PluginId(8)));
        // The call that was running has finished before quiesce returned.
        assert!(HOOK_DONE.load(Ordering::SeqCst));
        worker.join().unwrap();
        assert!(budget(PluginId(8)).is_none());
        assert!(t.budget.retired());
        // A worker still holding the old snapshot skips the retired target.
        IN_HOOK.store(false, Ordering::SeqCst);
        targets().store(stale);
        let mut out = [0f32; 2];
        assert!(!has_hooks(ConnId(0), HookKind::OutputAboutToPlay));
        on_audio_output_about_to_play(ConnId(0), &mut out, 2, 48000);
        assert!(!IN_HOOK.load(Ordering::SeqCst));
        // Unknown plugins: nothing to retire, still drains.
        assert!(quiesce(PluginId(12345)));
        install_for_test(vec![]);
    }

    #[test]
    fn refresh_off_plugin_main_defers_to_plugin_main() {
        let _g = fake_lock();
        let mut t = target(9, 0);
        t.output = Some(untouched_out);
        install_for_test(vec![t]);
        // Hold plugin-main so the posted refresh cannot run early.
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        plugin_main()
            .post(move || {
                let _ = rx.recv_timeout(Duration::from_secs(5));
            })
            .unwrap();
        // Off plugin-main nothing is stored synchronously...
        refresh();
        let b = budget(PluginId(9)).unwrap();
        assert!(!b.retired());
        tx.send(()).unwrap();
        // ...plugin-main rebuilds from the manager (which has no plugin 9)
        // and retires the dropped target.
        plugin_main().call_api(|| ()).unwrap();
        assert!(budget(PluginId(9)).is_none());
        assert!(b.retired());
    }

    #[test]
    fn frames_are_samples_per_channel() {
        assert_eq!(frames_of(960, 2), 480);
        assert_eq!(frames_of(5, 2), 2);
        assert_eq!(frames_of(5, 0), 5);
    }
}
