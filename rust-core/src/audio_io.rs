//! CoreAudio boundary: bounded SPSC queues, with no codec, lock, allocation,
//! networking, or file I/O in the exported capture/playback functions.
//!
//! The worker is event-driven: it parks until a capture block arrives, the
//! playback ring runs low while it renders, the port is (de)activated, a
//! voice packet arrives while it is idle, or a setting/plugin change needs
//! it. With nothing to play (idle mixer, no recording, loopback,
//! diagnostics, render hooks or local plugin sources) it renders nothing and
//! the playback callback plays silence; steady closed-gate capture that no
//! one needs is metered in the callback and never reaches the worker.
use rubato::{
    audioadapter_buffers::direct::SequentialSlice, Async, FixedAsync, Resampler, Resizable,
    SincInterpolationParameters, SincInterpolationType, WindowFunction,
};
use std::{
    cell::UnsafeCell,
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        Arc, Mutex, OnceLock, Weak,
    },
};
const CAPACITY: usize = 8192;
/// Largest capture callback accepted (split into CAPACITY blocks): 1 s at 384 kHz.
const MAX_CAPTURE_FRAMES: usize = 384_000;
/// Header of one captured block; its `len` samples are in the sample ring.
pub struct Capture {
    pub len: u32,
    pub rate: u32,
    pub target: i32,
}
/// Capture queue: samples are committed before the header that describes them.
struct CaptureTx {
    samples: rtrb::Producer<f32>,
    blocks: rtrb::Producer<Capture>,
    /// The last block handed to the worker was open-gate (`target >= 0`):
    /// the next closed block is an edge and must reach the worker.
    last_open: bool,
    /// Remainder of `frames * 48000 / rate` for metered-only blocks.
    frame_remainder: u64,
}
struct CaptureRx {
    samples: rtrb::Consumer<f32>,
    blocks: rtrb::Consumer<Capture>,
}
impl CaptureRx {
    /// Pop the next block, replacing the contents of `out` with its samples.
    fn pop(&mut self, out: &mut Vec<f32>) -> Option<Capture> {
        let block = self.blocks.pop().ok()?;
        out.clear();
        // The producer commits the samples before pushing their header.
        if let Ok(chunk) = self.samples.read_chunk(block.len as usize) {
            let (a, b) = chunk.as_slices();
            out.extend_from_slice(a);
            out.extend_from_slice(b);
            chunk.commit_all();
        }
        Some(block)
    }
}
pub struct AudioPort {
    capture: UnsafeCell<CaptureTx>,
    input: Mutex<CaptureRx>,
    output: Mutex<rtrb::Producer<f32>>,
    playback: UnsafeCell<rtrb::Consumer<f32>>,
    capture_busy: AtomicBool,
    playback_busy: AtomicBool,
    pub active: AtomicBool,
    /// The worker's view of `active`: `(epoch << 1) | active`, updated in
    /// one atomic step by every `swimble_audio_active` call. The epoch lets
    /// the worker see a stop/start pair it was too slow to observe as
    /// inactive and still end the old run (incl. its transmission edge);
    /// one word means it never pairs a new flag with an old epoch (which
    /// would end the same run twice).
    active_state: AtomicU64,
    pub overruns: AtomicU64,
    pub underruns: AtomicU64,
    pub metrics: Mutex<crate::AudioMetrics>,
    pub diagnostics: AtomicBool,
    pub loopback: std::sync::atomic::AtomicU32,
    recorder: crate::recorder::RecorderSlot,
    speech: Mutex<Option<crate::speech_tap::SpeechTap>>,
    /// The worker thread (set once it runs), for [`AudioPort::wake`].
    worker: OnceLock<std::thread::Thread>,
    /// The worker is not rendering (nothing to play): the playback callback
    /// neither wakes it at low water nor counts underruns, and voice
    /// arrival wakes it.
    pub render_idle: AtomicBool,
    /// Published by the worker: closed-gate capture is needed (input hooks,
    /// transmitted plugin sources, local loopback, recording, diagnostics).
    /// Otherwise steady closed-gate blocks are only metered in the callback.
    capture_wanted: AtomicBool,
    /// Last mic level in dBFS (f32 bits) and 48 kHz mic frames processed,
    /// merged into `AudioMetrics` by `audio_metrics()`.
    pub mic_db_bits: AtomicU32,
    pub mic_frames: AtomicU64,
    /// Worker loop iterations (diagnostics/tests).
    pub(crate) worker_iterations: AtomicU64,
    /// The worker loop is running (tests).
    pub(crate) worker_running: AtomicBool,
}
// Each endpoint is used by exactly one hardware callback. Atomic try-guards
// reject accidental concurrent callbacks without waiting or aliasing UnsafeCell.
// Worker endpoints and recording lifetime are serialized independently.
unsafe impl Sync for AudioPort {}
impl AudioPort {
    pub fn new() -> Arc<Self> {
        // Sink-node capture delivers a block every I/O cycle (~3-10 ms);
        // 64 blocks keep roughly 100-600 ms of headroom for a stalled worker,
        // and 2^17 samples (~2.7 s at 48 kHz) hold their audio.
        let (bp, bc) = rtrb::RingBuffer::new(64);
        let (cp, cc) = rtrb::RingBuffer::new(1 << 19);
        let (sp, sc) = rtrb::RingBuffer::new(PLAYBACK_RING);
        Arc::new(Self {
            capture: UnsafeCell::new(CaptureTx {
                samples: cp,
                blocks: bp,
                last_open: false,
                frame_remainder: 0,
            }),
            input: Mutex::new(CaptureRx {
                samples: cc,
                blocks: bc,
            }),
            output: Mutex::new(sp),
            playback: UnsafeCell::new(sc),
            capture_busy: AtomicBool::new(false),
            playback_busy: AtomicBool::new(false),
            active: AtomicBool::new(false),
            active_state: AtomicU64::new(0),
            overruns: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
            metrics: Mutex::new(crate::AudioMetrics::default()),
            diagnostics: AtomicBool::new(false),
            loopback: std::sync::atomic::AtomicU32::new(0),
            recorder: Default::default(),
            speech: Mutex::new(None),
            worker: OnceLock::new(),
            render_idle: AtomicBool::new(true),
            // Until the worker publishes it, every block reaches the worker.
            capture_wanted: AtomicBool::new(true),
            mic_db_bits: AtomicU32::new((-100.0f32).to_bits()),
            mic_frames: AtomicU64::new(0),
            worker_iterations: AtomicU64::new(0),
            worker_running: AtomicBool::new(false),
        })
    }
    /// Wake the worker (if started). Real-time safe: `unpark` is an atomic
    /// swap, plus a semaphore signal only when the worker is parked.
    pub fn wake(&self) {
        if let Some(worker) = self.worker.get() {
            worker.unpark();
        }
    }
    /// Starts a new epoch carrying `active` (see `active_state`).
    fn bump_active_state(&self, active: bool) {
        let _ = self
            .active_state
            .try_update(Ordering::AcqRel, Ordering::Acquire, |s| {
                Some((((s >> 1).wrapping_add(1)) << 1) | active as u64)
            });
    }
    /// A voice packet was queued in the mixer. Call after releasing the
    /// mixer lock: the worker stores `render_idle` before its last idle
    /// check under that lock, so either it sees the packet or this sees
    /// `render_idle` and wakes it.
    pub fn voice_arrived(&self) {
        if self.render_idle.load(Ordering::SeqCst) {
            self.wake();
        }
    }
    /// Start recording to `path`; a recording in progress is completed first.
    /// `finished` runs once on the recorder thread.
    pub fn start_recording(
        &self,
        path: &str,
        options: &crate::RecordingOptions,
        own_name: &str,
        names: crate::recorder::Names,
        finished: Box<dyn FnOnce(crate::RecordingResult) + Send>,
    ) -> Result<(), String> {
        self.stop_recording();
        let recorder = crate::recorder::Recorder::start(path, options, own_name, names, finished)?;
        *self.recorder.lock() = Some(recorder);
        // Recording keeps the worker rendering and capturing.
        self.wake();
        Ok(())
    }
    pub fn set_speech_listener(&self, listener: Option<Box<dyn crate::SpeechListener>>) {
        *self.speech.lock().unwrap() = listener.map(crate::speech_tap::SpeechTap::new);
    }
    /// Complete the file (bounded wait, never holding the audio worker).
    pub fn stop_recording(&self) {
        let recorder = self.recorder.lock().take();
        if let Some(recorder) = recorder {
            recorder.stop();
        }
    }
}
/// # Safety
/// `handle` comes from `audio_port_handle`, is released once, and is not used again.
#[no_mangle]
pub unsafe extern "C" fn swimble_audio_release(handle: u64) {
    // Never unwind into CoreAudio/Swift.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if handle != 0 {
            drop(Arc::from_raw(handle as *const AudioPort));
        }
    }));
}
/// # Safety
/// `handle` comes from `audio_port_handle` and was not released. The audio engine is stopped when `active` is false.
#[no_mangle]
pub unsafe extern "C" fn swimble_audio_active(handle: u64, active: bool) {
    // Never unwind into CoreAudio/Swift.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(p) = (handle as *const AudioPort).as_ref() {
            p.active.store(active, Ordering::Release);
            p.bump_active_state(active);
            if !active {
                // Called only after the engine stops. Serialize with the producer
                // before draining old playback, so reconnect cannot replay a tail.
                let _producer = p.output.lock().unwrap_or_else(|e| e.into_inner());
                if !p.playback_busy.swap(true, Ordering::Acquire) {
                    while (&mut *p.playback.get()).pop().is_ok() {}
                    p.playback_busy.store(false, Ordering::Release);
                }
            }
            // The worker handles both edges.
            p.wake();
        }
    }));
}
/// # Safety
/// `handle` comes from `audio_port_handle` and was not released; `samples` points to `len` readable samples.
#[no_mangle]
pub unsafe extern "C" fn swimble_audio_capture(
    handle: u64,
    samples: *const f32,
    len: u32,
    rate: u32,
    gain: f32,
    target: i32,
) {
    // Never unwind into CoreAudio/Swift.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(p) = (handle as *const AudioPort).as_ref() else {
            return;
        };
        if !p.active.load(Ordering::Acquire)
            || samples.is_null()
            || len == 0
            || len as usize > MAX_CAPTURE_FRAMES
            || !(8000..=384000).contains(&rate)
            || !gain.is_finite()
        {
            return;
        }
        if p.capture_busy.swap(true, Ordering::Acquire) {
            p.overruns.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let input = std::slice::from_raw_parts(samples, len as usize);
        let tx = &mut *p.capture.get();
        let open = target >= 0;
        if !open && !tx.last_open && !p.capture_wanted.load(Ordering::Acquire) {
            // Steady closed gate that nothing needs: meter it here (level
            // and frame count, as the worker would) without waking the
            // worker. Edges still go to the worker below.
            let sum = input
                .iter()
                .map(|&sample| {
                    let v = if sample.is_finite() {
                        (sample * gain).clamp(-1.0, 1.0)
                    } else {
                        0.0
                    };
                    v * v
                })
                .sum::<f32>();
            let rms = (sum / input.len() as f32).sqrt();
            p.mic_db_bits
                .store((20.0 * rms.max(1e-5).log10()).to_bits(), Ordering::Relaxed);
            tx.frame_remainder += u64::from(len) * 48000;
            let frames = tx.frame_remainder / u64::from(rate);
            tx.frame_remainder %= u64::from(rate);
            p.mic_frames.fetch_add(frames, Ordering::Relaxed);
            p.capture_busy.store(false, Ordering::Release);
            return;
        }
        // Hardware buffers can exceed one block (taps deliver ~100 ms, so
        // 9600 frames at 96 kHz); split them instead of dropping them.
        let mut pushed = false;
        for part in input.chunks(CAPACITY) {
            // Check the header slot first: samples without a header would
            // desynchronize the queue.
            let chunk = if tx.blocks.is_full() {
                None
            } else {
                tx.samples.write_chunk_uninit(part.len()).ok()
            };
            let Some(chunk) = chunk else {
                p.overruns.fetch_add(1, Ordering::Relaxed);
                break;
            };
            chunk.fill_from_iter(part.iter().map(|&sample| {
                if sample.is_finite() {
                    (sample * gain).clamp(-1.0, 1.0)
                } else {
                    0.0
                }
            }));
            let _ = tx.blocks.push(Capture {
                len: part.len() as u32,
                rate,
                target,
            });
            pushed = true;
        }
        // An edge block lost to an overrun is retried with the next block.
        if pushed {
            tx.last_open = open;
        }
        p.capture_busy.store(false, Ordering::Release);
        if pushed {
            p.wake();
        }
    }));
}
/// # Safety
/// `handle` comes from `audio_port_handle` and was not released; `left` and `right` each point to `frames` writable samples.
#[no_mangle]
pub unsafe extern "C" fn swimble_audio_playback(
    handle: u64,
    left: *mut f32,
    right: *mut f32,
    frames: u32,
    gain: f32,
) {
    // Never unwind into CoreAudio/Swift.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if left.is_null() || right.is_null() || frames as usize > CAPACITY {
            return;
        }
        let Some(p) = (handle as *const AudioPort).as_ref() else {
            return;
        };
        if p.playback_busy.swap(true, Ordering::Acquire) {
            std::ptr::write_bytes(left, 0, frames as usize);
            std::ptr::write_bytes(right, 0, frames as usize);
            return;
        }
        let consumer = &mut *p.playback.get();
        // One read commit per callback instead of an atomic store per sample.
        let chunk = consumer.read_chunk(consumer.slots().min(frames as usize * 2));
        let (a, b) = chunk.as_ref().map_or((&[][..], &[][..]), |c| c.as_slices());
        let mut queued = a.iter().chain(b).copied();
        let mut missing = false;
        for i in 0..frames as usize {
            let l = queued.next().unwrap_or_else(|| {
                missing = true;
                0.0
            });
            let r = queued.next().unwrap_or(0.0);
            *left.add(i) = (l * gain).clamp(-1.0, 1.0);
            *right.add(i) = (r * gain).clamp(-1.0, 1.0);
        }
        if let Ok(chunk) = chunk {
            chunk.commit_all();
        }
        // While the worker is idle the silence is intended, not an underrun.
        let rendering = !p.render_idle.load(Ordering::Relaxed);
        if missing && rendering {
            p.underruns.fetch_add(1, Ordering::Relaxed);
        }
        // Low water (the worker's refill threshold): wake it to refill.
        let low = consumer.slots() <= LOW_WATER;
        p.playback_busy.store(false, Ordering::Release);
        if rendering && low {
            p.wake();
        }
    }));
}
/// Playback ring capacity in interleaved stereo samples (100 ms).
const PLAYBACK_RING: usize = 9600 * 2;
/// The worker refills the playback ring while it holds at most this many
/// samples (20 ms); the playback callback wakes it at this level.
const LOW_WATER: usize = 1920;

/// Ports with a running worker, for [`wake_all_workers`].
fn ports() -> &'static Mutex<Vec<Weak<AudioPort>>> {
    static PORTS: OnceLock<Mutex<Vec<Weak<AudioPort>>>> = OnceLock::new();
    PORTS.get_or_init(Default::default)
}

/// Wake every audio worker so it re-evaluates whether it must render or
/// capture (plugin audio hooks or sources changed, a connection id was
/// assigned). Not for real-time threads.
pub fn wake_all_workers() {
    let list = ports().lock().unwrap_or_else(|e| e.into_inner()).clone();
    for port in list.iter().filter_map(Weak::upgrade) {
        port.wake();
    }
}

/// Start the audio worker of `client` on its own `std::thread` (not a tokio
/// task: plugin audio hooks run on it, outside the mixer lock, and must never
/// stall the runtime). It exits once the client is dropped.
pub fn start_worker(client: Weak<crate::MumbleClient>) {
    if client.upgrade().is_none() {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("swimble-audio-worker".into())
        .spawn(move || worker_loop(client));
    if let Err(e) = spawned {
        crate::log!("[audio] worker thread failed to start: {e}");
    }
}

/// Converts mono blocks of up to CAPACITY samples to 48 kHz.
fn mic_resampler(rate: u32) -> Option<Async<f32>> {
    Async::new_sinc(
        48000.0 / rate as f64,
        1.0,
        &SincInterpolationParameters {
            sinc_len: 128,
            f_cutoff: Some(0.95),
            interpolation: SincInterpolationType::Linear,
            oversampling_factor: 128,
            window: WindowFunction::BlackmanHarris2,
        },
        CAPACITY,
        1,
        FixedAsync::Input,
    )
    .ok()
}

/// Replaces `out` with the converted `input`; leaves it empty on failure.
fn resample(converter: &mut Async<f32>, input: &[f32], out: &mut Vec<f32>) {
    out.clear();
    if converter.set_chunk_size(input.len()).is_err() {
        return;
    }
    let frames = converter.output_frames_next();
    out.resize(frames, 0.0);
    let done = match (
        SequentialSlice::new(input, 1, input.len()),
        SequentialSlice::new_mut(out, 1, frames),
    ) {
        (Ok(from), Ok(mut to)) => converter.process_into_buffer(&from, &mut to, None).is_ok(),
        _ => false,
    };
    if !done {
        out.clear();
    }
}

fn worker_loop(client: Weak<crate::MumbleClient>) {
    let port = match client.upgrade() {
        Some(c) => Arc::clone(&c.audio_port),
        None => return,
    };
    let _ = port.worker.set(std::thread::current());
    port.worker_running.store(true, Ordering::Release);
    {
        let mut list = ports().lock().unwrap_or_else(|e| e.into_inner());
        list.retain(|p| p.strong_count() > 0);
        list.push(Arc::downgrade(&port));
    }
    let port_weak = Arc::downgrade(&port);
    drop(port);
    let mut source_rate = 48000;
    let mut resampler: Option<Async<f32>> = None;
    // Reused buffers: no per-block allocation on the audio worker.
    let mut input = Vec::<f32>::with_capacity(CAPACITY);
    let mut converted = Vec::<f32>::with_capacity(CAPACITY * 8);
    let mut speaker = vec![0.0f32; 960];
    // Queue only permitted recording audio and explicitly enabled local
    // preview audio. Closed-gate mic samples must never reach the WAV.
    let mut mic = VecDeque::<[f32; 2]>::with_capacity(19200);
    let mut was_transmitting = false;
    let mut was_active = false;
    let mut seen_epoch = 0u64;
    let mut was_wanted = true;
    // Every wake (or spurious return of `park`) runs one pass; a wake that
    // arrives during a pass makes the next `park` return at once, so none
    // is lost.
    loop {
        let Some(client) = client.upgrade() else {
            break;
        };
        let port = &client.audio_port;
        port.worker_iterations.fetch_add(1, Ordering::Relaxed);
        // One load: the flag always matches its epoch.
        let state = port.active_state.load(Ordering::Acquire);
        let (epoch, active) = (state >> 1, state & 1 == 1);
        // A missed stop/start pair (epoch moved while still active) ends the
        // old run too: the app cleared its transmitting state on stop, so a
        // gate that is still open must be reported again as a new edge.
        let restarted = epoch != seen_epoch;
        seen_epoch = epoch;
        if !active || restarted {
            if was_active {
                // Deactivation edge (the engine stopped; no more capture).
                while port.input.lock().unwrap().pop(&mut input).is_some() {}
                mic.clear();
                if let Some(converter) = resampler.as_mut() {
                    converter.reset();
                }
                if was_transmitting {
                    // End the stream here: the next run's first closed
                    // block is no edge for this worker any more, so it
                    // would never send the terminator (or clear the
                    // priority-speaker state and the mixer's mic stream).
                    client.finish_mic_stream();
                    client.local_transmission_changed(false);
                }
                was_transmitting = false;
                port.metrics.lock().unwrap().transmitting = false;
                port.render_idle.store(true, Ordering::SeqCst);
            }
            was_active = false;
            if !active {
                drop(client);
                std::thread::park();
                continue;
            }
        }
        if !was_active {
            // Voice that arrived while nothing played is no longer live.
            client.audio_mixer.lock().unwrap().discard_incoming();
        }
        was_active = true;
        let conn = client
            .plugin_connection_id()
            .map(crate::plugin_host::connections::ConnId);
        let recording = port.recorder.is_recording();
        let diagnostics = port.diagnostics.load(Ordering::Relaxed);
        let local_preview = port.loopback.load(Ordering::Relaxed) == 1;
        // Closed-gate capture still has consumers: input hooks see it,
        // transmitted plugin sources are discarded in step with it, local
        // preview and recording keep their timeline, diagnostics show it.
        let wanted = recording
            || local_preview
            || diagnostics
            || conn.is_some_and(|c| {
                crate::plugin_host::audio_hooks::has_hooks(
                    c,
                    crate::plugin_host::audio_hooks::HookKind::Input,
                ) || crate::plugin_host::ext::services::audio::has_transmitted(c)
            });
        port.capture_wanted.store(wanted, Ordering::Release);
        if wanted && !was_wanted && !was_transmitting {
            // Closed-gate blocks were skipped: drop the stale filter history.
            if let Some(converter) = resampler.as_mut() {
                converter.reset();
            }
        }
        was_wanted = wanted;
        if !(recording || local_preview) {
            // Nobody consumes queued mic audio: never replay it later.
            mic.clear();
        }
        loop {
            let block = port.input.lock().unwrap().pop(&mut input);
            let Some(block) = block else { break };
            if source_rate != block.rate {
                source_rate = block.rate;
                resampler = if source_rate == 48000 {
                    None
                } else {
                    mic_resampler(source_rate)
                };
            }
            let transmitting = block.target >= 0;
            let closed_edge = was_transmitting && !transmitting;
            if transmitting != was_transmitting {
                // A closed-gate buffer can otherwise survive in the sinc
                // filter and leak into the next transmitted/recorded block.
                if let Some(converter) = resampler.as_mut() {
                    converter.reset();
                }
                // Own talking state / SWIMBLE_EV_TRANSMISSION for plugins.
                client.local_transmission_changed(transmitting);
            }
            was_transmitting = transmitting;
            if let Some(converter) = resampler.as_mut() {
                resample(converter, &input, &mut converted);
            } else {
                converted.clear();
                converted.extend_from_slice(&input);
            }
            // Plugin hooks and transmitted plugin sources, outside every
            // lock, before metering, recording and encoding.
            crate::audio_mixer::AudioMixer::process_capture(conn, &mut converted, transmitting);
            let loopback = port.loopback.load(Ordering::Relaxed);
            if recording || loopback == 1 {
                if mic.len() + converted.len() > 19200 {
                    mic.clear();
                }
                mic.extend(converted.iter().map(|&sample| {
                    [
                        if loopback == 1 { sample } else { 0.0 },
                        if transmitting { sample } else { 0.0 },
                    ]
                }));
            }
            let rms = (converted.iter().map(|x| x * x).sum::<f32>()
                / converted.len().max(1) as f32)
                .sqrt();
            port.mic_frames
                .fetch_add(converted.len() as u64, Ordering::Relaxed);
            port.mic_db_bits
                .store((20.0 * rms.max(1e-5).log10()).to_bits(), Ordering::Relaxed);
            let mut metrics = port.metrics.lock().unwrap();
            metrics.transmitting = transmitting;
            if port.diagnostics.load(Ordering::Relaxed) {
                metrics.mic_samples = converted.iter().rev().take(1024).copied().collect();
            }
            drop(metrics);
            let target = if loopback == 2 {
                31
            } else {
                block.target as u8
            };
            if transmitting {
                client.push_mic_pcm_slice(&converted, Some(target));
            } else if closed_edge {
                // Terminate the stream once, on the edge. Server loopback
                // obeys the same gate: an echoed closed-gate mic would
                // reenter the remote recording mix.
                client.finish_mic_stream();
            }
        }
        // Render only while something can be heard or observed: otherwise
        // the playback callback plays silence and nobody wakes this loop.
        let forced = recording
            || local_preview
            || diagnostics
            || crate::plugin_host::ext::services::audio::has_local_sources()
            || conn.is_some_and(|c| {
                use crate::plugin_host::audio_hooks::{has_hooks, HookKind};
                has_hooks(c, HookKind::SourceFetched) || has_hooks(c, HookKind::OutputAboutToPlay)
            });
        let mut live = forced || !client.mixer_is_idle();
        // Going idle: publish `render_idle` before the final idle check
        // under the mixer lock (see `AudioPort::voice_arrived`).
        if !live && !port.render_idle.swap(true, Ordering::SeqCst) && !client.mixer_is_idle() {
            live = true;
        }
        if live {
            // Hardware consumption sets the sample clock; scheduler jitter
            // never consumes/discards mixer data or extends the recording
            // timeline.
            for _ in 0..4 {
                if port.output.lock().unwrap().slots() < PLAYBACK_RING - LOW_WATER {
                    break;
                }
                let mut speakers = Vec::new();
                let captioning = port.speech.lock().unwrap().is_some();
                if captioning || port.recorder.wants_speakers() {
                    client.render_into(
                        480,
                        &mut speaker,
                        Some(&mut |user| speakers.push((user.session, user.recorded()))),
                    );
                } else {
                    client.render_into(480, &mut speaker, None);
                }
                if let Some(tap) = port.speech.lock().unwrap().as_mut() {
                    tap.push(&speakers);
                }
                let mut recorder = port.recorder.lock();
                if let Some(file) = recorder.as_mut() {
                    for (session, samples) in speakers {
                        file.push_speaker(session, samples);
                    }
                }
                for frame in speaker.as_chunks_mut::<2>().0 {
                    let [local, recorded] = mic.pop_front().unwrap_or([0.0; 2]);
                    if let Some(file) = recorder.as_mut() {
                        file.push(recorded, (frame[0] + frame[1]) * 0.5);
                    }
                    // Local monitor audio is for playback only, never the
                    // remote recording track (including while PTT is closed).
                    if port.loopback.load(Ordering::Relaxed) == 1 {
                        frame[0] += local;
                        frame[1] += local;
                    }
                }
                if let Some(file) = recorder.as_mut() {
                    file.commit();
                }
                drop(recorder);
                if port.diagnostics.load(Ordering::Relaxed) {
                    port.metrics
                        .lock()
                        .unwrap()
                        .speaker_samples
                        .clone_from(&speaker);
                }
                let mut producer = port.output.lock().unwrap();
                if port.active.load(Ordering::Acquire) {
                    if let Ok(chunk) = producer.write_chunk_uninit(speaker.len()) {
                        chunk.fill_from_iter(speaker.iter().copied());
                    }
                }
            }
            // After the first refill, so an idle-to-live transition never
            // counts the still-empty ring as an underrun.
            port.render_idle.store(false, Ordering::SeqCst);
        } else if let Some(tap) = port.speech.lock().unwrap().as_mut() {
            // Nobody talks anymore.
            tap.push(&[]);
        }
        drop(client);
        std::thread::park();
    }
    // `client` is gone; the port may outlive it (the Swift handle).
    if let Some(port) = port_weak.upgrade() {
        port.render_idle.store(true, Ordering::SeqCst);
        port.worker_running.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;
    use std::time::{Duration, Instant};

    struct Nop;
    impl MumbleEventHandler for Nop {
        fn on_server_event(&self, _: crate::ServerEvent) {}
        fn on_operation_finished(&self, _: crate::OperationResult) {}
        fn on_context_actions_updated(&self, _: Vec<crate::ContextActionInfo>) {}
        fn on_users_resolved(&self, _: Vec<crate::ResolvedUser>) {}
        fn on_recording_finished(&self, _: crate::RecordingResult) {}
        fn on_server_identity_challenge(&self, _: ServerIdentityChallenge) {}
        fn on_channel_acl_received(&self, _: ChannelAcl) {}
        fn on_connection_status_changed(&self, _: ConnectionStatus) {}
        fn on_channels_updated(&self, _: Vec<ChannelInfo>) {}
        fn on_users_updated(&self, _: Vec<UserInfo>) {}
        fn on_user_talking_changed(&self, _: u32, _: bool, _: TalkingState) {}
        fn on_chat_message(&self, _: ChatMessage) {}
        fn on_ping_updated(&self, _: f32, _: f32, _: bool) {}
        fn on_server_connection_info_updated(&self, _: ServerConnectionInfo) {}
        fn on_registered_users_updated(&self, _: Vec<RegisteredUser>) {}
        fn on_ban_list_updated(&self, _: Vec<BanEntryInfo>) {}
        fn on_user_stats_received(&self, _: UserStatsInfo) {}
        fn on_connection_error(&self, _: ConnectionErrorKind, _: String) {}
        fn on_command_failed(&self, _: String, _: String) {}
        fn on_user_texture_changed(&self, _: u32) {}
        fn on_user_comment_changed(&self, _: u32) {}
        fn on_channel_description_changed(&self, _: u32) {}
        fn on_local_transmission_changed(&self, _: bool) {}
    }

    fn wait_until(timeout: Duration, mut f: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        f()
    }

    /// A stand-in worker thread that counts its wakes.
    struct FakeWorker {
        wakes: Arc<AtomicU64>,
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }
    impl FakeWorker {
        fn attach(port: &AudioPort) -> Self {
            let wakes = Arc::new(AtomicU64::new(0));
            let stop = Arc::new(AtomicBool::new(false));
            let (w, s) = (Arc::clone(&wakes), Arc::clone(&stop));
            let thread = std::thread::spawn(move || {
                while !s.load(Ordering::SeqCst) {
                    std::thread::park();
                    w.fetch_add(1, Ordering::SeqCst);
                }
            });
            port.worker.set(thread.thread().clone()).unwrap();
            Self {
                wakes,
                stop,
                thread: Some(thread),
            }
        }
        /// Wakes so far, after letting pending ones land.
        fn count(&self) -> u64 {
            std::thread::sleep(Duration::from_millis(20));
            self.wakes.load(Ordering::SeqCst)
        }
    }
    impl Drop for FakeWorker {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            let t = self.thread.take().unwrap();
            t.thread().unpark();
            let _ = t.join();
        }
    }

    fn capture(port: &Arc<AudioPort>, samples: &[f32], rate: u32, target: i32) {
        let handle = Arc::as_ptr(port) as u64;
        unsafe {
            swimble_audio_capture(
                handle,
                samples.as_ptr(),
                samples.len() as u32,
                rate,
                1.0,
                target,
            )
        };
    }

    fn playback(port: &Arc<AudioPort>, frames: usize) -> Vec<f32> {
        let mut left = vec![1.0f32; frames];
        let mut right = vec![1.0f32; frames];
        let handle = Arc::as_ptr(port) as u64;
        unsafe {
            swimble_audio_playback(
                handle,
                left.as_mut_ptr(),
                right.as_mut_ptr(),
                frames as u32,
                1.0,
            )
        };
        left.extend(right);
        left
    }

    fn blocks_queued(port: &AudioPort) -> usize {
        let mut rx = port.input.lock().unwrap();
        let mut out = Vec::new();
        let mut n = 0;
        while rx.pop(&mut out).is_some() {
            n += 1;
        }
        n
    }

    /// (a) A capture push wakes the worker.
    #[test]
    fn capture_push_wakes_worker() {
        let port = AudioPort::new();
        port.active.store(true, Ordering::Release);
        let worker = FakeWorker::attach(&port);
        let before = worker.count();
        capture(&port, &[0.1; 480], 48000, 0);
        assert!(
            worker.count() > before,
            "an open-gate block must wake the worker"
        );
        assert_eq!(blocks_queued(&port), 1);
    }

    /// (b) Playback wakes the worker at low water only while it renders,
    /// and idle silence is not an underrun.
    #[test]
    fn playback_wakes_at_low_water_only_while_rendering() {
        let port = AudioPort::new();
        port.active.store(true, Ordering::Release);
        let worker = FakeWorker::attach(&port);
        assert!(port.render_idle.load(Ordering::SeqCst));
        let before = worker.count();
        assert!(playback(&port, 480).iter().all(|&s| s == 0.0));
        assert_eq!(worker.count(), before, "an idle worker is not woken");
        assert_eq!(port.underruns.load(Ordering::Relaxed), 0);

        port.render_idle.store(false, Ordering::SeqCst);
        // Above low water: no wake.
        {
            let mut producer = port.output.lock().unwrap();
            let chunk = producer.write_chunk_uninit(LOW_WATER + 960 + 2).unwrap();
            chunk.fill_from_iter(std::iter::repeat(0.25));
        }
        let before = worker.count();
        playback(&port, 480);
        assert_eq!(worker.count(), before, "above low water");
        assert_eq!(port.underruns.load(Ordering::Relaxed), 0);
        // Now at/below low water: wake.
        playback(&port, 480);
        assert!(
            worker.count() > before,
            "low water must wake a rendering worker"
        );
        // Running dry while rendering is an underrun.
        playback(&port, 4096);
        assert_eq!(port.underruns.load(Ordering::Relaxed), 1);
    }

    /// 0 dB is as loud as it gets: without a microphone the meter was full.
    #[test]
    fn no_sound_yet_is_silence() {
        let port = AudioPort::new();
        assert_eq!(
            f32::from_bits(port.mic_db_bits.load(Ordering::Relaxed)),
            -100.0
        );
    }

    /// (f) and the closed-gate short-circuit: steady closed-gate blocks are
    /// metered in the callback (frames keep growing) without waking the
    /// worker; the closing edge and wanted capture still reach it.
    #[test]
    fn closed_gate_capture_is_metered_without_waking() {
        let port = AudioPort::new();
        port.active.store(true, Ordering::Release);
        let worker = FakeWorker::attach(&port);
        port.capture_wanted.store(false, Ordering::Release);
        let before = worker.count();
        for _ in 0..10 {
            capture(&port, &[0.5; 441], 44100, -1);
        }
        assert_eq!(worker.count(), before, "steady closed gate must not wake");
        assert_eq!(blocks_queued(&port), 0);
        assert_eq!(port.mic_frames.load(Ordering::Relaxed), 4800);
        let db = f32::from_bits(port.mic_db_bits.load(Ordering::Relaxed));
        assert!((db - 20.0 * 0.5f32.log10()).abs() < 0.01, "{db}");

        // Open, then the closing edge: both reach the worker.
        capture(&port, &[0.1; 480], 48000, 2);
        capture(&port, &[0.1; 480], 48000, -1);
        assert_eq!(blocks_queued(&port), 2);
        let after_edge = worker.count();
        assert!(after_edge > before);
        // Steady closed again: short-circuited.
        capture(&port, &[0.0; 480], 48000, -1);
        assert_eq!(blocks_queued(&port), 0);
        assert_eq!(worker.count(), after_edge);
        let db = f32::from_bits(port.mic_db_bits.load(Ordering::Relaxed));
        assert_eq!(db, -100.0);
        // Wanted (hooks, recording, preview, ...): every block goes through.
        port.capture_wanted.store(true, Ordering::Release);
        capture(&port, &[0.0; 480], 48000, -1);
        assert_eq!(blocks_queued(&port), 1);
        assert!(worker.count() > after_edge);
    }

    /// (f) through the real worker: closed-gate frames keep counting in
    /// `audio_metrics()`, and the closing edge still clears `transmitting`.
    #[test]
    fn mic_frames_grow_while_gate_closed() {
        let client = MumbleClient::new(Box::new(Nop));
        let handle = Arc::clone(&client).audio_port_handle();
        let port = Arc::clone(&client.audio_port);
        unsafe { swimble_audio_active(handle, true) };
        assert!(wait_until(Duration::from_secs(2), || {
            !port.capture_wanted.load(Ordering::Acquire)
        }));
        capture(&port, &[0.2; 480], 48000, 0);
        assert!(wait_until(Duration::from_secs(2), || client
            .audio_metrics()
            .transmitting));
        capture(&port, &[0.2; 480], 48000, -1);
        assert!(wait_until(Duration::from_secs(2), || !client
            .audio_metrics()
            .transmitting));
        let before = client.audio_metrics().mic_frames_processed;
        assert!(before >= 960);
        for _ in 0..5 {
            capture(&port, &[0.2; 480], 48000, -1);
        }
        assert_eq!(client.audio_metrics().mic_frames_processed, before + 2400);
        unsafe {
            swimble_audio_active(handle, false);
            swimble_audio_release(handle);
        }
    }

    /// Run `f` until it holds; global plugin state of concurrently running
    /// tests (a local plugin source keeps every worker rendering) can make
    /// a single idle measurement fail.
    fn eventually(attempts: usize, mut f: impl FnMut() -> bool) -> bool {
        (0..attempts).any(|_| f())
    }

    /// (c) With an idle mixer the worker renders nothing, is not woken by
    /// playback or closed-gate capture, and counts no underruns.
    #[test]
    fn idle_worker_stays_parked_and_counts_no_underruns() {
        let client = MumbleClient::new(Box::new(Nop));
        let handle = Arc::clone(&client).audio_port_handle();
        let port = Arc::clone(&client.audio_port);
        unsafe { swimble_audio_active(handle, true) };
        assert!(wait_until(Duration::from_secs(2), || {
            port.worker_iterations.load(Ordering::Relaxed) > 0
                && !port.capture_wanted.load(Ordering::Acquire)
        }));
        let quiet = eventually(5, || {
            let start = port.worker_iterations.load(Ordering::Relaxed);
            let mut silent = true;
            // 300 ms of hardware I/O: the old 5 ms worker ran 60+ passes.
            for _ in 0..30 {
                capture(&port, &[0.3; 480], 48000, -1);
                silent &= playback(&port, 480).iter().all(|&s| s == 0.0);
                std::thread::sleep(Duration::from_millis(10));
            }
            let passes = port.worker_iterations.load(Ordering::Relaxed) - start;
            silent
                && passes <= 3
                && port.render_idle.load(Ordering::SeqCst)
                && port.output.lock().unwrap().slots() == PLAYBACK_RING
        });
        assert!(quiet, "an idle worker must stay parked");
        assert_eq!(client.audio_metrics().playback_underruns, 0);
        unsafe {
            swimble_audio_active(handle, false);
            swimble_audio_release(handle);
        }
    }

    /// (d) A voice packet arriving while the worker is idle is rendered
    /// promptly; the worker returns to idle once it played out.
    #[test]
    fn voice_while_idle_reaches_playback() {
        let client = MumbleClient::new(Box::new(Nop));
        let handle = Arc::clone(&client).audio_port_handle();
        let port = Arc::clone(&client.audio_port);
        unsafe { swimble_audio_active(handle, true) };
        assert!(wait_until(Duration::from_secs(2), || {
            port.worker_iterations.load(Ordering::Relaxed) > 0
        }));
        let mut encoder =
            opus::Encoder::new(48000, opus::Channels::Mono, opus::Application::Voip).unwrap();
        let tone: Vec<f32> = (0..960)
            .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 48000.0).sin() * 0.3)
            .collect();
        let mut buf = [0u8; 1024];
        for seq in 0..10u64 {
            let len = encoder.encode_float(&tone, &mut buf).unwrap();
            client.inject_voice_for_test(crate::voice_packet::ServerVoicePacket {
                volume_adjustment: 1.0,
                codec: 4,
                target: 0,
                session_id: 7,
                sequence: seq * 2,
                is_terminator: seq == 9,
                opus_payload: buf[..len].to_vec(),
                positional_data: None,
            });
        }
        // The wake alone refills the ring, before any playback callback.
        assert!(wait_until(Duration::from_millis(500), || {
            port.output.lock().unwrap().slots() < PLAYBACK_RING
        }));
        let start = Instant::now();
        let mut heard = None;
        while start.elapsed() < Duration::from_secs(2) {
            if playback(&port, 480).iter().any(|&s| s.abs() > 0.01) {
                heard = Some(start.elapsed());
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let heard = heard.expect("voice must reach playback");
        assert!(heard < Duration::from_millis(500), "{heard:?}");
        // Play it out: the worker goes idle again.
        let idle = wait_until(Duration::from_secs(3), || {
            playback(&port, 480);
            std::thread::sleep(Duration::from_millis(10));
            port.render_idle.load(Ordering::SeqCst)
        });
        assert!(idle || crate::plugin_host::ext::services::audio::has_local_sources());
        unsafe {
            swimble_audio_active(handle, false);
            swimble_audio_release(handle);
        }
    }

    /// Recording, local preview and diagnostics keep the worker rendering
    /// and capturing closed-gate audio (their setters wake it).
    #[test]
    fn observers_keep_the_worker_live() {
        let client = MumbleClient::new(Box::new(Nop));
        let handle = Arc::clone(&client).audio_port_handle();
        let port = Arc::clone(&client.audio_port);
        unsafe { swimble_audio_active(handle, true) };
        assert!(wait_until(Duration::from_secs(2), || {
            port.worker_iterations.load(Ordering::Relaxed) > 0
        }));
        for observer in 0..2 {
            if observer == 0 {
                client.set_loopback_mode(1);
            } else {
                client.set_audio_diagnostics(true);
            }
            assert!(wait_until(Duration::from_secs(2), || {
                port.capture_wanted.load(Ordering::Acquire)
                    && port.output.lock().unwrap().slots() < PLAYBACK_RING
            }));
            client.set_loopback_mode(0);
            client.set_audio_diagnostics(false);
            // Drain what was rendered, then the worker idles again.
            assert!(wait_until(Duration::from_secs(2), || {
                playback(&port, 480);
                !port.capture_wanted.load(Ordering::Acquire)
                    && port.render_idle.load(Ordering::SeqCst)
                    || crate::plugin_host::ext::services::audio::has_local_sources()
            }));
            while port.output.lock().unwrap().slots() < PLAYBACK_RING {
                playback(&port, 480);
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let options = crate::RecordingOptions {
            format: crate::RecordingFormat::Wav,
            separate_speakers: false,
        };
        port.start_recording(
            dir.path().join("r.wav").to_str().unwrap(),
            &options,
            "",
            Box::new(|_| None),
            Box::new(|_| {}),
        )
        .unwrap();
        assert!(wait_until(Duration::from_secs(2), || {
            port.capture_wanted.load(Ordering::Acquire)
                && port.output.lock().unwrap().slots() < PLAYBACK_RING
        }));
        port.stop_recording();
        unsafe {
            swimble_audio_active(handle, false);
            swimble_audio_release(handle);
        }
    }

    /// (h) Creating a local plugin source wakes an idle worker, which then
    /// renders (mixing the source) until it is destroyed.
    #[test]
    fn plugin_source_wakes_idle_worker() {
        use crate::plugin_host::ext::abi::*;
        use crate::plugin_host::ext::services::audio as plugin_audio;
        let client = MumbleClient::new(Box::new(Nop));
        let handle = Arc::clone(&client).audio_port_handle();
        let port = Arc::clone(&client.audio_port);
        unsafe { swimble_audio_active(handle, true) };
        assert!(wait_until(Duration::from_secs(2), || {
            port.worker_iterations.load(Ordering::Relaxed) > 0
        }));
        let inst = crate::plugin_host::ext::new_instance(
            crate::plugin_host::ids::PluginId(9395),
            "audio-wake",
            SWIMBLE_CAP_AUDIO_SOURCE,
        );
        let host = inst.as_host_ptr();
        let vt = plugin_audio::vtable().unwrap();
        let before = port.worker_iterations.load(Ordering::Relaxed);
        let mut id = 0;
        let status = unsafe {
            (vt.create_source.unwrap())(host, -1, SwimbleStr::new(r#"{"label":"t"}"#), &mut id)
        };
        assert_eq!(status, SWIMBLE_OK);
        assert!(wait_until(Duration::from_secs(2), || {
            port.worker_iterations.load(Ordering::Relaxed) > before
                && !port.render_idle.load(Ordering::SeqCst)
                && port.output.lock().unwrap().slots() < PLAYBACK_RING
        }));
        plugin_audio::destroy_all(inst);
        unsafe {
            swimble_audio_active(handle, false);
            swimble_audio_release(handle);
        }
    }

    /// (g) The parked worker exits when the client is dropped, even though
    /// the port (the Swift handle) outlives the client.
    #[test]
    fn worker_exits_when_client_dropped() {
        let client = MumbleClient::new(Box::new(Nop));
        let handle = Arc::clone(&client).audio_port_handle();
        let port = Arc::clone(&client.audio_port);
        assert!(wait_until(Duration::from_secs(2), || port
            .worker_running
            .load(Ordering::Acquire)));
        unsafe { swimble_audio_active(handle, true) };
        drop(client);
        assert!(
            wait_until(Duration::from_secs(2), || !port
                .worker_running
                .load(Ordering::Acquire)),
            "the worker must exit once the client is gone"
        );
        unsafe { swimble_audio_release(handle) };
    }

    /// Deactivation is handled once, on the edge.
    #[test]
    fn deactivation_clears_transmitting_once() {
        let client = MumbleClient::new(Box::new(Nop));
        let handle = Arc::clone(&client).audio_port_handle();
        let port = Arc::clone(&client.audio_port);
        unsafe { swimble_audio_active(handle, true) };
        capture(&port, &[0.2; 480], 48000, 0);
        assert!(wait_until(Duration::from_secs(2), || client
            .audio_metrics()
            .transmitting));
        // An outgoing stream is open (no connection needed for the mixer).
        client
            .audio_mixer
            .lock()
            .unwrap()
            .push_mic_pcm(&[0.2; 480], 0);
        assert!(client.audio_mixer.lock().unwrap().mic_active());
        let before = port.worker_iterations.load(Ordering::Relaxed);
        unsafe { swimble_audio_active(handle, false) };
        assert!(wait_until(Duration::from_secs(2), || !client
            .audio_metrics()
            .transmitting));
        assert!(port.worker_iterations.load(Ordering::Relaxed) > before);
        // The stream was terminated: a later run starts a fresh one.
        assert!(!client.audio_mixer.lock().unwrap().mic_active());
        unsafe { swimble_audio_release(handle) };
    }
    /// Records `on_local_transmission_changed` edges.
    #[derive(Default)]
    struct TxLog(Mutex<Vec<bool>>);
    impl MumbleEventHandler for Arc<TxLog> {
        fn on_server_event(&self, _: crate::ServerEvent) {}
        fn on_operation_finished(&self, _: crate::OperationResult) {}
        fn on_context_actions_updated(&self, _: Vec<crate::ContextActionInfo>) {}
        fn on_users_resolved(&self, _: Vec<crate::ResolvedUser>) {}
        fn on_recording_finished(&self, _: crate::RecordingResult) {}
        fn on_server_identity_challenge(&self, _: ServerIdentityChallenge) {}
        fn on_channel_acl_received(&self, _: ChannelAcl) {}
        fn on_connection_status_changed(&self, _: ConnectionStatus) {}
        fn on_channels_updated(&self, _: Vec<ChannelInfo>) {}
        fn on_users_updated(&self, _: Vec<UserInfo>) {}
        fn on_user_talking_changed(&self, _: u32, _: bool, _: TalkingState) {}
        fn on_chat_message(&self, _: ChatMessage) {}
        fn on_ping_updated(&self, _: f32, _: f32, _: bool) {}
        fn on_server_connection_info_updated(&self, _: ServerConnectionInfo) {}
        fn on_registered_users_updated(&self, _: Vec<RegisteredUser>) {}
        fn on_ban_list_updated(&self, _: Vec<BanEntryInfo>) {}
        fn on_user_stats_received(&self, _: UserStatsInfo) {}
        fn on_connection_error(&self, _: ConnectionErrorKind, _: String) {}
        fn on_command_failed(&self, _: String, _: String) {}
        fn on_user_texture_changed(&self, _: u32) {}
        fn on_user_comment_changed(&self, _: u32) {}
        fn on_channel_description_changed(&self, _: u32) {}
        fn on_local_transmission_changed(&self, transmitting: bool) {
            self.0.lock().unwrap().push(transmitting);
        }
    }
    impl TxLog {
        fn edges(&self) -> Vec<bool> {
            self.0.lock().unwrap().clone()
        }
        /// Waits for `want`, then checks nothing more arrives.
        fn settles_at(&self, want: &[bool]) -> bool {
            wait_until(Duration::from_secs(2), || self.edges() == want) && {
                std::thread::sleep(Duration::from_millis(50));
                self.edges() == want
            }
        }
    }

    #[test]
    fn gate_edges_reach_the_handler_once_each() {
        let log = Arc::new(TxLog::default());
        let client = MumbleClient::new(Box::new(Arc::clone(&log)));
        let handle = Arc::clone(&client).audio_port_handle();
        let port = Arc::clone(&client.audio_port);
        unsafe { swimble_audio_active(handle, true) };
        // Closed gate from the start: no edge.
        for _ in 0..3 {
            capture(&port, &[0.0; 480], 48000, -1);
        }
        assert!(log.settles_at(&[]));
        // Open: one edge however many blocks transmit (no connection needed).
        for _ in 0..5 {
            capture(&port, &[0.2; 480], 48000, 0);
        }
        assert!(log.settles_at(&[true]));
        assert!(client.audio_metrics().transmitting);
        // Close: one edge, steady closed blocks add none.
        for _ in 0..5 {
            capture(&port, &[0.0; 480], 48000, -1);
        }
        assert!(log.settles_at(&[true, false]));
        // Deactivating mid-transmission reports the close once and ends
        // the outgoing stream (terminator), though no closed block follows.
        capture(&port, &[0.2; 480], 48000, 0);
        assert!(log.settles_at(&[true, false, true]));
        client
            .audio_mixer
            .lock()
            .unwrap()
            .push_mic_pcm(&[0.2; 480], 0);
        unsafe { swimble_audio_active(handle, false) };
        assert!(log.settles_at(&[true, false, true, false]));
        assert!(!client.audio_mixer.lock().unwrap().mic_active());
        // A restart whose first block is closed sends no second edge.
        unsafe { swimble_audio_active(handle, true) };
        capture(&port, &[0.0; 480], 48000, -1);
        unsafe { swimble_audio_active(handle, false) };
        assert!(log.settles_at(&[true, false, true, false]));
        // Deactivating with the gate closed reports nothing.
        unsafe { swimble_audio_active(handle, true) };
        capture(&port, &[0.0; 480], 48000, -1);
        unsafe { swimble_audio_active(handle, false) };
        assert!(log.settles_at(&[true, false, true, false]));
        unsafe { swimble_audio_release(handle) };
    }

    #[test]
    fn restart_the_worker_missed_still_ends_the_old_transmission() {
        let log = Arc::new(TxLog::default());
        let client = MumbleClient::new(Box::new(Arc::clone(&log)));
        let handle = Arc::clone(&client).audio_port_handle();
        let port = Arc::clone(&client.audio_port);
        unsafe { swimble_audio_active(handle, true) };
        capture(&port, &[0.2; 480], 48000, 0);
        assert!(log.settles_at(&[true]));
        // A stop/start pair the worker never saw as inactive (simulated by
        // moving the epoch alone): the app cleared its state on stop, so
        // the old run must end and a still-open gate must be new again.
        port.bump_active_state(true);
        port.wake();
        assert!(log.settles_at(&[true, false]));
        assert!(!client.audio_metrics().transmitting);
        capture(&port, &[0.2; 480], 48000, 0);
        assert!(log.settles_at(&[true, false, true]));
        // The real back-to-back pair gives the same result whether or not
        // the worker observes the inactive state in between.
        unsafe {
            swimble_audio_active(handle, false);
            swimble_audio_active(handle, true);
        }
        assert!(log.settles_at(&[true, false, true, false]));
        capture(&port, &[0.2; 480], 48000, 0);
        assert!(log.settles_at(&[true, false, true, false, true]));
        unsafe { swimble_audio_release(handle) };
    }
    /// A stop/start pair moves the epoch by two in one word each: the
    /// worker ends the old run exactly once, whichever states it observes.
    #[test]
    fn active_state_pairs_flag_and_epoch() {
        let port = AudioPort::new();
        let read = |p: &AudioPort| {
            let s = p.active_state.load(Ordering::Acquire);
            (s >> 1, s & 1 == 1)
        };
        assert_eq!(read(&port), (0, false));
        port.bump_active_state(true);
        assert_eq!(read(&port), (1, true));
        port.bump_active_state(false);
        assert_eq!(read(&port), (2, false));
        port.bump_active_state(true);
        assert_eq!(read(&port), (3, true));
    }

    /// Rapid stop/start pairs end each open transmission exactly once (no
    /// duplicate cleanup draining the new run or repeating the close edge).
    #[test]
    fn rapid_restarts_end_the_transmission_once() {
        let log = Arc::new(TxLog::default());
        let client = MumbleClient::new(Box::new(Arc::clone(&log)));
        let handle = Arc::clone(&client).audio_port_handle();
        let port = Arc::clone(&client.audio_port);
        unsafe { swimble_audio_active(handle, true) };
        let mut want = Vec::new();
        for _ in 0..20 {
            capture(&port, &[0.2; 480], 48000, 0);
            want.push(true);
            assert!(wait_until(Duration::from_secs(2), || log.edges() == want));
            unsafe {
                swimble_audio_active(handle, false);
                swimble_audio_active(handle, true);
            }
            want.push(false);
            assert!(log.settles_at(&want));
        }
        unsafe {
            swimble_audio_active(handle, false);
            swimble_audio_release(handle);
        }
    }
    #[test]
    fn capture_splits_buffers_larger_than_one_block() {
        let port = AudioPort::new();
        port.active.store(true, Ordering::Release);
        let handle = Arc::as_ptr(&port) as u64;
        // A 96 kHz tap buffer of ~100 ms is bigger than one block.
        let input = vec![0.25f32; 9600];
        unsafe { swimble_audio_capture(handle, input.as_ptr(), 9600, 96000, 2.0, 3) };
        let mut consumer = port.input.lock().unwrap();
        let mut total = 0;
        let mut blocks = 0;
        let mut samples = Vec::new();
        while let Some(block) = consumer.pop(&mut samples) {
            assert_eq!((block.rate, block.target), (96000, 3));
            assert_eq!(samples.len(), block.len as usize);
            assert!(samples.iter().all(|&s| s == 0.5));
            total += block.len;
            blocks += 1;
        }
        assert_eq!((total, blocks), (9600, 2));
        assert_eq!(port.overruns.load(Ordering::Relaxed), 0);
    }
    #[test]
    fn stateful_resampling_preserves_duration_across_variable_blocks() {
        let mut converter = mic_resampler(44100).unwrap();
        let (mut fed, mut produced) = (0, 0);
        let mut out = Vec::new();
        for size in [441, 1, 7, 1024, 33, CAPACITY]
            .into_iter()
            .cycle()
            .take(600)
        {
            resample(&mut converter, &vec![0.1; size], &mut out);
            fed += size;
            produced += out.len();
        }
        // The output includes the filter delay, as silence at the start.
        let expected = fed as f64 * 48000.0 / 44100.0;
        assert!(
            (produced as f64 - expected).abs() < 10.0,
            "Unexpected resampler clock drift: {produced}, expected {expected}"
        );
    }
    /// rubato 0.16 clicked whenever the block size changed, which it also does
    /// when a large capture is split at CAPACITY.
    #[test]
    fn resampling_stays_clean_when_the_block_size_changes() {
        for rate in [16000, 44100, 96000] {
            for sizes in [&[512, 1024][..], &[CAPACITY, 1408], &[1, 7, 480, 33]] {
                let mut converter = mic_resampler(rate).unwrap();
                let (mut all, mut out, mut at) = (Vec::new(), Vec::new(), 0);
                for &size in sizes.iter().cycle() {
                    let input: Vec<f32> = (at..at + size)
                        .map(|i| (i as f64 * 440.0 * std::f64::consts::TAU / rate as f64).sin())
                        .map(|v| v as f32)
                        .collect();
                    resample(&mut converter, &input, &mut out);
                    all.extend_from_slice(&out);
                    at += size;
                    if all.len() > 48000 {
                        break;
                    }
                }
                // Samples of a pure tone follow from the two before them.
                let k = 2.0 * (440.0 * std::f64::consts::TAU / 48000.0).cos();
                let worst = all[1000..]
                    .windows(3)
                    .map(|w| (w[2] as f64 - k * w[1] as f64 + w[0] as f64).abs())
                    .fold(0.0, f64::max);
                assert!(
                    worst < 1e-4,
                    "Click of {worst}: {rate} Hz, blocks {sizes:?}"
                );
            }
        }
    }
}
