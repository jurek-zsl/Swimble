//! `swimble.audio` — Virtual audio sources mixed by the host.
//!
//! # Contract
//! * Needs `SWIMBLE_CAP_AUDIO_SOURCE` (+ `_AUDIO_TRANSMIT` for transmitted
//!   sources, else `SWIMBLE_DENIED`). `create_source` JSON:
//!   `{"label"?:string,"transmit"?:bool,"local"?:bool,"gain"?:0..=4}`;
//!   `local` defaults to `!transmit`; a source that is neither is
//!   `SWIMBLE_INVALID_ARG`. A transmitted source is tied to `conn` (`-1` =
//!   the plugin's active connection; it must be visible to the plugin, else
//!   `SWIMBLE_NOT_FOUND`). At most [`MAX_SOURCES_PER_PLUGIN`] sources
//!   (`SWIMBLE_BUSY`).
//! * Each destination (local playback, transmission) has its own lock-free
//!   SPSC ring ([`rtrb`], [`RING_MS`] ms at 48 kHz: stereo for playback,
//!   mono for transmission). `push` converts to 48 kHz (linear
//!   interpolation, state kept per source; mono → both channels, more than
//!   two channels → the first two) and returns `SWIMBLE_BUSY` without
//!   consuming anything when a ring cannot take all frames (also when two
//!   threads push to the same source at once), `SWIMBLE_TOO_LARGE` when the
//!   block could never fit. Non-finite samples become 0.
//! * The playback mixer calls [`mix_local`]; the capture/encode path calls
//!   [`mix_transmitted`] only for frames the transmission gate (PTT/VAD/mute)
//!   lets through, so plugin audio obeys it; for frames the gate holds back
//!   it calls [`discard_transmitted`], which drops the same amount of queued
//!   audio, so transmitted sources advance in real time and audio cut by the
//!   gate is lost like microphone audio rather than sent late. All three are
//!   real-time safe: the source list is read through `ArcSwap` (no lock, no
//!   allocation), ring consumers are taken with `try_lock` (never waits).
//!   With several playback mixers a local source is consumed by whichever
//!   mixes first.
//! * Per-source user volume and mute (Swift): [`set_source_volume`],
//!   [`set_source_muted`], listed by [`sources`]. Muted sources keep being
//!   drained (time advances, nothing is heard or sent). Revoking a grant
//!   silences the source the same way.
//! * [`destroy_all`] runs on detach.

use crate::plugin_host::connections::ConnId;
use crate::plugin_host::ext::abi::{
    swimble_status_t, HostPtr, SwimbleAudioV1, SwimbleStr, SWIMBLE_BUSY, SWIMBLE_CAP_AUDIO_SOURCE,
    SWIMBLE_CAP_AUDIO_TRANSMIT, SWIMBLE_DENIED, SWIMBLE_DETACHED, SWIMBLE_INVALID_ARG,
    SWIMBLE_NOT_FOUND, SWIMBLE_OK, SWIMBLE_SERVICE_AUDIO, SWIMBLE_SERVICE_AUDIO_VERSION,
    SWIMBLE_TOO_LARGE,
};
use crate::plugin_host::ext::{ffi_status_cap, struct_size_of, HostInstance};
use crate::plugin_host::ids::PluginId;
use crate::plugin_host::{manager, HostError};
use arc_swap::ArcSwap;
use parking_lot::Mutex;
use rtrb::{Consumer, Producer, RingBuffer};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

/// Service name.
pub const NAME: &str = SWIMBLE_SERVICE_AUDIO;
/// Offered version.
pub const VERSION: u32 = SWIMBLE_SERVICE_AUDIO_VERSION;

/// The host mixing rate.
pub const SAMPLE_RATE: u32 = 48_000;
/// Queue length per destination.
pub const RING_MS: usize = 500;
/// Frames per ring.
pub const RING_FRAMES: usize = SAMPLE_RATE as usize * RING_MS / 1000;
/// Sources per plugin before `create_source` reports `SWIMBLE_BUSY`.
pub const MAX_SOURCES_PER_PLUGIN: usize = 16;
/// Largest accepted plugin gain.
pub const MAX_GAIN: f32 = 4.0;
const MAX_CHANNELS: u32 = 32;
const MIN_RATE: u32 = 8_000;
const MAX_RATE: u32 = 384_000;
const MAX_JSON: usize = 4096;

static VTABLE: SwimbleAudioV1 = SwimbleAudioV1 {
    struct_size: struct_size_of::<SwimbleAudioV1>(),
    create_source: Some(create_source),
    push: Some(push),
    destroy_source: Some(destroy_source),
};

/// The service vtable.
pub fn vtable() -> Option<&'static SwimbleAudioV1> {
    Some(&VTABLE)
}

// ---------------------------------------------------------------------------
// Resampling
// ---------------------------------------------------------------------------

/// Linear-interpolation converter to 48 kHz stereo with state across pushes.
#[derive(Default)]
struct Resampler {
    rate: u32,
    /// Position of the next output frame in "previous frame + input" index
    /// space (0 = the previous block's last frame).
    pos: f64,
    prev: [f32; 2],
}

impl Resampler {
    /// Convert interleaved `pcm` (`channels` ≥ 1) at `rate` into stereo
    /// frames appended to `out`. Returns the state to commit on success.
    fn run(&self, pcm: &[f32], channels: usize, rate: u32, out: &mut Vec<f32>) -> Resampler {
        let frame = |i: usize| -> [f32; 2] {
            let f = &pcm[i * channels..(i + 1) * channels];
            let clean = |s: f32| if s.is_finite() { s } else { 0.0 };
            if channels == 1 {
                [clean(f[0]); 2]
            } else {
                [clean(f[0]), clean(f[1])]
            }
        };
        let n = pcm.len() / channels;
        out.clear();
        if rate == SAMPLE_RATE {
            for i in 0..n {
                out.extend_from_slice(&frame(i));
            }
            return Resampler {
                rate,
                pos: 0.0,
                prev: if n > 0 { frame(n - 1) } else { self.prev },
            };
        }
        let (mut pos, prev) = if self.rate == rate {
            (self.pos, self.prev)
        } else if n > 0 {
            // New stream/rate: start at the first frame.
            (1.0, frame(0))
        } else {
            (0.0, self.prev)
        };
        let step = f64::from(rate) / f64::from(SAMPLE_RATE);
        let at = |i: usize| if i == 0 { prev } else { frame(i - 1) };
        while pos < n as f64 {
            let i = pos.floor() as usize;
            let frac = (pos - i as f64) as f32;
            let (a, b) = (at(i), at(i + 1));
            out.push(a[0] + (b[0] - a[0]) * frac);
            out.push(a[1] + (b[1] - a[1]) * frac);
            pos += step;
        }
        Resampler {
            rate,
            pos: pos - n as f64,
            prev: if n > 0 { frame(n - 1) } else { prev },
        }
    }
}

// ---------------------------------------------------------------------------
// Sources
// ---------------------------------------------------------------------------

struct ProducerSide {
    local: Option<Producer<f32>>,
    transmit: Option<Producer<f32>>,
    resampler: Resampler,
    scratch: Vec<f32>,
}

struct Source {
    id: u64,
    plugin_id: PluginId,
    plugin_key: String,
    instance: &'static HostInstance,
    label: String,
    conn: Option<ConnId>,
    /// Whether the source plays locally (immutable; `local_rx` is `Some`).
    local: bool,
    plugin_gain: f32,
    /// User volume (f32 bits).
    volume: AtomicU32,
    muted: AtomicBool,
    destroyed: AtomicBool,
    producer: Mutex<ProducerSide>,
    local_rx: Mutex<Option<Consumer<f32>>>,
    transmit_rx: Mutex<Option<Consumer<f32>>>,
}

impl Source {
    fn is_local(&self) -> bool {
        self.local
    }

    fn is_transmitted(&self) -> bool {
        self.conn.is_some()
    }

    /// Effective gain, or `None` when the source must stay silent (muted,
    /// destroyed, detached, or the needed grant was revoked).
    fn gain(&self, caps: u64) -> Option<f32> {
        if self.destroyed.load(Ordering::Acquire)
            || self.muted.load(Ordering::Acquire)
            || self.instance.is_detached()
            || self.instance.granted_caps() & caps != caps
        {
            return None;
        }
        Some(self.plugin_gain * f32::from_bits(self.volume.load(Ordering::Acquire)))
    }
}

fn registry() -> &'static ArcSwap<Vec<Arc<Source>>> {
    static REG: OnceLock<ArcSwap<Vec<Arc<Source>>>> = OnceLock::new();
    REG.get_or_init(Default::default)
}

/// Removed sources, freed later off the audio threads (an audio thread may
/// still hold the previous list).
fn graveyard() -> &'static Mutex<Vec<Arc<Source>>> {
    static G: OnceLock<Mutex<Vec<Arc<Source>>>> = OnceLock::new();
    G.get_or_init(Default::default)
}

static NEXT_SOURCE: AtomicU64 = AtomicU64::new(1);

fn find(id: u64) -> Option<Arc<Source>> {
    registry()
        .load()
        .iter()
        .find(|s| s.id == id && !s.destroyed.load(Ordering::Acquire))
        .cloned()
}

fn remove(id: u64) -> Option<Arc<Source>> {
    let mut removed = None;
    registry().rcu(|list| {
        let mut next = Vec::clone(list);
        removed = next.iter().position(|s| s.id == id).map(|i| next.remove(i));
        Arc::new(next)
    });
    let s = removed?;
    s.destroyed.store(true, Ordering::Release);
    let mut g = graveyard().lock();
    g.retain(|s| Arc::strong_count(s) > 1);
    g.push(Arc::clone(&s));
    Some(s)
}

struct SourceConfig {
    label: String,
    transmit: bool,
    local: bool,
    gain: f32,
}

fn parse_config(json: SwimbleStr) -> Result<SourceConfig, swimble_status_t> {
    // SAFETY: SwimbleStr contract (borrowed for the call).
    let text = unsafe { json.as_str() }.ok_or(SWIMBLE_INVALID_ARG)?;
    if text.len() > MAX_JSON {
        return Err(SWIMBLE_TOO_LARGE);
    }
    let text = if text.trim().is_empty() { "{}" } else { text };
    let Ok(Value::Object(o)) = serde_json::from_str::<Value>(text) else {
        return Err(SWIMBLE_INVALID_ARG);
    };
    let flag = |k: &str| -> Result<Option<bool>, swimble_status_t> {
        match o.get(k) {
            None => Ok(None),
            Some(Value::Bool(b)) => Ok(Some(*b)),
            Some(_) => Err(SWIMBLE_INVALID_ARG),
        }
    };
    let transmit = flag("transmit")?.unwrap_or(false);
    let local = flag("local")?.unwrap_or(!transmit);
    let label = match o.get("label") {
        None => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(_) => return Err(SWIMBLE_INVALID_ARG),
    };
    let gain = match o.get("gain") {
        None => 1.0,
        Some(v) => match v.as_f64() {
            Some(g) if g.is_finite() && (0.0..=f64::from(MAX_GAIN)).contains(&g) => g as f32,
            _ => return Err(SWIMBLE_INVALID_ARG),
        },
    };
    if !transmit && !local {
        return Err(SWIMBLE_INVALID_ARG);
    }
    Ok(SourceConfig {
        label,
        transmit,
        local,
        gain,
    })
}

// ---------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------

unsafe extern "C" fn create_source(
    host: HostPtr,
    conn: i32,
    json: SwimbleStr,
    out_source: *mut u64,
) -> swimble_status_t {
    ffi_status_cap(host, SWIMBLE_CAP_AUDIO_SOURCE, |inst| {
        if out_source.is_null() {
            return SWIMBLE_INVALID_ARG;
        }
        let cfg = match parse_config(json) {
            Ok(c) => c,
            Err(e) => return e,
        };
        if cfg.transmit && inst.granted_caps() & SWIMBLE_CAP_AUDIO_TRANSMIT == 0 {
            return SWIMBLE_DENIED;
        }
        let conn = if cfg.transmit {
            let m = manager();
            let Some(plugin) = m.plugin(inst.plugin_id) else {
                return SWIMBLE_NOT_FOUND;
            };
            let raw = if conn == -1 {
                match plugin.active_connection(m) {
                    Some(c) => c.raw(),
                    None => return SWIMBLE_NOT_FOUND,
                }
            } else {
                conn
            };
            match m.resolve_connection(&plugin, raw) {
                Ok((id, _)) => Some(id),
                Err(e) => return e.to_swimble(),
            }
        } else {
            None
        };
        let count = registry()
            .load()
            .iter()
            .filter(|s| s.plugin_id == inst.plugin_id)
            .count();
        if count >= MAX_SOURCES_PER_PLUGIN {
            return SWIMBLE_BUSY;
        }
        let (local_tx, local_rx) = if cfg.local {
            let (p, c) = RingBuffer::new(RING_FRAMES * 2);
            (Some(p), Some(c))
        } else {
            (None, None)
        };
        let (tx_tx, tx_rx) = if cfg.transmit {
            let (p, c) = RingBuffer::new(RING_FRAMES);
            (Some(p), Some(c))
        } else {
            (None, None)
        };
        let id = NEXT_SOURCE.fetch_add(1, Ordering::Relaxed);
        let source = Arc::new(Source {
            id,
            plugin_id: inst.plugin_id,
            plugin_key: inst.plugin_key.clone(),
            instance: inst,
            label: cfg.label,
            conn,
            local: cfg.local,
            plugin_gain: cfg.gain,
            volume: AtomicU32::new(1.0f32.to_bits()),
            muted: AtomicBool::new(false),
            destroyed: AtomicBool::new(false),
            producer: Mutex::new(ProducerSide {
                local: local_tx,
                transmit: tx_tx,
                resampler: Resampler::default(),
                scratch: Vec::new(),
            }),
            local_rx: Mutex::new(local_rx),
            transmit_rx: Mutex::new(tx_rx),
        });
        // The count check above is advisory; registration re-checks that the
        // plugin is not being disabled (see `video::register_unless_closing`).
        let registered = super::video::register_unless_closing(inst, || {
            registry().rcu(|list| {
                let mut next = Vec::clone(list);
                next.push(Arc::clone(&source));
                Arc::new(next)
            });
        });
        if !registered {
            return SWIMBLE_DETACHED;
        }
        // An idle audio worker renders (local) or captures (transmitted)
        // again while the source exists.
        crate::audio_io::wake_all_workers();
        out_source.write(id);
        SWIMBLE_OK
    })
}

unsafe extern "C" fn push(
    host: HostPtr,
    source: u64,
    pcm: *const f32,
    frames: usize,
    channels: u32,
    sample_rate: u32,
) -> swimble_status_t {
    ffi_status_cap(host, SWIMBLE_CAP_AUDIO_SOURCE, |inst| {
        if channels == 0 || channels > MAX_CHANNELS || !(MIN_RATE..=MAX_RATE).contains(&sample_rate)
        {
            return SWIMBLE_INVALID_ARG;
        }
        let Some(samples) = frames.checked_mul(channels as usize) else {
            return SWIMBLE_TOO_LARGE;
        };
        if pcm.is_null() && samples != 0 {
            return SWIMBLE_INVALID_ARG;
        }
        let Some(s) = find(source).filter(|s| s.plugin_id == inst.plugin_id) else {
            return SWIMBLE_NOT_FOUND;
        };
        if s.is_transmitted() && inst.granted_caps() & SWIMBLE_CAP_AUDIO_TRANSMIT == 0 {
            return SWIMBLE_DENIED;
        }
        if samples == 0 {
            return SWIMBLE_OK;
        }
        // Upper bound of the converted length: reject blocks that never fit.
        let out_frames =
            (frames as u128 * u128::from(SAMPLE_RATE)).div_ceil(u128::from(sample_rate));
        if out_frames > RING_FRAMES as u128 {
            return SWIMBLE_TOO_LARGE;
        }
        let pcm = std::slice::from_raw_parts(pcm, samples);
        let Some(mut p) = s.producer.try_lock() else {
            return SWIMBLE_BUSY;
        };
        let p = &mut *p;
        let mut scratch = std::mem::take(&mut p.scratch);
        let next = p
            .resampler
            .run(pcm, channels as usize, sample_rate, &mut scratch);
        let n = scratch.len() / 2;
        let fits = p.local.as_ref().is_none_or(|r| r.slots() >= n * 2)
            && p.transmit.as_ref().is_none_or(|r| r.slots() >= n);
        if !fits {
            p.scratch = scratch;
            return SWIMBLE_BUSY;
        }
        if let Some(ring) = p.local.as_mut() {
            if let Ok(mut chunk) = ring.write_chunk(n * 2) {
                let (a, b) = chunk.as_mut_slices();
                let split = a.len();
                a.copy_from_slice(&scratch[..split]);
                b.copy_from_slice(&scratch[split..n * 2]);
                chunk.commit_all();
            }
        }
        if let Some(ring) = p.transmit.as_mut() {
            if let Ok(mut chunk) = ring.write_chunk(n) {
                let (a, b) = chunk.as_mut_slices();
                for (i, d) in a.iter_mut().chain(b.iter_mut()).enumerate() {
                    *d = 0.5 * (scratch[2 * i] + scratch[2 * i + 1]);
                }
                chunk.commit_all();
            }
        }
        p.resampler = next;
        p.scratch = scratch;
        SWIMBLE_OK
    })
}

unsafe extern "C" fn destroy_source(host: HostPtr, source: u64) -> swimble_status_t {
    ffi_status_cap(host, SWIMBLE_CAP_AUDIO_SOURCE, |inst| {
        if find(source).is_none_or(|s| s.plugin_id != inst.plugin_id) {
            return SWIMBLE_NOT_FOUND;
        }
        if remove(source).is_some() {
            SWIMBLE_OK
        } else {
            SWIMBLE_NOT_FOUND
        }
    })
}

// ---------------------------------------------------------------------------
// Real-time mixing
// ---------------------------------------------------------------------------

/// Drain up to `max` items of `ring`, calling `f(index, sample)` per item
/// unless `gain` is `None` (discard). Returns the number of items taken.
fn drain(ring: &mut Consumer<f32>, max: usize, mut f: impl FnMut(usize, f32)) -> usize {
    let n = ring.slots().min(max);
    if n == 0 {
        return 0;
    }
    if let Ok(chunk) = ring.read_chunk(n) {
        let (a, b) = chunk.as_slices();
        for (i, &v) in a.iter().chain(b.iter()).enumerate() {
            f(i, v);
        }
        chunk.commit_all();
    }
    n
}

/// Mix local-playback sources into `out` (48 kHz interleaved, `channels`
/// per frame; mono gets the L/R average, more than two channels get L/R in
/// the first two). Real-time safe.
pub fn mix_local(out: &mut [f32], channels: u32) {
    let ch = channels as usize;
    if ch == 0 {
        return;
    }
    let list = registry().load();
    for s in list.iter() {
        if !s.local {
            continue;
        }
        let Some(mut rx) = s.local_rx.try_lock() else {
            continue;
        };
        if let Some(ring) = rx.as_mut() {
            mix_local_ring(s, ring, out, ch);
        }
    }
}

fn mix_local_ring(s: &Source, ring: &mut Consumer<f32>, out: &mut [f32], ch: usize) {
    let frames = out.len() / ch;
    let gain = s.gain(SWIMBLE_CAP_AUDIO_SOURCE);
    let mut left = 0.0f32;
    drain(ring, frames * 2, |i, v| {
        let Some(g) = gain else { return };
        let f = i / 2;
        if i % 2 == 0 {
            left = v;
            if ch >= 2 {
                out[f * ch] += v * g;
            }
        } else if ch >= 2 {
            out[f * ch + 1] += v * g;
        } else {
            out[f] += 0.5 * (left + v) * g;
        }
    });
}

/// Whether any local-playback source exists (the audio worker keeps
/// rendering while one does). Real-time safe.
pub fn has_local_sources() -> bool {
    registry()
        .load()
        .iter()
        .any(|s| s.local && !s.destroyed.load(Ordering::Acquire))
}

/// Whether any transmitted source of `conn` exists (the capture path then
/// needs every block, including closed-gate ones, to discard its audio in
/// real time). Real-time safe.
pub fn has_transmitted(conn: ConnId) -> bool {
    registry()
        .load()
        .iter()
        .any(|s| s.conn == Some(conn) && !s.destroyed.load(Ordering::Acquire))
}

/// Mix transmitted sources for `conn` into the outgoing mono 48 kHz frame.
/// Call only for audio the transmission gate lets through. Returns true if
/// anything was mixed. Real-time safe.
pub fn mix_transmitted(conn: ConnId, out: &mut [f32]) -> bool {
    let mut mixed = false;
    let list = registry().load();
    for s in list.iter() {
        if s.conn != Some(conn) {
            continue;
        }
        let Some(mut rx) = s.transmit_rx.try_lock() else {
            continue;
        };
        let Some(ring) = rx.as_mut() else { continue };
        let gain = s.gain(SWIMBLE_CAP_AUDIO_SOURCE | SWIMBLE_CAP_AUDIO_TRANSMIT);
        let n = drain(ring, out.len(), |i, v| {
            if let Some(g) = gain {
                out[i] += v * g;
            }
        });
        mixed |= n > 0 && gain.is_some();
    }
    mixed
}

/// Drop up to `frames` queued transmit samples of every transmitted source
/// of `conn` without mixing them. The capture path calls this for frames the
/// transmission gate holds back (PTT released, VAD silent, muted), so
/// transmitted sources keep advancing in real time while the gate is closed
/// instead of piling up and being sent late. Real-time safe.
pub fn discard_transmitted(conn: ConnId, frames: usize) {
    let list = registry().load();
    for s in list.iter() {
        if s.conn != Some(conn) {
            continue;
        }
        let Some(mut rx) = s.transmit_rx.try_lock() else {
            continue;
        };
        if let Some(ring) = rx.as_mut() {
            let n = ring.slots().min(frames);
            if n > 0 {
                if let Ok(chunk) = ring.read_chunk(n) {
                    chunk.commit_all();
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Host-side hooks
// ---------------------------------------------------------------------------

/// Destroy every source of a plugin (detach).
pub fn destroy_all(instance: &HostInstance) {
    super::video::close_media(instance);
    let ids: Vec<u64> = registry()
        .load()
        .iter()
        .filter(|s| s.plugin_id == instance.plugin_id)
        .map(|s| s.id)
        .collect();
    for id in ids {
        remove(id);
    }
}

/// A source as listed for Swift's mixer UI.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceInfo {
    pub id: u64,
    pub plugin_key: String,
    pub label: String,
    pub local: bool,
    /// The connection a transmitted source is sent to.
    pub conn: Option<i32>,
    pub gain: f32,
    pub volume: f32,
    pub muted: bool,
}

/// Every live source (all plugins), ordered by id.
pub fn sources() -> Vec<SourceInfo> {
    registry()
        .load()
        .iter()
        .filter(|s| !s.destroyed.load(Ordering::Acquire))
        .map(|s| SourceInfo {
            id: s.id,
            plugin_key: s.plugin_key.clone(),
            label: s.label.clone(),
            local: s.is_local(),
            conn: s.conn.map(ConnId::raw),
            gain: s.plugin_gain,
            volume: f32::from_bits(s.volume.load(Ordering::Acquire)),
            muted: s.muted.load(Ordering::Acquire),
        })
        .collect()
}

fn user_source(plugin_key: &str, source: u64) -> Result<Arc<Source>, HostError> {
    find(source)
        .filter(|s| s.plugin_key == plugin_key)
        .ok_or_else(|| HostError::NotFound(format!("audio source {source}")))
}

/// User volume of a source (0.0..=4.0, 1.0 = unchanged).
pub fn set_source_volume(plugin_key: &str, source: u64, volume: f32) -> Result<(), HostError> {
    if !volume.is_finite() || !(0.0..=MAX_GAIN).contains(&volume) {
        return Err(HostError::InvalidArgument(format!("volume {volume}")));
    }
    user_source(plugin_key, source)?
        .volume
        .store(volume.to_bits(), Ordering::Release);
    Ok(())
}

/// User mute of a source.
pub fn set_source_muted(plugin_key: &str, source: u64, muted: bool) -> Result<(), HostError> {
    user_source(plugin_key, source)?
        .muted
        .store(muted, Ordering::Release);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::connections::HostConnection;
    use crate::plugin_host::dispatcher::plugin_main;
    use crate::plugin_host::ext::abi::*;
    use crate::plugin_host::ext::new_instance;
    use crate::plugin_host::testing::{self, fake_lock, FakeConnection};

    fn vt() -> &'static SwimbleAudioV1 {
        vtable().unwrap()
    }

    fn create(host: HostPtr, conn: i32, json: &str) -> (i32, u64) {
        let mut id = 0;
        let s =
            unsafe { (vt().create_source.unwrap())(host, conn, SwimbleStr::new(json), &mut id) };
        (s, id)
    }

    fn push_pcm(host: HostPtr, id: u64, pcm: &[f32], ch: u32, rate: u32) -> i32 {
        let frames = pcm.len() / (ch as usize).max(1);
        unsafe { (vt().push.unwrap())(host, id, pcm.as_ptr(), frames, ch, rate) }
    }

    /// Mix only source `id`. The test holds the source's consumer lock for
    /// its whole duration, so concurrently running playback mixers of other
    /// tests (`mix_local` uses `try_lock`) never drain it.
    struct Local<'a> {
        s: &'a Source,
        g: parking_lot::MutexGuard<'a, Option<Consumer<f32>>>,
    }
    impl<'a> Local<'a> {
        fn new(s: &'a Source) -> Self {
            Local {
                s,
                g: s.local_rx.lock(),
            }
        }
        fn ring(&mut self) -> &mut Consumer<f32> {
            self.g.as_mut().unwrap()
        }
        fn mix(&mut self, out: &mut [f32], ch: u32) {
            let s = self.s;
            mix_local_ring(s, self.g.as_mut().unwrap(), out, ch as usize);
        }
    }

    #[test]
    fn vtable_is_offered() {
        assert!(super::super::lookup(NAME, 1).is_some());
    }

    #[test]
    fn config_parsing() {
        let p = |j: &str| parse_config(SwimbleStr::new(j));
        let c = p("").unwrap();
        assert!(c.local && !c.transmit && c.gain == 1.0);
        let c = p(r#"{"label":"Board","transmit":true,"gain":0.5}"#).unwrap();
        assert!(!c.local && c.transmit && c.gain == 0.5 && c.label == "Board");
        assert!(p(r#"{"transmit":true,"local":true}"#).unwrap().local);
        for bad in [
            "[]",
            "x",
            r#"{"local":false}"#,
            r#"{"transmit":1}"#,
            r#"{"label":2}"#,
            r#"{"gain":-0.1}"#,
            r#"{"gain":5}"#,
            r#"{"gain":"loud"}"#,
        ] {
            assert_eq!(p(bad).err(), Some(SWIMBLE_INVALID_ARG), "{bad}");
        }
    }

    #[test]
    fn resampler_rates_and_layouts() {
        let r = Resampler::default();
        let mut out = vec![];
        // 48 kHz mono passes through, duplicated to stereo.
        let st = r.run(&[0.1, 0.2, f32::NAN], 1, 48_000, &mut out);
        assert_eq!(out, vec![0.1, 0.1, 0.2, 0.2, 0.0, 0.0]);
        assert_eq!(st.prev, [0.0, 0.0]);
        // 24 kHz doubles the frame count and interpolates.
        let st = Resampler::default().run(&[0.0, 1.0, 0.0, 1.0], 2, 24_000, &mut out);
        // Starts at the first frame, then halfway steps.
        assert_eq!(out.len() / 2, 2);
        let mut total = out.len() / 2;
        let st = st.run(&[0.0, 1.0, 1.0, 0.0], 2, 24_000, &mut out);
        total += out.len() / 2;
        let _ = st.run(&[1.0, 0.0, 1.0, 0.0], 2, 24_000, &mut out);
        total += out.len() / 2;
        // 6 input frames at 24 kHz ≈ 12 output frames (one frame latency).
        assert!((10..=12).contains(&total), "{total}");
        // 96 kHz halves; long-run ratio is exact.
        let mut st = Resampler::default();
        let mut total = 0;
        for _ in 0..100 {
            let block = vec![0.25f32; 960];
            st = st.run(&block, 1, 96_000, &mut out);
            total += out.len() / 2;
            assert!(out.iter().all(|&v| (v - 0.25).abs() < 1e-6));
        }
        assert!((47_999..=48_001).contains(&total), "{total}");
        // 44.1 kHz, 6 channels → first two channels.
        let mut st = Resampler::default();
        let mut total = 0;
        for _ in 0..10 {
            let block: Vec<f32> = (0..4410 * 6)
                .map(|i| if i % 6 == 1 { -0.5 } else { 0.5 })
                .collect();
            st = st.run(&block, 6, 44_100, &mut out);
            total += out.len() / 2;
            assert!(out
                .chunks(2)
                .all(|f| (f[0] - 0.5).abs() < 1e-6 && (f[1] + 0.5).abs() < 1e-6));
        }
        assert!((47_999..=48_001).contains(&total), "{total}");
    }

    #[test]
    fn errors_and_limits() {
        let nocap = new_instance(PluginId(9300), "audio-nocap", SWIMBLE_CAP_UI);
        assert_eq!(create(nocap.as_host_ptr(), -1, "{}").0, SWIMBLE_DENIED);
        let inst = new_instance(PluginId(9301), "audio-err", SWIMBLE_CAP_AUDIO_SOURCE);
        let host = inst.as_host_ptr();
        assert_eq!(create(host, -1, r#"{"transmit":true}"#).0, SWIMBLE_DENIED);
        assert_eq!(create(host, -1, "nope").0, SWIMBLE_INVALID_ARG);
        let s = unsafe {
            (vt().create_source.unwrap())(host, -1, SwimbleStr::new("{}"), std::ptr::null_mut())
        };
        assert_eq!(s, SWIMBLE_INVALID_ARG);
        let (s, id) = create(host, -1, r#"{"label":"L"}"#);
        assert_eq!(s, SWIMBLE_OK);
        let pcm = [0.0f32; 4];
        assert_eq!(push_pcm(host, id, &pcm, 0, 48_000), SWIMBLE_INVALID_ARG);
        assert_eq!(push_pcm(host, id, &pcm, 33, 48_000), SWIMBLE_INVALID_ARG);
        assert_eq!(push_pcm(host, id, &pcm, 1, 7_999), SWIMBLE_INVALID_ARG);
        assert_eq!(push_pcm(host, id, &pcm, 1, 400_000), SWIMBLE_INVALID_ARG);
        assert_eq!(
            unsafe { (vt().push.unwrap())(host, id, std::ptr::null(), 4, 1, 48_000) },
            SWIMBLE_INVALID_ARG
        );
        assert_eq!(
            unsafe { (vt().push.unwrap())(host, id, std::ptr::null(), 0, 1, 48_000) },
            SWIMBLE_OK
        );
        assert_eq!(
            push_pcm(host, id + 9_999, &pcm, 1, 48_000),
            SWIMBLE_NOT_FOUND
        );
        let huge = vec![0.0f32; RING_FRAMES + 1];
        assert_eq!(push_pcm(host, id, &huge, 1, 48_000), SWIMBLE_TOO_LARGE);
        let other = new_instance(PluginId(9302), "audio-err2", SWIMBLE_CAP_AUDIO_SOURCE);
        assert_eq!(
            push_pcm(other.as_host_ptr(), id, &pcm, 1, 48_000),
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(
            unsafe { (vt().destroy_source.unwrap())(other.as_host_ptr(), id) },
            SWIMBLE_NOT_FOUND
        );
        // Transmit needs a visible connection (this instance has no plugin).
        let tx = new_instance(
            PluginId(9303),
            "audio-tx",
            SWIMBLE_CAP_AUDIO_SOURCE | SWIMBLE_CAP_AUDIO_TRANSMIT,
        );
        assert_eq!(
            create(tx.as_host_ptr(), -1, r#"{"transmit":true}"#).0,
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(
            create(tx.as_host_ptr(), 5, r#"{"transmit":true}"#).0,
            SWIMBLE_NOT_FOUND
        );
        let mut ids = vec![id];
        for _ in 1..MAX_SOURCES_PER_PLUGIN {
            let (s, id) = create(host, -1, "{}");
            assert_eq!(s, SWIMBLE_OK);
            ids.push(id);
        }
        assert_eq!(create(host, -1, "{}").0, SWIMBLE_BUSY);
        assert_eq!(
            unsafe { (vt().destroy_source.unwrap())(host, id) },
            SWIMBLE_OK
        );
        assert_eq!(
            unsafe { (vt().destroy_source.unwrap())(host, id) },
            SWIMBLE_NOT_FOUND
        );
        assert_eq!(push_pcm(host, id, &pcm, 1, 48_000), SWIMBLE_NOT_FOUND);
        destroy_all(inst);
        assert!(sources().iter().all(|s| s.plugin_key != "audio-err"));
    }

    #[test]
    fn local_source_plays_with_gain_volume_and_mute() {
        let inst = new_instance(PluginId(9310), "audio-local", SWIMBLE_CAP_AUDIO_SOURCE);
        let host = inst.as_host_ptr();
        let (_, id) = create(host, -1, r#"{"label":"Tone","gain":0.5}"#);
        let info = sources().into_iter().find(|s| s.id == id).unwrap();
        assert_eq!(
            info,
            SourceInfo {
                id,
                plugin_key: "audio-local".into(),
                label: "Tone".into(),
                local: true,
                conn: None,
                gain: 0.5,
                volume: 1.0,
                muted: false,
            }
        );
        // Stereo 48 kHz: L=0.8, R=-0.4.
        let src = find(id).unwrap();
        let mut local = Local::new(&src);
        let block: Vec<f32> = (0..480).flat_map(|_| [0.8f32, -0.4]).collect();
        assert_eq!(push_pcm(host, id, &block, 2, 48_000), SWIMBLE_OK);
        let mut out = vec![0.1f32; 480 * 2];
        local.mix(&mut out, 2);
        assert!(out
            .chunks(2)
            .all(|f| (f[0] - 0.5).abs() < 1e-6 && (f[1] - (0.1 - 0.2)).abs() < 1e-6));
        // Mono output gets the average.
        assert_eq!(push_pcm(host, id, &block, 2, 48_000), SWIMBLE_OK);
        let mut mono = vec![0.0f32; 480];
        local.mix(&mut mono, 1);
        assert!(mono.iter().all(|&v| (v - 0.1).abs() < 1e-6), "{}", mono[0]);
        // Underrun: only what is queued is mixed.
        assert_eq!(push_pcm(host, id, &block[..20], 2, 48_000), SWIMBLE_OK);
        let mut out = vec![0.0f32; 40];
        local.mix(&mut out, 2);
        assert!((out[18] - 0.4).abs() < 1e-6 && out[20] == 0.0);
        // User volume and mute.
        set_source_volume("audio-local", id, 2.0).unwrap();
        assert!(set_source_volume("audio-local", id, f32::NAN).is_err());
        assert!(set_source_volume("audio-local", id, 9.0).is_err());
        assert!(set_source_volume("someone", id, 1.0).is_err());
        assert_eq!(push_pcm(host, id, &block, 2, 48_000), SWIMBLE_OK);
        let mut out = vec![0.0f32; 4];
        local.mix(&mut out, 2);
        assert!((out[0] - 0.8).abs() < 1e-6);
        set_source_muted("audio-local", id, true).unwrap();
        let mut out = vec![0.0f32; 960];
        local.mix(&mut out, 2);
        assert!(out.iter().all(|&v| v == 0.0));
        // Muted sources are still drained.
        assert_eq!(local.ring().slots(), 0);
        drop(local);
        drop(src);
        destroy_all(inst);
    }

    #[test]
    fn full_ring_is_busy_without_consuming() {
        let inst = new_instance(PluginId(9320), "audio-full", SWIMBLE_CAP_AUDIO_SOURCE);
        let host = inst.as_host_ptr();
        let (_, id) = create(host, -1, "{}");
        let src = find(id).unwrap();
        let mut local = Local::new(&src);
        let block = vec![0.5f32; 4800];
        for _ in 0..(RING_FRAMES / 4800) {
            assert_eq!(push_pcm(host, id, &block, 1, 48_000), SWIMBLE_OK);
        }
        assert_eq!(push_pcm(host, id, &block, 1, 48_000), SWIMBLE_BUSY);
        assert_eq!(push_pcm(host, id, &block[..1], 1, 48_000), SWIMBLE_BUSY);
        // Contention on the producer is BUSY too.
        let s = find(id).unwrap();
        {
            let _held = s.producer.lock();
            assert_eq!(push_pcm(host, id, &[], 1, 48_000), SWIMBLE_OK);
            assert_eq!(push_pcm(host, id, &block[..1], 1, 48_000), SWIMBLE_BUSY);
        }
        // Space frees up after mixing exactly what was taken.
        let mut out = vec![0.0f32; 4800 * 2];
        local.mix(&mut out, 2);
        assert_eq!(push_pcm(host, id, &block, 1, 48_000), SWIMBLE_OK);
        drop(s);
        drop(local);
        drop(src);
        destroy_all(inst);
    }

    #[test]
    fn transmitted_source_follows_connection_and_grants() {
        let _g = fake_lock();
        let m = manager();
        let fc = FakeConnection::new();
        fc.update(|s| s.synchronized = true);
        let dynconn: Arc<dyn HostConnection> = fc.clone();
        let cid = m.connections.register(&dynconn, 1);
        let key = "audio-tx-plugin";
        let caps = SWIMBLE_CAP_AUDIO_SOURCE | SWIMBLE_CAP_AUDIO_TRANSMIT;
        let plugin = m
            .activate(testing::fake_extension_activation(key, caps))
            .unwrap();
        if plugin.binding().bound() != Some(cid) {
            m.bind_to_connection(key, cid).unwrap();
        }
        plugin_main().call_api(|| ()).unwrap();
        let inst = plugin.attachment().unwrap().instance;
        let host = inst.as_host_ptr();
        assert_eq!(
            create(host, cid.raw() + 50, r#"{"transmit":true}"#).0,
            SWIMBLE_NOT_FOUND
        );
        let (s, id) = create(host, -1, r#"{"transmit":true,"label":"Board"}"#);
        assert_eq!(s, SWIMBLE_OK);
        let info = sources().into_iter().find(|s| s.id == id).unwrap();
        assert_eq!((info.conn, info.local), (Some(cid.raw()), false));
        // A 440 Hz tone at 44.1 kHz, stereo.
        let tone: Vec<f32> = (0..4410)
            .flat_map(|i| {
                let v = 0.5 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 44_100.0).sin();
                [v, v]
            })
            .collect();
        assert_eq!(push_pcm(host, id, &tone, 2, 44_100), SWIMBLE_OK);
        // Not on other connections, not into the local mix.
        let mut other = vec![0.0f32; 960];
        assert!(!mix_transmitted(ConnId(cid.raw() + 1000), &mut other));
        assert!(other.iter().all(|&v| v == 0.0));
        let mut frame = vec![0.0f32; 960];
        assert!(mix_transmitted(cid, &mut frame));
        let peak = frame.iter().fold(0.0f32, |a, &v| a.max(v.abs()));
        assert!((0.45..=0.501).contains(&peak), "peak {peak}");
        // Zero crossings ≈ 2 * 440 Hz * 20 ms.
        let crossings = frame
            .windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
            .count();
        assert!((16..=18).contains(&crossings), "{crossings}");
        // Revoking transmit silences and refuses pushes.
        m.set_grants(key, SWIMBLE_CAP_AUDIO_SOURCE).unwrap();
        plugin_main().call_api(|| ()).unwrap();
        let mut frame = vec![0.0f32; 960];
        assert!(!mix_transmitted(cid, &mut frame));
        assert!(frame.iter().all(|&v| v == 0.0));
        assert_eq!(push_pcm(host, id, &tone, 2, 44_100), SWIMBLE_DENIED);
        m.set_grants(key, caps).unwrap();
        plugin_main().call_api(|| ()).unwrap();
        // Mute.
        assert_eq!(push_pcm(host, id, &tone, 2, 44_100), SWIMBLE_OK);
        set_source_muted(key, id, true).unwrap();
        assert!(!mix_transmitted(cid, &mut frame));
        set_source_muted(key, id, false).unwrap();
        // Detach destroys the source.
        m.deactivate(plugin.id).unwrap();
        assert!(sources().iter().all(|s| s.plugin_key != key));
        assert!(!mix_transmitted(cid, &mut frame));
        m.connections.retire(cid);
    }

    /// Register a transmitted source for `conn` directly (no connection
    /// lookup), like `create_source` would.
    fn raw_transmitted(inst: &'static HostInstance, conn: ConnId) -> u64 {
        let (p, c) = RingBuffer::new(RING_FRAMES);
        let id = NEXT_SOURCE.fetch_add(1, Ordering::Relaxed);
        let source = Arc::new(Source {
            id,
            plugin_id: inst.plugin_id,
            plugin_key: inst.plugin_key.clone(),
            instance: inst,
            label: String::new(),
            conn: Some(conn),
            local: false,
            plugin_gain: 1.0,
            volume: AtomicU32::new(1.0f32.to_bits()),
            muted: AtomicBool::new(false),
            destroyed: AtomicBool::new(false),
            producer: Mutex::new(ProducerSide {
                local: None,
                transmit: Some(p),
                resampler: Resampler::default(),
                scratch: Vec::new(),
            }),
            local_rx: Mutex::new(None),
            transmit_rx: Mutex::new(Some(c)),
        });
        registry().rcu(|list| {
            let mut next = Vec::clone(list);
            next.push(Arc::clone(&source));
            Arc::new(next)
        });
        id
    }

    #[test]
    fn closed_gate_discards_instead_of_delaying() {
        let caps = SWIMBLE_CAP_AUDIO_SOURCE | SWIMBLE_CAP_AUDIO_TRANSMIT;
        let inst = new_instance(PluginId(9340), "audio-gate", caps);
        let host = inst.as_host_ptr();
        let conn = ConnId(912_340);
        let id = raw_transmitted(inst, conn);
        // 100 ms of 0.25 queued while the gate is open for nothing.
        assert_eq!(
            push_pcm(host, id, &vec![0.25f32; 4800], 1, 48_000),
            SWIMBLE_OK
        );
        // The gate is closed for 60 ms: the capture path discards per frame.
        for _ in 0..3 {
            discard_transmitted(conn, 960);
        }
        discard_transmitted(ConnId(912_341), 960); // other connections untouched
                                                   // Still 40 ms of the old clip left, which plays in real time.
        let mut frame = vec![0.0f32; 960];
        assert!(mix_transmitted(conn, &mut frame));
        assert!(frame.iter().all(|&v| (v - 0.25).abs() < 1e-6));
        // Gate closed long enough to drop the rest (and more: no underflow).
        for _ in 0..5 {
            discard_transmitted(conn, 960);
        }
        let mut frame = vec![0.0f32; 960];
        assert!(!mix_transmitted(conn, &mut frame));
        // After reopening only audio pushed after the reopen is sent.
        assert_eq!(
            push_pcm(host, id, &vec![0.75f32; 960], 1, 48_000),
            SWIMBLE_OK
        );
        let mut frame = vec![0.0f32; 960];
        assert!(mix_transmitted(conn, &mut frame));
        assert!(frame.iter().all(|&v| (v - 0.75).abs() < 1e-6));
        // A discard of 0 frames or with the consumer busy is a no-op.
        assert_eq!(
            push_pcm(host, id, &vec![0.5f32; 960], 1, 48_000),
            SWIMBLE_OK
        );
        discard_transmitted(conn, 0);
        {
            let src = find(id).unwrap();
            let _busy = src.transmit_rx.lock();
            discard_transmitted(conn, 960);
        }
        let mut frame = vec![0.0f32; 960];
        assert!(mix_transmitted(conn, &mut frame));
        assert!((frame[0] - 0.5).abs() < 1e-6);
        destroy_all(inst);
    }

    #[test]
    fn local_flag_is_stable_while_the_mixer_holds_the_consumer() {
        let caps = SWIMBLE_CAP_AUDIO_SOURCE | SWIMBLE_CAP_AUDIO_TRANSMIT;
        let inst = new_instance(PluginId(9350), "audio-flag", caps);
        let tx = raw_transmitted(inst, ConnId(912_350));
        let (s, lo) = create(inst.as_host_ptr(), -1, "{}");
        assert_eq!(s, SWIMBLE_OK);
        let a = find(tx).unwrap();
        let b = find(lo).unwrap();
        let _ga = a.local_rx.lock();
        let _gb = b.local_rx.lock();
        let list = sources();
        let get = |id| list.iter().find(|s| s.id == id).unwrap().local;
        assert!(!get(tx));
        assert!(get(lo));
        drop((_ga, _gb));
        destroy_all(inst);
    }

    #[test]
    fn no_sources_are_created_once_cleanup_began() {
        let inst = new_instance(PluginId(9360), "audio-closing", SWIMBLE_CAP_AUDIO_SOURCE);
        let host = inst.as_host_ptr();
        let (s, _) = create(host, -1, "{}");
        assert_eq!(s, SWIMBLE_OK);
        // The disable sequence ran destroy_all, but ext::detach has not yet
        // marked the instance detached: a racing create must not leak.
        destroy_all(inst);
        assert!(!inst.is_detached());
        let mut id = 77;
        let s = unsafe { (vt().create_source.unwrap())(host, -1, SwimbleStr::new("{}"), &mut id) };
        assert_eq!(s, SWIMBLE_DETACHED);
        assert_eq!(id, 77);
        assert!(sources().iter().all(|s| s.plugin_key != "audio-closing"));
    }
}
