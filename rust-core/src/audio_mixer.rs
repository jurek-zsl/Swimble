use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::{Duration, Instant};

use crate::plugin_host::audio_hooks::{self, HookKind};
use crate::plugin_host::connections::ConnId;
use crate::voice_packet::{ClientVoicePacket, ServerVoicePacket};
use crate::TalkingState;
use std::sync::Mutex;

const SAMPLE_RATE: u32 = 48000;
const FRAME_SIZE: usize = 960; // 20ms Opus packets reduce encoding/transport overhead
/// Lowest useful Opus voice bitrate; below it speech is not intelligible.
const MIN_BITRATE: u32 = 6000;
/// Below this bitrate a longer packet (less overhead) serves speech better
/// than a shorter one with less delay.
const GOOD_BITRATE: u32 = 16000;
/// Remote streams kept at once (each owns an Opus decoder).
const MAX_STREAMS: usize = 512;
/// A sequence this far behind the play position (10 ms units: 5 s) is a
/// restarted stream, not a late packet.
const RESTART_DISTANCE: u64 = 500;
/// Longest concealment played while no packet is queued at all (100 ms);
/// silence afterwards.
const MAX_STALL: usize = 4800;
/// Window (2 s) over which queued audio that was never needed is measured.
const DEPTH_WINDOW: usize = 96_000;
/// Unneeded delay tolerated before it is skipped (40 ms).
const DEPTH_MARGIN: usize = 1920;
/// Crossfade over a skipped stretch (5 ms).
const SPLICE: usize = 240;
const BITRATE_BPS: i32 = 64000;
const TALKING_TIMEOUT: Duration = Duration::from_millis(350);
const PRIORITY_SPEAKER_ATTENUATION: f32 = 0.125; // -18 dB standard Mumble attenuation
/// Largest block `render` produces (`render_buffer` is stereo).
const MAX_RENDER_FRAMES: usize = 8192;

/// Where the current listener position comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListenerSource {
    None,
    Manual,
    Plugin,
    Link,
}

fn link_frame(f: &crate::plugin_host::positional::PositionalFrame) -> crate::positional::LinkFrame {
    crate::positional::LinkFrame {
        avatar: f.avatar_pos,
        camera: f.camera_pos,
        front: f.camera_dir,
        top: f.camera_axis,
        context: f.context.clone(),
        identity: f.identity.clone(),
    }
}

/// One user's 48 kHz audio for the current block (three-phase render):
/// mono, or interleaved stereo for senders that transmit stereo Opus.
pub struct FetchedUser {
    pub session: u32,
    pub is_speech: bool,
    /// Left/right gain applied in the mix phase.
    pub gains: [f32; 2],
    /// How loud we hear them, without the direction in `gains`.
    pub volume: f32,
    /// 1 or 2 (interleaved).
    pub channels: usize,
    /// Positional or virtual-seating gains apply: a stereo source is
    /// downmixed first (as Mumble does) so panning can't drop a channel.
    pub spatialized: bool,
    /// Buffer (capacity reused); the valid part is `pcm[..len * channels]`.
    pub pcm: Vec<f32>,
    /// Frames (samples per channel).
    pub len: usize,
}

impl Default for FetchedUser {
    fn default() -> Self {
        Self {
            session: 0,
            is_speech: false,
            gains: [1.0, 1.0],
            volume: 1.0,
            channels: 1,
            spatialized: false,
            pcm: Vec::new(),
            len: 0,
        }
    }
}

impl FetchedUser {
    /// What a recording of this person alone holds.
    pub fn recorded(&self) -> Vec<i16> {
        let gain = self.volume / self.channels as f32;
        self.pcm[..self.len * self.channels]
            .chunks_exact(self.channels)
            .map(|frame| crate::recorder::to_i16(frame.iter().sum::<f32>() * gain))
            .collect()
    }
}

/// Frame duration in ms of an Opus packet (TOC config, RFC 6716 §3.1).
fn opus_frame_ms(payload: &[u8]) -> f32 {
    let Some(&toc) = payload.first() else {
        return 0.0;
    };
    let config = toc >> 3;
    match config {
        0..=11 => [10.0, 20.0, 40.0, 60.0][(config % 4) as usize],
        12..=15 => [10.0, 20.0][(config % 2) as usize],
        _ => [2.5, 5.0, 10.0, 20.0][(config % 4) as usize],
    }
}

/// Largest encoder bitrate and shortest packet duration (in 10 ms units, not
/// below `units`) that keep `overhead` bytes per packet plus audio within
/// `budget` bit/s. The last value is false when even the smallest stream does
/// not fit.
fn fit_bandwidth(requested: u32, units: u32, budget: u32, overhead: u32) -> (u32, u32, bool) {
    let room = |u: u32| budget.saturating_sub(overhead * 8 * 100 / u);
    for u in [1, 2, 4, 6].into_iter().filter(|&u| u >= units) {
        if room(u) >= requested.min(GOOD_BITRATE) {
            return (requested.min(room(u)), u, true);
        }
    }
    let best = room(6);
    (requested.min(best.max(MIN_BITRATE)), 6, best >= MIN_BITRATE)
}

/// Channel count of an Opus packet (TOC byte, RFC 6716 §3.1).
fn opus_packet_channels(payload: &[u8]) -> usize {
    match payload.first() {
        Some(toc) if toc & 0x04 != 0 => 2,
        _ => 1,
    }
}

/// Output of [`AudioMixer::render_decode`].
pub struct Fetched {
    pub frames: usize,
    users: Vec<FetchedUser>,
    used: usize,
}

impl Fetched {
    /// The users with audio this block.
    pub fn active(&self) -> &[FetchedUser] {
        &self.users[..self.used]
    }
    pub fn active_mut(&mut self) -> &mut [FetchedUser] {
        &mut self.users[..self.used]
    }
}

/// Three-phase render of one block for the client's mixer: decode (locked)
/// → `onAudioSourceFetched` hooks (unlocked) → mix (locked) →
/// `onAudioOutputAboutToPlay` hooks (unlocked) → write to `out` (locked).
/// Plugins never run under the mixer mutex. Without hooks for `conn` it is a
/// single locked [`AudioMixer::render`]. Returns the number of interleaved
/// samples written to the front of `out`.
pub fn render_shared(
    mixer: &Mutex<AudioMixer>,
    frames: usize,
    deafened: bool,
    conn: Option<ConnId>,
    out: &mut [f32],
    mut each_user: Option<&mut dyn FnMut(&FetchedUser)>,
) -> usize {
    let mut show = |fetched: &Fetched| {
        if let Some(each_user) = &mut each_user {
            fetched.active().iter().for_each(each_user);
        }
    };
    let lock = || mixer.lock().unwrap_or_else(|e| e.into_inner());
    let hooked = conn.filter(|&c| {
        audio_hooks::has_hooks(c, HookKind::SourceFetched)
            || audio_hooks::has_hooks(c, HookKind::OutputAboutToPlay)
    });
    let Some(conn) = hooked else {
        let mut m = lock();
        let fetched = m.render_decode(frames);
        show(&fetched);
        return m.finish_render(fetched, deafened, out);
    };
    let mut fetched = lock().render_decode(frames);
    for u in fetched.active_mut() {
        let samples = u.len * u.channels;
        audio_hooks::on_audio_source_fetched(
            conn,
            &mut u.pcm[..samples],
            u.channels as u16,
            SAMPLE_RATE,
            u.is_speech,
            u.session,
        );
    }
    show(&fetched);
    let mut mix = {
        let mut m = lock();
        m.render_mix(&fetched);
        m.recycle(fetched);
        m.take_mix()
    };
    audio_hooks::on_audio_output_about_to_play(conn, &mut mix, 2, SAMPLE_RATE);
    // Charge each plugin its source + output time for this block, once.
    audio_hooks::end_render_frame(conn);
    lock().push_output(mix, deafened, out)
}

pub struct UserAudioState {
    pub session_id: u32,
    pub decoder: opus::Decoder,
    /// Decoded audio waiting to play; interleaved when `channels == 2`.
    pub jitter_queue: VecDeque<f32>,
    /// Decoder output channels: 2 once the sender transmits stereo Opus
    /// (music bots); Opus upmixes any later mono packets.
    channels: usize,
    spatialized: bool,
    /// Channel count last written to the log (0 = not yet).
    logged_channels: usize,
    sequence: Option<u64>,
    packets: BTreeMap<u64, Vec<u8>>,
    last_frame_samples: usize,
    jitter_ewma: f32,
    last_arrival: Option<(u64, Instant)>,
    position: Option<[f32; 3]>,
    volume: f32,
    local_volume: f32,
    volume_adjustment: f32,
    priority: bool,
    primed: bool,
    /// Samples of concealment and silence played while nothing was queued:
    /// they stand in for that much audio if it turns out to be lost.
    stalled: usize,
    /// Least audio (samples) left queued after a render in this window.
    depth_min: usize,
    /// Samples rendered in this window.
    depth_window: usize,
    /// Start of a skipped stretch, faded into what follows it.
    splice: Vec<f32>,
    queued_at: Instant,
    render_gains: [f32; 2],
    pub last_packet_time: Instant,
    pub is_talking: bool,
    pub talking_state: TalkingState,
}

impl UserAudioState {
    pub fn new(session_id: u32) -> Result<Self, opus::Error> {
        let decoder = opus::Decoder::new(SAMPLE_RATE, opus::Channels::Mono)?;
        Ok(Self {
            session_id,
            decoder,
            jitter_queue: VecDeque::with_capacity(9600),
            channels: 1,
            spatialized: false,
            logged_channels: 0,
            sequence: None,
            packets: BTreeMap::new(),
            last_frame_samples: 960,
            jitter_ewma: 0.0,
            last_arrival: None,
            position: None,
            volume: 1.0,
            local_volume: 1.0,
            volume_adjustment: 1.0,
            priority: false,
            primed: false,
            stalled: 0,
            depth_min: usize::MAX,
            depth_window: 0,
            splice: Vec::new(),
            queued_at: Instant::now(),
            render_gains: [1.0, 1.0],
            last_packet_time: Instant::now(),
            is_talking: false,
            talking_state: TalkingState::Passive,
        })
    }

    /// Nothing left to play and nobody talking: the next packet starts a
    /// new stream (any sequence, fresh delay estimate).
    fn unprime(&mut self) {
        self.primed = false;
        self.sequence = None;
        self.last_arrival = None;
        self.stalled = 0;
        self.depth_min = usize::MAX;
        self.depth_window = 0;
        self.splice.clear();
    }

    /// Audio queued for playback, in samples per channel.
    fn depth(&self) -> usize {
        let packets = match (self.sequence, self.packets.last_key_value()) {
            (Some(next), Some((&last, _))) => {
                (last.saturating_sub(next).min(100_000) as usize) * 480 + self.last_frame_samples
            }
            _ => 0,
        };
        packets + self.jitter_queue.len() / self.channels
    }

    /// Append decoded audio, fading over the seam left by a skipped stretch.
    fn enqueue(&mut self, pcm: &[f32]) {
        let clean = |s: f32| if s.is_finite() { s } else { 0.0 };
        let ch = self.channels;
        let fade = self.splice.len().min(pcm.len()) / ch;
        for (i, &sample) in pcm.iter().enumerate() {
            let frame = i / ch;
            self.jitter_queue.push_back(if frame < fade {
                let w = (frame + 1) as f32 / (fade + 1) as f32;
                clean(self.splice[i]) * (1.0 - w) + clean(sample) * w
            } else {
                clean(sample)
            });
        }
        self.splice.clear();
    }
}

/// How loud we hear someone, wherever they seem to be.
fn gain_of(user: &UserAudioState, priority: bool) -> f32 {
    let quieter = priority && !user.priority;
    let attenuation = if quieter {
        PRIORITY_SPEAKER_ATTENUATION
    } else {
        1.0
    };
    attenuation * user.volume
}

/// Per-user cap on packets waiting for playback.
const MAX_QUEUED_PACKETS: usize = 128;

pub struct AudioMixer {
    encoder: opus::Encoder,
    mic_accumulator: Vec<f32>,
    users: HashMap<u32, UserAudioState>,
    mic_sequence: u64,
    mic_active: bool,
    spatial: bool,
    jitter_samples: usize,
    link: Option<crate::positional::MumbleLink>,
    listener: Option<crate::positional::LinkFrame>,
    listener_source: ListenerSource,
    pub manual_listener: Option<crate::positional::LinkFrame>,
    pub distance_settings: [f32; 4],
    self_priority_talking: bool,
    render_buffer: Vec<f32>,
    /// Opus decode output of `render_decode`, reused across users and renders.
    decode_scratch: Box<[f32]>,
    /// Frames rendered by the last `render_mix`.
    render_frames: usize,
    /// Reusable per-user buffers of the three-phase render.
    fetch_pool: Vec<FetchedUser>,
    /// Reusable stereo buffer handed out for the output hook.
    output_scratch: Vec<f32>,
    frame_size: usize,
    requested_bitrate: u32,
    /// Packet duration asked for, in 10 ms units (`frame_size` is the one used).
    requested_units: u32,
    server_bandwidth: u32,
    effective_bitrate: u32,
    within_budget: bool,
    /// Voice framing in use: protobuf (1.5+) or legacy.
    modern: bool,
    /// Target of the open outgoing stream.
    mic_target: u8,
}

impl AudioMixer {
    pub fn new() -> Result<Self, opus::Error> {
        let mut encoder =
            opus::Encoder::new(SAMPLE_RATE, opus::Channels::Mono, opus::Application::Voip)?;
        let _ = encoder.set_bitrate(opus::Bitrate::Bits(BITRATE_BPS));

        Ok(Self {
            encoder,
            mic_accumulator: Vec::with_capacity(FRAME_SIZE * 4),
            users: HashMap::new(),
            mic_sequence: 0,
            mic_active: false,
            spatial: false,
            jitter_samples: 480,
            link: None,
            listener: None,
            listener_source: ListenerSource::None,
            manual_listener: None,
            distance_settings: [1.0, 50.0, 0.0, 0.25],
            self_priority_talking: false,
            render_buffer: vec![0.0; 16384],
            decode_scratch: vec![0.0; 5760 * 2].into_boxed_slice(),
            render_frames: 0,
            fetch_pool: Vec::new(),
            output_scratch: Vec::with_capacity(16384),
            frame_size: FRAME_SIZE,
            requested_bitrate: 64000,
            requested_units: (FRAME_SIZE / 480) as u32,
            server_bandwidth: 0,
            effective_bitrate: 64000,
            within_budget: true,
            modern: true,
            mic_target: 0,
        })
    }

    pub fn configure_quality(&mut self, bitrate: u32, packet_ms: u32, fec: bool) {
        self.requested_bitrate = bitrate.clamp(MIN_BITRATE, 128000);
        self.requested_units = match packet_ms {
            10 => 1,
            40 => 4,
            60 => 6,
            _ => 2,
        };
        let _ = self.encoder.set_inband_fec(fec);
        let _ = self.encoder.set_packet_loss_perc(if fec { 10 } else { 0 });
        self.apply_bitrate();
    }
    pub fn set_server_bandwidth(&mut self, bandwidth: u32) {
        self.server_bandwidth = bandwidth;
        self.apply_bitrate();
    }
    /// Voice framing negotiated with the server (its size counts against the
    /// server's bandwidth limit).
    pub fn set_modern_framing(&mut self, modern: bool) {
        self.modern = modern;
        self.apply_bitrate();
    }
    /// Bytes per packet that are not Opus data, counted as Murmur does for
    /// its limit: IPv4 + UDP + OCB2 (32), then the framing and position.
    fn packet_overhead(&self) -> u32 {
        // Modern: type, target, frame number, Opus tag + length, terminator.
        // Legacy: header, sequence, length.
        let framing = if self.modern {
            1 + 2 + 5 + 3 + 2
        } else {
            1 + 5 + 2
        };
        let position = match (&self.listener, self.modern) {
            (None, _) => 0,
            (Some(_), true) => 14,
            (Some(_), false) => 12,
        };
        32 + framing + position
    }
    fn apply_bitrate(&mut self) {
        let budget = if self.server_bandwidth == 0 {
            u32::MAX
        } else {
            self.server_bandwidth
        };
        let (bitrate, units, fits) = fit_bandwidth(
            self.requested_bitrate,
            self.requested_units,
            budget,
            self.packet_overhead(),
        );
        self.effective_bitrate = bitrate;
        self.frame_size = units as usize * 480;
        self.within_budget = fits;
        // A server drops whatever exceeds its limit, so the rate must not
        // peak above the average when a limit applies.
        let _ = self.encoder.set_vbr(self.server_bandwidth == 0);
        let _ = self
            .encoder
            .set_bitrate(opus::Bitrate::Bits(self.effective_bitrate as i32));
    }
    pub fn bitrate(&self) -> u32 {
        self.effective_bitrate
    }
    /// What the encoder uses after adapting to the server's limit.
    pub fn quality(&self) -> crate::AudioQuality {
        crate::AudioQuality {
            bitrate: self.effective_bitrate,
            packet_ms: (self.frame_size / 48) as u32,
            requested_bitrate: self.requested_bitrate,
            requested_packet_ms: self.requested_units * 10,
            within_server_limit: self.within_budget,
        }
    }

    /// Pushes mic PCM float samples from macOS audio engine.
    /// Sets the target field (0 = normal channel, 1..30 = whisper/shout).
    /// Changing the target ends the open stream first, so what was said to
    /// the old target never reaches the new one.
    pub fn push_mic_pcm(&mut self, samples: &[f32], target: u8) -> Vec<ClientVoicePacket> {
        let mut packets = Vec::new();
        if self.mic_active && target & 0x1F != self.mic_target {
            packets.extend(self.finish_mic_stream());
        }
        self.mic_active = true;
        self.mic_target = target & 0x1F;
        self.mic_accumulator.extend_from_slice(samples);
        while self.mic_accumulator.len() >= self.frame_size {
            packets.extend(self.encode_frame(false));
        }
        packets
    }

    /// Encodes the first `frame_size` accumulated samples.
    fn encode_frame(&mut self, is_terminator: bool) -> Option<ClientVoicePacket> {
        let mut opus_buf = [0u8; 1024];
        let encoded = self
            .encoder
            .encode_float(&self.mic_accumulator[..self.frame_size], &mut opus_buf);
        self.mic_accumulator.drain(..self.frame_size);
        let packet = ClientVoicePacket {
            target: self.mic_target,
            sequence: self.mic_sequence,
            is_terminator,
            opus_payload: opus_buf[..encoded.ok()?].to_vec(),
            positional_data: self.listener.as_ref().map(|l| l.avatar),
        };
        self.mic_sequence = self
            .mic_sequence
            .wrapping_add((self.frame_size / 480) as u64);
        Some(packet)
    }

    /// Flushes any remaining mic audio as a terminator packet to the target
    /// the stream was sent to.
    pub fn finish_mic_stream(&mut self) -> Option<ClientVoicePacket> {
        if !self.mic_active {
            return None;
        }
        self.mic_active = false;
        // Pad to full frame
        self.mic_accumulator.resize(self.frame_size, 0.0);
        let packet = self.encode_frame(true);
        // The next stream starts without this one's history.
        let _ = self.encoder.reset_state();
        packet
    }

    /// Decodes and mixes an incoming server voice packet.
    /// Returns talking state changes: Some((session_id, is_talking, talking_state))
    pub fn process_incoming_voice(
        &mut self,
        packet: ServerVoicePacket,
        volume: f32,
        priority: bool,
        self_priority_talking: bool,
    ) -> Option<(u32, bool, TalkingState)> {
        if packet.opus_payload.len() > 8192 {
            return None;
        }
        let session_id = packet.session_id;
        let is_terminator = packet.is_terminator;

        self.self_priority_talking = self_priority_talking;
        if !self.users.contains_key(&session_id) {
            if self.users.len() >= MAX_STREAMS {
                return None;
            }
            self.users
                .insert(session_id, UserAudioState::new(session_id).ok()?);
        }
        let user = self.users.get_mut(&session_id)?;

        if let Some(late) = user
            .sequence
            .and_then(|next| next.checked_sub(packet.sequence))
            .filter(|&late| late > 0)
        {
            if late < RESTART_DISTANCE {
                return None;
            }
            // The sender started counting again: play the new stream.
            user.packets.clear();
            user.unprime();
        }
        if user.packets.contains_key(&packet.sequence) {
            return None;
        }
        let now = Instant::now();
        if let Some((seq, at)) = user.last_arrival {
            let expected_ms = packet.sequence.saturating_sub(seq) as f32 * 10.0;
            if packet.sequence > seq {
                // Capped: a jump in the numbering is not network jitter.
                let deviation = (now.duration_since(at).as_secs_f32() * 1000.0 - expected_ms)
                    .abs()
                    .min(200.0);
                user.jitter_ewma += (deviation - user.jitter_ewma) / 16.0;
            }
        }
        if user
            .last_arrival
            .is_none_or(|(seq, _)| packet.sequence > seq)
        {
            user.last_arrival = Some((packet.sequence, now));
        }
        user.last_packet_time = Instant::now();
        user.position = packet
            .positional_data
            .filter(|p| p.iter().all(|x| x.is_finite()));
        user.local_volume = volume;
        user.volume_adjustment = packet.volume_adjustment;
        user.volume = (user.local_volume * user.volume_adjustment).clamp(0.0, 4.0);
        user.priority = priority;

        let new_state = if is_terminator {
            TalkingState::Passive
        } else if packet.target == 0 {
            TalkingState::Talking
        } else if packet.target == 1 {
            TalkingState::Shout
        } else if packet.target == 2 {
            TalkingState::Whisper
        } else {
            TalkingState::Talking
        };

        let mut talking_event = None;
        if is_terminator {
            if user.is_talking {
                user.is_talking = false;
                user.talking_state = TalkingState::Passive;
                talking_event = Some((session_id, false, TalkingState::Passive));
            }
        } else if !user.is_talking || user.talking_state != new_state {
            user.is_talking = true;
            user.talking_state = new_state;
            talking_event = Some((session_id, true, new_state));
        }

        if !packet.opus_payload.is_empty() {
            let packet_channels = opus_packet_channels(&packet.opus_payload);
            if packet_channels != user.logged_channels {
                // Diagnostics (once per format change, not per packet).
                crate::log!(
                    "[audio] session {session_id}: receiving {} Opus, {} ms frames, {} bytes/packet{}",
                    if packet_channels == 2 { "stereo" } else { "mono" },
                    opus_frame_ms(&packet.opus_payload),
                    packet.opus_payload.len(),
                    if user.channels == 2 || packet_channels == 2 {
                        ", decoded as stereo"
                    } else {
                        ""
                    },
                );
                user.logged_channels = packet_channels;
            }
            if user.channels == 1 && opus_packet_channels(&packet.opus_payload) == 2 {
                // Stereo sender: decode in stereo from now on. Queued mono
                // audio is duplicated into both channels.
                if let Ok(decoder) = opus::Decoder::new(SAMPLE_RATE, opus::Channels::Stereo) {
                    user.decoder = decoder;
                    user.channels = 2;
                    let mono: Vec<f32> = user.jitter_queue.drain(..).collect();
                    user.jitter_queue
                        .extend(mono.into_iter().flat_map(|s| [s, s]));
                }
            }
            if user.packets.is_empty() && user.jitter_queue.is_empty() && !user.primed {
                user.queued_at = Instant::now();
            }
            // Room for bursty senders (music bots queue ahead): ~2.5 s of
            // 20 ms frames. Beyond that the oldest audio goes, so what plays
            // stays as recent as possible.
            if user.packets.len() >= MAX_QUEUED_PACKETS {
                user.packets.pop_first();
            }
            user.packets.insert(packet.sequence, packet.opus_payload);
        }

        talking_event
    }

    pub fn configure_spatial(&mut self, spatial: bool, link: bool, jitter_ms: u32) {
        self.spatial = spatial;
        self.jitter_samples = jitter_ms.clamp(10, 100) as usize * 48;
        if link && self.link.is_none() {
            self.link = crate::positional::MumbleLink::open();
        }
        if !link {
            self.link = None;
            self.listener = None;
        }
    }

    /// Refresh the listener: manual placement, else the positional plugin
    /// frame (read lock-free from `plugin_host::positional`; the plugin is
    /// polled on plugin-main, never under this mutex), else Mumble Link.
    /// Returns the context/identity to advertise in `UserState`.
    pub fn poll_link(&mut self) -> Option<(Vec<u8>, String)> {
        let (listener, source) = if let Some(manual) = self.manual_listener.clone() {
            (Some(manual), ListenerSource::Manual)
        } else if let Some(frame) = crate::plugin_host::positional::current() {
            (Some(link_frame(&frame)), ListenerSource::Plugin)
        } else if let Some(frame) = self.link.as_mut().and_then(|link| link.read()) {
            (Some(frame), ListenerSource::Link)
        } else {
            (None, ListenerSource::None)
        };
        let position_toggled = self.listener.is_some() != listener.is_some();
        self.listener = listener;
        self.listener_source = source;
        if position_toggled {
            // Positions take room in every packet.
            self.apply_bitrate();
        }
        self.listener
            .as_ref()
            .map(|l| (l.context.clone(), l.identity.clone()))
    }

    pub fn positioning_diagnostics(&self) -> String {
        match &self.listener {
            Some(l) => format!(
                "Source: {}\nAvatar: {:?}\nCamera: {:?}\nFront: {:?}\nContext: {:?}\nIdentity: {}",
                match self.listener_source {
                    ListenerSource::Manual => "Manual",
                    ListenerSource::Plugin => "Native plugin",
                    _ => "Mumble Link",
                },
                l.avatar,
                l.camera,
                l.front,
                String::from_utf8_lossy(&l.context),
                l.identity
            ),
            None => format!(
                "No active position source.\nPlugins:\n{}\nLink attached: {}",
                crate::plugin_host::positional::poller().diagnostics(),
                self.link.is_some()
            ),
        }
    }

    /// Applies a local volume/mute change to already-buffered audio: the next
    /// rendered block uses it, without waiting for another voice packet.
    pub fn set_user_local_volume(&mut self, session_id: u32, volume: f32) {
        if let Some(user) = self.users.get_mut(&session_id) {
            user.local_volume = volume;
            user.volume = (user.local_volume * user.volume_adjustment).clamp(0.0, 4.0);
        }
    }

    /// Whether an outgoing mic stream is open (its terminator not sent).
    #[cfg(test)]
    pub(crate) fn mic_active(&self) -> bool {
        self.mic_active
    }

    #[cfg(test)]
    pub(crate) fn user_volume(&self, session_id: u32) -> Option<f32> {
        self.users.get(&session_id).map(|u| u.volume)
    }

    /// Whether rendering would produce nothing but silence until a new
    /// voice packet arrives: no user is primed (playing, including PLC and
    /// the jitter-queue tail) or holds queued packets or decoded audio.
    /// Plugin playback sources are not covered (see the audio worker).
    pub fn is_idle(&self) -> bool {
        self.users
            .values()
            .all(|u| !u.primed && u.packets.is_empty() && u.jitter_queue.is_empty())
    }

    /// Whether any user is marked talking (their stop is detected by
    /// [`check_talking_timeouts`](Self::check_talking_timeouts)).
    pub fn any_talking(&self) -> bool {
        self.users.values().any(|u| u.is_talking)
    }

    /// Whether [`poll_link`](Self::poll_link) can produce anything: a
    /// manual listener, Mumble Link, a frame published by a linked
    /// positional plugin (a registered source that is not linked, e.g. no
    /// game running, gives nothing to poll; publishing the first frame wakes
    /// the tickers), or a listener still set from an earlier poll (one more
    /// poll clears it).
    pub fn needs_listener_poll(&self) -> bool {
        self.manual_listener.is_some()
            || self.link.is_some()
            || self.listener.is_some()
            || crate::plugin_host::positional::current().is_some()
    }

    /// Whether the connection's 100 ms ticker must run (see
    /// `client::run_talking_ticker`).
    pub fn needs_tick(&self) -> bool {
        self.any_talking() || self.needs_listener_poll()
    }

    /// A user left: their queued audio goes with them.
    pub fn remove_user(&mut self, session_id: u32) {
        self.users.remove(&session_id);
    }

    /// Drop everything received but not played (the output was not running,
    /// so it is no longer live).
    pub fn discard_incoming(&mut self) {
        for u in self.users.values_mut() {
            u.packets.clear();
            u.jitter_queue.clear();
            u.unprime();
        }
    }

    pub fn reset(&mut self) {
        self.users.clear();
        self.mic_accumulator.clear();
        self.mic_active = false;
        self.mic_sequence = 0;
        self.self_priority_talking = false;
    }

    /// Stereo interleaved 48kHz output, summing concurrent speakers once per block.
    /// Render only on hardware demand: no mixer timer or work while disconnected.
    /// Single-lock variant without plugin hooks (see [`render_shared`]).
    /// Returns the number of interleaved samples written to `out`.
    pub fn render(&mut self, frames: usize, deafened: bool, out: &mut [f32]) -> usize {
        let fetched = self.render_decode(frames);
        self.finish_render(fetched, deafened, out)
    }

    fn finish_render(&mut self, fetched: Fetched, deafened: bool, out: &mut [f32]) -> usize {
        self.render_mix(&fetched);
        self.recycle(fetched);
        let frames = self.render_frames;
        self.write_output_from_buffer(frames, deafened, out)
    }

    /// Phase 1 (locked): update gains/priming, decode and take up to
    /// `frames` samples of every primed user out of its jitter queue.
    pub fn render_decode(&mut self, frames: usize) -> Fetched {
        let priority =
            self.self_priority_talking || self.users.values().any(|u| u.priority && u.is_talking);
        for u in self.users.values_mut() {
            let gain = gain_of(u, priority);
            let gains = if let (Some(position), Some(listener)) = (u.position, &self.listener) {
                crate::positional::gains_configured(position, listener, self.distance_settings)
            } else if self.spatial {
                // Stable virtual seating; no transmitted fake game coordinates.
                crate::positional::stereo_pan(
                    ((u.session_id.wrapping_mul(2654435761) % 1000) as f32 / 999.0 - 0.5) * 1.5,
                )
            } else {
                [1.0, 1.0]
            };
            u.render_gains = gains.map(|g| g * gain);
            u.spatialized = (u.position.is_some() && self.listener.is_some()) || self.spatial;
            let target = self
                .jitter_samples
                .max((u.jitter_ewma * 4.0 * 48.0) as usize)
                .min(4800);
            if !u.primed
                && !u.packets.is_empty()
                && u.queued_at.elapsed()
                    >= Duration::from_micros((target as u64 * 1_000_000) / 48000)
            {
                u.primed = true;
                u.sequence = u.packets.first_key_value().map(|(&seq, _)| seq);
            }
        }
        let frames = frames.min(self.render_buffer.len() / 2);
        let mut fetched = Fetched {
            frames,
            users: Vec::new(),
            used: 0,
        };
        std::mem::swap(&mut fetched.users, &mut self.fetch_pool);
        let mut slot = 0;
        // Only `pcm[..count * ch]` written by the decoder is ever read.
        let pcm = &mut self.decode_scratch;
        for u in self.users.values_mut() {
            if !u.primed {
                continue;
            }
            let ch = u.channels;
            // Delay beyond what this stream needs: the sender's clock runs
            // faster, or a stall was followed by everything it held back.
            let mut skip = 0;
            if u.depth_window >= DEPTH_WINDOW {
                let target = self
                    .jitter_samples
                    .max((u.jitter_ewma * 4.0 * 48.0) as usize)
                    .min(4800);
                let excess = u.depth_min.saturating_sub(target);
                if u.depth_min != usize::MAX && excess > DEPTH_MARGIN {
                    skip = excess;
                }
                u.depth_min = usize::MAX;
                u.depth_window = 0;
            }
            while u.jitter_queue.len() < frames * ch {
                let Some(mut next) = u.sequence else { break };
                // Packets behind the play position can never be played;
                // left in the map they block gap recovery and the queue cap.
                while u
                    .packets
                    .first_key_value()
                    .is_some_and(|(&seq, _)| seq < next)
                {
                    u.packets.pop_first();
                }
                if let Some((&first, _)) = u.packets.first_key_value() {
                    // Lost packets whose time already passed while nothing
                    // was queued are not concealed a second time.
                    next = next.saturating_add((u.stalled / 480) as u64).min(first);
                    u.stalled = 0;
                    // Bound recovery after a long gap rather than manufacturing seconds of PLC.
                    if first - next > 20 {
                        next = first;
                    }
                    u.sequence = Some(next);
                }
                let mut advance = true;
                let decoded = if let Some(payload) = u.packets.remove(&next) {
                    u.decoder
                        .decode_float(&payload, &mut pcm[..5760 * ch], false)
                        .ok()
                } else if let Some((&first, payload)) = u.packets.first_key_value() {
                    // Conceal up to the next packet that did arrive, never
                    // past it (frame sizes can shrink mid-stream).
                    let size = u
                        .last_frame_samples
                        .min(5760)
                        .min((first - next) as usize * 480);
                    if first == next.saturating_add((size / 480) as u64) {
                        u.decoder
                            .decode_float(payload, &mut pcm[..size * ch], true)
                            .ok()
                    } else {
                        u.decoder
                            .decode_float(&[], &mut pcm[..size * ch], false)
                            .ok()
                    }
                } else if u.is_talking
                    && u.stalled < MAX_STALL
                    && u.last_packet_time.elapsed() < TALKING_TIMEOUT
                {
                    // Nothing arrived yet: bridge the wait without moving
                    // on, so a merely late packet still plays.
                    advance = false;
                    let size = u.last_frame_samples.min(5760);
                    u.decoder
                        .decode_float(&[], &mut pcm[..size * ch], false)
                        .ok()
                } else {
                    None
                };
                let Some(count) = decoded.filter(|&n| n > 0) else {
                    if advance && !u.packets.is_empty() {
                        // An undecodable packet: go on with the next one.
                        u.sequence = Some(next.saturating_add(1));
                        continue;
                    }
                    break;
                };
                if !advance {
                    u.stalled += count;
                    u.enqueue(&pcm[..count * ch]);
                    continue;
                }
                u.last_frame_samples = count;
                u.sequence = Some(next.saturating_add((count / 480).max(1) as u64));
                if skip >= count && !u.packets.is_empty() {
                    // Decoded for the codec's history but not played.
                    skip -= count;
                    if u.splice.is_empty() {
                        u.splice.extend_from_slice(&pcm[..count.min(SPLICE) * ch]);
                    }
                    continue;
                }
                u.enqueue(&pcm[..count * ch]);
            }
            if u.is_talking {
                u.stalled += frames.saturating_sub(u.jitter_queue.len() / ch);
            }
            if slot == fetched.users.len() {
                fetched.users.push(FetchedUser::default());
            }
            let out = &mut fetched.users[slot];
            slot += 1;
            out.session = u.session_id;
            // Like Mumble's AudioOutput::mix: every user source is speech
            // (false is for samples), including the jitter-queue tail played
            // after the talking state ended.
            out.is_speech = true;
            out.gains = u.render_gains;
            out.volume = gain_of(u, priority);
            out.channels = ch;
            out.spatialized = u.spatialized;
            if out.pcm.len() < frames * ch {
                out.pcm.resize(frames.max(MAX_RENDER_FRAMES) * ch, 0.0);
            }
            let take = frames.min(u.jitter_queue.len() / ch);
            for (dst, src) in out.pcm[..take * ch]
                .iter_mut()
                .zip(u.jitter_queue.drain(..take * ch))
            {
                *dst = src;
            }
            out.len = take;
            u.depth_min = u.depth_min.min(u.depth());
            u.depth_window += frames;
            if !u.is_talking && u.packets.is_empty() && u.jitter_queue.is_empty() {
                u.unprime();
            }
        }
        fetched.used = slot;
        fetched
    }

    /// Phase 3a (locked): sum the (possibly hook-modified) user audio with
    /// their gains and mix the plugin playback sources into the render buffer.
    pub fn render_mix(&mut self, fetched: &Fetched) {
        let frames = fetched.frames.min(self.render_buffer.len() / 2);
        self.render_frames = frames;
        self.render_buffer[..frames * 2].fill(0.0);
        for u in fetched.active() {
            let len = u.len.min(frames);
            if u.channels == 2 && u.spatialized {
                for (i, pair) in u.pcm[..len * 2].as_chunks::<2>().0.iter().enumerate() {
                    let mono = (pair[0] + pair[1]) * 0.5;
                    let mono = if mono.is_finite() { mono } else { 0.0 };
                    for c in 0..2 {
                        self.render_buffer[i * 2 + c] += mono * u.gains[c];
                    }
                }
            } else if u.channels == 2 {
                for (i, &sample) in u.pcm[..len * 2].iter().enumerate() {
                    let sample = if sample.is_finite() { sample } else { 0.0 };
                    self.render_buffer[i] += sample * u.gains[i % 2];
                }
            } else {
                for (i, &sample) in u.pcm[..len].iter().enumerate() {
                    let sample = if sample.is_finite() { sample } else { 0.0 };
                    for c in 0..2 {
                        self.render_buffer[i * 2 + c] += sample * u.gains[c];
                    }
                }
            }
        }
        crate::plugin_host::ext::services::audio::mix_local(
            &mut self.render_buffer[..frames * 2],
            2,
        );
    }

    /// Give phase-1 buffers back for reuse.
    pub fn recycle(&mut self, mut fetched: Fetched) {
        if self.fetch_pool.is_empty() {
            std::mem::swap(&mut self.fetch_pool, &mut fetched.users);
        }
    }

    /// Phase 3b (locked): copy the mix out for the unlocked output hook.
    pub fn take_mix(&mut self) -> Vec<f32> {
        let mut out = std::mem::take(&mut self.output_scratch);
        out.clear();
        out.extend_from_slice(&self.render_buffer[..self.render_frames * 2]);
        out
    }

    /// Phase 5 (locked): soft-clip a (hook-processed) mix into `out`.
    /// Returns the number of samples written.
    pub fn push_output(&mut self, mix: Vec<f32>, deafened: bool, out: &mut [f32]) -> usize {
        let n = mix.len().min(out.len());
        for (dst, &sample) in out[..n].iter_mut().zip(&mix) {
            *dst = if deafened || !sample.is_finite() {
                0.0
            } else {
                soft_clip(sample)
            };
        }
        self.output_scratch = mix;
        n
    }

    fn write_output_from_buffer(&self, frames: usize, deafened: bool, out: &mut [f32]) -> usize {
        let n = (frames * 2).min(out.len());
        for (dst, &sample) in out[..n].iter_mut().zip(&self.render_buffer) {
            *dst = if deafened { 0.0 } else { soft_clip(sample) };
        }
        n
    }

    /// Mic PCM before encoding: run the `onAudioInput` hooks of `conn` (as
    /// 16-bit PCM, like Mumble) and mix plugin audio sources transmitted on
    /// `conn` in place. Call *without* the mixer lock, only for audio the
    /// transmission gate lets through (`is_speech`) or for local use.
    pub fn process_capture(conn: Option<ConnId>, samples: &mut [f32], is_speech: bool) {
        let Some(conn) = conn else { return };
        if audio_hooks::has_hooks(conn, HookKind::Input) {
            let mut pcm: Vec<i16> = samples
                .iter()
                .map(|&s| (s.clamp(-1.0, 1.0) * 32767.0) as i16)
                .collect();
            if audio_hooks::on_audio_input(conn, &mut pcm, 1, SAMPLE_RATE, is_speech) {
                for (dst, &src) in samples.iter_mut().zip(&pcm) {
                    *dst = src as f32 / 32768.0;
                }
            }
        }
        if !is_speech {
            // The gate is closed: plugin audio queued for this period is
            // dropped like microphone audio instead of being sent late.
            crate::plugin_host::ext::services::audio::discard_transmitted(conn, samples.len());
        }
        if is_speech && crate::plugin_host::ext::services::audio::mix_transmitted(conn, samples) {
            for s in samples.iter_mut() {
                *s = if s.is_finite() {
                    s.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
            }
        }
    }

    /// The connection ended without `disconnect` (which resets the mixer):
    /// no ticker will time out the users still marked talking, so end
    /// their streams here. Like a render after the timeout, a user with
    /// nothing left to play is unprimed at once (otherwise the mixer is
    /// never idle and the audio worker keeps rendering silence); queued
    /// audio still plays out and unprimes on its last render.
    pub fn end_all_talking(&mut self) {
        for u in self.users.values_mut() {
            u.is_talking = false;
            u.talking_state = TalkingState::Passive;
            if u.packets.is_empty() && u.jitter_queue.is_empty() {
                u.unprime();
            }
        }
    }

    /// Checks for talking timeouts on all active user streams.
    /// Returns list of (session_id, false, TalkingState::Passive) events for silent streams.
    pub fn check_talking_timeouts(&mut self) -> Vec<(u32, bool, TalkingState)> {
        let now = Instant::now();
        let mut timed_out = Vec::new();

        for (session_id, state) in &mut self.users {
            if state.is_talking && now.duration_since(state.last_packet_time) > TALKING_TIMEOUT {
                state.is_talking = false;
                state.talking_state = TalkingState::Passive;
                timed_out.push((*session_id, false, TalkingState::Passive));
            }
        }

        self.users
            .retain(|_, u| now.duration_since(u.last_packet_time) < Duration::from_secs(60));
        timed_out
    }
}

/// Polynomial soft-clipping function: smooth compression when |x| > 0.8
#[inline]
fn soft_clip(x: f32) -> f32 {
    if x > 1.0 {
        1.0
    } else if x < -1.0 {
        -1.0
    } else if x > 0.8 {
        0.8 + (x - 0.8) / (1.0 + (x - 0.8) * (x - 0.8))
    } else if x < -0.8 {
        -0.8 + (x + 0.8) / (1.0 + (x + 0.8) * (x + 0.8))
    } else {
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Collects everything the mixer writes, in order (the speaker output).
    #[derive(Default)]
    struct Sink(VecDeque<f32>);
    impl Sink {
        fn pop(&mut self) -> Result<f32, ()> {
            self.0.pop_front().ok_or(())
        }
        fn collect(&mut self, frames: usize, write: impl FnOnce(&mut [f32]) -> usize) {
            let mut out = vec![0.0; frames * 2];
            let n = write(&mut out);
            self.0.extend(&out[..n]);
        }
        fn render(&mut self, m: &mut AudioMixer, frames: usize, deafened: bool) {
            self.collect(frames, |out| m.render(frames, deafened, out));
        }
        fn shared(
            &mut self,
            m: &Mutex<AudioMixer>,
            frames: usize,
            deafened: bool,
            conn: Option<ConnId>,
        ) {
            self.collect(frames, |out| {
                render_shared(m, frames, deafened, conn, out, None)
            });
        }
    }
    fn fixture() -> (AudioMixer, Sink) {
        (AudioMixer::new().unwrap(), Sink::default())
    }
    fn speaker(id: u32, sample: f32) -> UserAudioState {
        let mut u = UserAudioState::new(id).unwrap();
        u.jitter_queue.extend(std::iter::repeat_n(sample, 960));
        u.primed = true;
        u
    }
    #[test]
    fn local_mute_applies_to_buffered_audio_without_a_new_packet() {
        // AUD-03: audio already queued must obey a mute issued afterwards.
        let (mut m, mut c) = fixture();
        m.users.insert(1, speaker(1, 0.4));
        m.set_user_local_volume(1, 0.0);
        assert_eq!(m.user_volume(1), Some(0.0));
        c.render(&mut m, 480, false);
        for _ in 0..960 {
            assert_eq!(c.pop().unwrap(), 0.0);
        }
        // Unmuting is equally immediate, and keeps the packet's own adjustment.
        m.users
            .get_mut(&1)
            .unwrap()
            .jitter_queue
            .extend(std::iter::repeat_n(0.4, 960));
        m.users.get_mut(&1).unwrap().volume_adjustment = 0.5;
        m.set_user_local_volume(1, 1.0);
        c.render(&mut m, 480, false);
        for _ in 0..960 {
            assert!((c.pop().unwrap() - 0.2).abs() < 1e-6);
        }
    }
    #[test]
    fn overlapping_speakers_are_summed_not_concatenated() {
        let (mut m, mut c) = fixture();
        m.users.insert(1, speaker(1, 0.2));
        m.users.insert(2, speaker(2, 0.3));
        c.render(&mut m, 480, false);
        for _ in 0..960 {
            assert!((c.pop().unwrap() - 0.5).abs() < 1e-6);
        }
        c.render(&mut m, 480, true);
        for _ in 0..960 {
            assert_eq!(c.pop().unwrap(), 0.0);
        }
    }
    #[test]
    fn channel_spatialization_produces_distinct_stereo_channels() {
        let (mut m, mut c) = fixture();
        m.spatial = true;
        m.users.insert(1, speaker(1, 0.5));
        c.render(&mut m, 1, false);
        let l = c.pop().unwrap();
        let r = c.pop().unwrap();
        assert!((l - r).abs() > 0.01);
        assert!(l.is_finite() && r.is_finite());
    }
    #[test]
    fn every_transmission_has_a_terminator_even_at_exact_frame_boundary() {
        let (mut m, _) = fixture();
        let packets = m.push_mic_pcm(&[0.1; 960], 0);
        assert_eq!(packets.len(), 1);
        assert!(m.finish_mic_stream().unwrap().is_terminator);
        assert!(m.finish_mic_stream().is_none());
    }
    #[test]
    fn jitter_queue_is_bounded_and_duplicates_do_not_add_audio() {
        let (mut m, _) = fixture();
        let mut encoder =
            opus::Encoder::new(48000, opus::Channels::Mono, opus::Application::Voip).unwrap();
        let mut encoded = [0; 1024];
        let len = encoder.encode_float(&[0.2; 960], &mut encoded).unwrap();
        let mut packet = ServerVoicePacket {
            volume_adjustment: 1.0,
            codec: 4,
            target: 0,
            session_id: 1,
            sequence: 0,
            is_terminator: false,
            opus_payload: encoded[..len].to_vec(),
            positional_data: None,
        };
        for seq in 0..(MAX_QUEUED_PACKETS as u64 + 100) {
            packet.sequence = seq;
            m.process_incoming_voice(packet.clone(), 1.0, false, false);
        }
        assert!(m.users[&1].packets.len() <= MAX_QUEUED_PACKETS);
        let len = m.users[&1].jitter_queue.len();
        m.process_incoming_voice(packet, 1.0, false, false);
        assert_eq!(m.users[&1].jitter_queue.len(), len);
    }
    #[test]
    fn idle_until_voice_arrives_and_again_once_played_out() {
        let mut m = AudioMixer::new().unwrap();
        assert!(m.is_idle());
        let mut encoder =
            opus::Encoder::new(48000, opus::Channels::Mono, opus::Application::Voip).unwrap();
        let mut buffer = [0u8; 1024];
        let size = encoder.encode_float(&[0.2; 960], &mut buffer).unwrap();
        for sequence in [0u64, 2] {
            m.process_incoming_voice(
                ServerVoicePacket {
                    volume_adjustment: 1.0,
                    codec: 4,
                    target: 0,
                    session_id: 1,
                    sequence,
                    is_terminator: sequence == 2,
                    opus_payload: buffer[..size].to_vec(),
                    positional_data: None,
                },
                1.0,
                false,
                false,
            );
        }
        // Queued but not yet primed: not idle (priming needs renders).
        assert!(!m.is_idle());
        std::thread::sleep(Duration::from_millis(15));
        let mut out = vec![0.0; 960];
        let mut renders = 0;
        while !m.is_idle() {
            m.render(480, false, &mut out);
            renders += 1;
            assert!(renders < 50, "the stream must play out");
        }
        assert!(renders >= 4, "two 20 ms packets need four 10 ms renders");
    }

    #[test]
    fn connection_end_lets_a_mid_talk_mixer_go_idle() {
        let (mut m, mut c) = fixture();
        // Cut off mid-talk: talking, primed, its last audio already played.
        let mut cut = speaker(1, 0.3);
        cut.jitter_queue.clear();
        cut.is_talking = true;
        cut.talking_state = TalkingState::Talking;
        cut.last_packet_time = Instant::now() - Duration::from_secs(5);
        m.users.insert(1, cut);
        // Still talking with audio queued: it plays out first.
        let mut tail = speaker(2, 0.2);
        tail.is_talking = true;
        m.users.insert(2, tail);
        c.render(&mut m, 480, false);
        c.render(&mut m, 240, false);
        // No ticker any more: renders alone never end user 1's stream.
        assert!(m.users[&1].primed && !m.is_idle());
        m.end_all_talking();
        assert!(!m.any_talking());
        assert!(!m.users[&1].primed);
        assert_eq!(m.users[&2].talking_state, TalkingState::Passive);
        assert!(m.users[&2].primed, "user 2 still has audio to play");
        let mut renders = 0;
        while !m.is_idle() {
            c.render(&mut m, 480, false);
            renders += 1;
            assert!(renders < 10, "the queued tail must play out");
        }
        assert!(renders >= 1);
    }

    #[test]
    fn tick_demand_follows_talking_and_listener_sources() {
        // Other tests may register positional sources on the global poller.
        let plugin_sources = || crate::plugin_host::positional::current().is_some();
        let mut m = AudioMixer::new().unwrap();
        assert!(!m.any_talking());
        assert_eq!(m.needs_tick(), plugin_sources());

        let mut encoder =
            opus::Encoder::new(48000, opus::Channels::Mono, opus::Application::Voip).unwrap();
        let mut buffer = [0u8; 1024];
        let size = encoder.encode_float(&[0.2; 960], &mut buffer).unwrap();
        let start = m.process_incoming_voice(
            ServerVoicePacket {
                volume_adjustment: 1.0,
                codec: 4,
                target: 0,
                session_id: 7,
                sequence: 0,
                is_terminator: false,
                opus_payload: buffer[..size].to_vec(),
                positional_data: None,
            },
            1.0,
            false,
            false,
        );
        assert_eq!(start, Some((7, true, TalkingState::Talking)));
        assert!(m.any_talking() && m.needs_tick());
        // Talking ends by timeout only after TALKING_TIMEOUT.
        assert!(m.check_talking_timeouts().is_empty());
        std::thread::sleep(TALKING_TIMEOUT + Duration::from_millis(20));
        assert_eq!(
            m.check_talking_timeouts(),
            vec![(7, false, TalkingState::Passive)]
        );
        assert!(!m.any_talking());

        // Manual listener: polled while set, and once more after it is
        // cleared so the listener (and the advertised context) is reset.
        m.manual_listener = Some(crate::positional::LinkFrame {
            avatar: [0.0; 3],
            camera: [0.0; 3],
            front: [0.0, 0.0, 1.0],
            top: [0.0, 1.0, 0.0],
            context: b"Manual placement\0x".to_vec(),
            identity: String::new(),
        });
        assert!(m.needs_listener_poll());
        assert!(m.poll_link().is_some());
        m.manual_listener = None;
        assert!(
            m.needs_listener_poll(),
            "a stale listener needs one more poll"
        );
        let context = m.poll_link();
        if crate::plugin_host::positional::current().is_none() {
            assert_eq!(context, None);
            assert!(m.listener.is_none());
        }
        assert_eq!(
            m.needs_listener_poll(),
            m.listener.is_some() || plugin_sources()
        );
    }

    #[test]
    fn reordered_packets_are_decoded_in_sequence_and_gaps_use_concealment() {
        let (mut mixer, mut output) = fixture();
        let mut encoder =
            opus::Encoder::new(48000, opus::Channels::Mono, opus::Application::Voip).unwrap();
        let mut buffer = [0u8; 1024];
        let size = encoder.encode_float(&[0.2; 960], &mut buffer).unwrap();
        for sequence in [0, 4, 2] {
            mixer.process_incoming_voice(
                ServerVoicePacket {
                    volume_adjustment: 1.0,
                    codec: 4,
                    target: 0,
                    session_id: 1,
                    sequence,
                    is_terminator: false,
                    opus_payload: buffer[..size].to_vec(),
                    positional_data: None,
                },
                1.0,
                false,
                false,
            );
        }
        assert_eq!(
            mixer.users[&1].packets.keys().copied().collect::<Vec<_>>(),
            vec![0, 2, 4]
        );
        let user = mixer.users.get_mut(&1).unwrap();
        user.primed = true;
        user.sequence = Some(0);
        output.render(&mut mixer, 2880, false);
        assert_eq!(mixer.users[&1].sequence, Some(6));
        // Nothing queued: the wait is bridged, but packet 6 can still play.
        output.render(&mut mixer, 960, false);
        assert_eq!(mixer.users[&1].sequence, Some(6));
        assert_eq!(mixer.users[&1].stalled, 960);
        assert!(output.pop().is_ok());
    }
    #[test]
    fn stereo_senders_keep_left_and_right_apart() {
        let (mut mixer, mut output) = fixture();
        let mut encoder =
            opus::Encoder::new(48000, opus::Channels::Stereo, opus::Application::Audio).unwrap();
        let _ = encoder.set_bitrate(opus::Bitrate::Bits(128000));
        // Left: 440 Hz tone, right: silence.
        let mut frame = [0.0f32; 960 * 2];
        let mut buffer = [0u8; 1500];
        for sequence in 0..6u64 {
            for i in 0..960 {
                let t = (sequence as usize * 960 + i) as f32 / 48000.0;
                frame[i * 2] = (t * 440.0 * std::f32::consts::TAU).sin() * 0.5;
                frame[i * 2 + 1] = 0.0;
            }
            let size = encoder.encode_float(&frame, &mut buffer).unwrap();
            assert_eq!(opus_packet_channels(&buffer[..size]), 2);
            mixer.process_incoming_voice(
                ServerVoicePacket {
                    volume_adjustment: 1.0,
                    codec: 4,
                    target: 0,
                    session_id: 1,
                    sequence: sequence * 2,
                    is_terminator: false,
                    opus_payload: buffer[..size].to_vec(),
                    positional_data: None,
                },
                1.0,
                false,
                false,
            );
        }
        assert_eq!(mixer.users[&1].channels, 2);
        let user = mixer.users.get_mut(&1).unwrap();
        user.primed = true;
        user.sequence = Some(0);
        output.render(&mut mixer, 960 * 5, false);
        let (mut left, mut right) = (0.0f32, 0.0f32);
        let mut i = 0;
        while let Ok(sample) = output.pop() {
            if i % 2 == 0 {
                left += sample * sample;
            } else {
                right += sample * sample;
            }
            i += 1;
        }
        assert_eq!(i, 960 * 5 * 2);
        assert!(left > 100.0 * right.max(1e-6), "left={left} right={right}");
    }
    #[test]
    fn packets_behind_the_play_position_are_dropped() {
        let (mut mixer, mut output) = fixture();
        let mut encoder =
            opus::Encoder::new(48000, opus::Channels::Mono, opus::Application::Voip).unwrap();
        let mut buffer = [0u8; 1024];
        let size = encoder.encode_float(&[0.2; 960], &mut buffer).unwrap();
        // 20 ms frames numbered one per packet: after 0 plays, 1 is behind
        // the play position (2) and must not linger in the queue.
        for sequence in [0, 1, 2] {
            mixer.process_incoming_voice(
                ServerVoicePacket {
                    volume_adjustment: 1.0,
                    codec: 4,
                    target: 0,
                    session_id: 1,
                    sequence,
                    is_terminator: false,
                    opus_payload: buffer[..size].to_vec(),
                    positional_data: None,
                },
                1.0,
                false,
                false,
            );
        }
        let user = mixer.users.get_mut(&1).unwrap();
        user.primed = true;
        user.sequence = Some(0);
        output.render(&mut mixer, 1920, false);
        assert!(mixer.users[&1].packets.is_empty());
    }
    #[test]
    fn encoder_respects_server_budget_and_packet_duration() {
        let (mut mixer, _) = fixture();
        mixer.configure_quality(96000, 10, true);
        assert_eq!(mixer.push_mic_pcm(&[0.1; 960], 0).len(), 2);
        mixer.finish_mic_stream();
        // At 32 kbit/s, 10 ms packets would be all overhead: 40 ms are used.
        mixer.set_server_bandwidth(32000);
        assert_eq!(mixer.quality().packet_ms, 40);
        assert_eq!(mixer.quality().requested_packet_ms, 10);
        assert!(mixer.quality().within_server_limit);
        assert_eq!(mixer.push_mic_pcm(&[0.1; 1920], 0).len(), 1);
        // The limit is lifted: back to the requested duration.
        mixer.set_server_bandwidth(0);
        assert_eq!(mixer.quality().packet_ms, 10);
        assert_eq!(mixer.bitrate(), 96000);
    }
    /// AUD-01: what goes over the wire (as Murmur counts it) stays within
    /// every achievable limit under sustained speech, in both framings.
    #[test]
    fn sustained_voice_stays_within_low_server_limits() {
        use crate::voice_packet::encode_client_voice_versioned;
        let noise: Vec<f32> = {
            use rand::{RngExt, SeedableRng};
            let mut rng = rand::rngs::StdRng::seed_from_u64(3);
            (0..48000 * 3)
                .map(|_| rng.random_range(-0.4..0.4))
                .collect()
        };
        for modern in [false, true] {
            for positional in [false, true] {
                for limit in [14_000u32, 16_000, 24_000, 32_000, 48_000, 72_000] {
                    let (mut m, _) = fixture();
                    if positional {
                        m.listener = Some(crate::positional::LinkFrame {
                            avatar: [1.0, 2.0, 3.0],
                            camera: [0.0; 3],
                            front: [0.0, 0.0, 1.0],
                            top: [0.0, 1.0, 0.0],
                            context: vec![1],
                            identity: String::new(),
                        });
                    }
                    m.set_modern_framing(modern);
                    m.configure_quality(96000, 10, true);
                    m.set_server_bandwidth(limit);
                    let q = m.quality();
                    let sent: usize = m
                        .push_mic_pcm(&noise, 0)
                        .into_iter()
                        .map(|p| 32 + encode_client_voice_versioned(p, modern).len())
                        .sum();
                    let bps = sent as f64 * 8.0 / 3.0;
                    assert_eq!(
                        q.within_server_limit,
                        q.bitrate + m.packet_overhead() * 8 * 100 / (q.packet_ms / 10) <= limit
                    );
                    if q.within_server_limit {
                        assert!(
                            bps <= limit as f64 * 1.02,
                            "{bps} bit/s over {limit} ({q:?}, modern {modern})"
                        );
                    }
                }
            }
        }
        // An impossible limit is reported instead of silently exceeded.
        let (mut m, _) = fixture();
        m.set_server_bandwidth(8000);
        assert!(!m.quality().within_server_limit);
        assert_eq!(m.quality().packet_ms, 60);
    }

    /// AUD-04: a target change closes the old stream before the new one.
    #[test]
    fn changing_the_target_terminates_the_old_stream() {
        let (mut m, _) = fixture();
        // 10 ms are left over in the accumulator when the target changes.
        let mut sent = m.push_mic_pcm(&[0.3; 960 + 480], 0);
        sent.extend(m.push_mic_pcm(&[0.3; 960], 5));
        sent.extend(m.finish_mic_stream());
        let got: Vec<_> = sent
            .iter()
            .map(|p| (p.target, p.is_terminator, p.sequence))
            .collect();
        assert_eq!(
            got,
            [(0, false, 0), (0, true, 2), (5, false, 4), (5, true, 6)]
        );
    }

    // -- jitter recovery (AUD-02) ------------------------------------------

    /// A sender of recognizable frames: 20 ms packets of a constant tone.
    struct Sender {
        encoder: opus::Encoder,
        frame: usize,
        sequence: u64,
    }
    impl Sender {
        fn new() -> Self {
            Self {
                encoder: opus::Encoder::new(48000, opus::Channels::Mono, opus::Application::Voip)
                    .unwrap(),
                frame: 960,
                sequence: 0,
            }
        }
        fn next(&mut self) -> ServerVoicePacket {
            let tone: Vec<f32> = (0..self.frame)
                .map(|i| (i as f32 * 500.0 * std::f32::consts::TAU / 48000.0).sin() * 0.3)
                .collect();
            let mut buffer = [0u8; 1024];
            let size = self.encoder.encode_float(&tone, &mut buffer).unwrap();
            let sequence = self.sequence;
            self.sequence = self.sequence.saturating_add((self.frame / 480) as u64);
            ServerVoicePacket {
                volume_adjustment: 1.0,
                codec: 4,
                target: 0,
                session_id: 1,
                sequence,
                is_terminator: false,
                opus_payload: buffer[..size].to_vec(),
                positional_data: None,
            }
        }
    }
    fn deliver(m: &mut AudioMixer, packet: ServerVoicePacket) {
        m.process_incoming_voice(packet, 1.0, false, false);
    }
    /// Start playback now instead of after the wall-clock priming delay.
    fn prime(m: &mut AudioMixer) {
        let u = m.users.get_mut(&1).unwrap();
        u.primed = true;
        u.sequence = u.packets.first_key_value().map(|(&s, _)| s);
    }
    fn rms(c: &mut Sink) -> f32 {
        let (mut sum, mut n) = (0.0, 0);
        while let Ok(s) = c.pop() {
            sum += s * s;
            n += 1;
        }
        (sum / n.max(1) as f32).sqrt()
    }

    #[test]
    fn a_delay_step_does_not_lose_the_packets_that_follow() {
        let (mut m, mut c) = fixture();
        let mut tx = Sender::new();
        deliver(&mut m, tx.next());
        prime(&mut m);
        c.render(&mut m, 960, false);
        // The network now delivers everything 20 ms later than before.
        c.render(&mut m, 960, false);
        rms(&mut c);
        for i in 0..20 {
            deliver(&mut m, tx.next());
            assert_eq!(m.users[&1].packets.len(), 1, "packet {i} was refused");
            c.render(&mut m, 960, false);
            assert!(m.users[&1].packets.is_empty());
        }
        assert!(rms(&mut c) > 0.1);
    }

    #[test]
    fn audio_lost_during_a_stall_is_not_concealed_twice() {
        let (mut m, mut c) = fixture();
        let mut tx = Sender::new();
        deliver(&mut m, tx.next());
        prime(&mut m);
        // One packet plays, then 40 ms pass with nothing queued...
        c.render(&mut m, 960 * 3, false);
        // ...because two packets were lost. The third plays right away.
        tx.next();
        tx.next();
        deliver(&mut m, tx.next());
        c.render(&mut m, 960, false);
        assert_eq!(m.users[&1].sequence, Some(8));
        assert!(m.users[&1].jitter_queue.is_empty());
    }

    #[test]
    fn a_long_stall_goes_silent_and_recovers() {
        let (mut m, mut c) = fixture();
        let mut tx = Sender::new();
        deliver(&mut m, tx.next());
        prime(&mut m);
        c.render(&mut m, 960, false);
        rms(&mut c);
        // 100 ms of concealment at most, then silence.
        c.render(&mut m, MAX_STALL, false);
        rms(&mut c);
        c.render(&mut m, 4800, false);
        assert_eq!(rms(&mut c), 0.0);
        // 10 packets (200 ms) went missing; live audio resumes at once.
        for _ in 0..10 {
            tx.next();
        }
        deliver(&mut m, tx.next());
        c.render(&mut m, 960, false);
        assert_eq!(m.users[&1].sequence, Some(24));
        assert!(m.users[&1].jitter_queue.is_empty());
    }

    #[test]
    fn delay_from_a_fast_sender_clock_is_skipped() {
        let (mut m, mut c) = fixture();
        let mut tx = Sender::new();
        for _ in 0..3 {
            deliver(&mut m, tx.next());
        }
        prime(&mut m);
        // 1% fast: one extra packet per 100. Unbounded, a minute would add
        // 600 ms of delay.
        let mut worst = 0;
        for i in 0..3000 {
            deliver(&mut m, tx.next());
            if i % 100 == 0 {
                deliver(&mut m, tx.next());
            }
            c.render(&mut m, 960, false);
            worst = worst.max(m.users[&1].depth());
        }
        assert!(worst < 48 * 160, "delay grew to {} ms", worst / 48);
        // Skipping never interrupts the sound.
        assert!(rms(&mut c) > 0.15);
    }

    #[test]
    fn a_slow_sender_clock_keeps_playing() {
        let (mut m, mut c) = fixture();
        let mut tx = Sender::new();
        for _ in 0..2 {
            deliver(&mut m, tx.next());
        }
        prime(&mut m);
        let mut refused = 0;
        for i in 0..2000 {
            if i % 100 != 0 {
                let before = m.users[&1].packets.len();
                deliver(&mut m, tx.next());
                refused += usize::from(m.users[&1].packets.len() == before);
            }
            c.render(&mut m, 960, false);
        }
        assert_eq!(refused, 0);
        assert!(rms(&mut c) > 0.15);
    }

    #[test]
    fn duration_changes_and_loss_keep_the_timeline() {
        let (mut m, mut c) = fixture();
        let mut tx = Sender::new();
        let mut last = 0;
        for (i, frame) in [960, 480, 2880, 1920, 480, 480, 960, 2880, 960]
            .into_iter()
            .enumerate()
        {
            tx.frame = frame;
            let packet = tx.next();
            last = tx.sequence;
            if i != 2 && i != 5 {
                deliver(&mut m, packet);
            }
        }
        prime(&mut m);
        // Exactly the sent duration is played, losses included.
        for _ in 0..last {
            c.render(&mut m, 480, false);
        }
        assert_eq!(m.users[&1].sequence, Some(last));
        assert_eq!(m.users[&1].stalled, 0);
        assert!(m.users[&1].jitter_queue.is_empty());
    }

    #[test]
    fn a_restarted_sequence_plays_as_a_new_stream() {
        let (mut m, mut c) = fixture();
        let mut tx = Sender::new();
        tx.sequence = 100_000;
        deliver(&mut m, tx.next());
        prime(&mut m);
        c.render(&mut m, 960, false);
        // No terminator arrived, and the sender counts from zero again.
        tx.sequence = 0;
        deliver(&mut m, tx.next());
        assert_eq!(m.users[&1].packets.len(), 1);
        prime(&mut m);
        rms(&mut c);
        c.render(&mut m, 960, false);
        assert!(rms(&mut c) > 0.1);
        // A packet that is merely late stays out.
        tx.sequence = 0;
        deliver(&mut m, tx.next());
        assert!(m.users[&1].packets.is_empty());
    }

    #[test]
    fn extreme_sequences_neither_panic_nor_hang() {
        for start in [u64::MAX, u64::MAX - 1, u64::MAX - 7, 1 << 63] {
            let (mut m, mut c) = fixture();
            let mut tx = Sender::new();
            tx.sequence = start;
            for _ in 0..6 {
                deliver(&mut m, tx.next());
            }
            prime(&mut m);
            c.render(&mut m, 4800, false);
            tx.sequence = 3;
            deliver(&mut m, tx.next());
            prime(&mut m);
            c.render(&mut m, 960, false);
            assert_eq!(m.users[&1].sequence, Some(5));
            assert!(m.users[&1].jitter_ewma <= 200.0);
        }
    }

    #[test]
    fn undecodable_packets_do_not_stop_the_stream() {
        let (mut m, mut c) = fixture();
        let mut tx = Sender::new();
        for i in 0..5 {
            let mut packet = tx.next();
            if i == 1 || i == 2 {
                packet.opus_payload = vec![0xFF; 3];
            }
            deliver(&mut m, packet);
        }
        prime(&mut m);
        c.render(&mut m, 960 * 3, false);
        assert_eq!(m.users[&1].sequence, Some(10));
    }

    #[test]
    fn streams_are_capped_and_leave_with_their_user() {
        let (mut m, _) = fixture();
        let mut tx = Sender::new();
        for id in 0..MAX_STREAMS as u32 + 5 {
            let mut packet = tx.next();
            packet.session_id = id;
            deliver(&mut m, packet);
        }
        assert_eq!(m.users.len(), MAX_STREAMS);
        m.remove_user(7);
        assert!(!m.users.contains_key(&7));
        // Audio received while nothing played is dropped, not replayed.
        m.discard_incoming();
        assert!(m.is_idle());
    }

    // -- three-phase render and plugin hooks ---------------------------------

    use crate::plugin_host::audio_hooks::{install_for_test, HookTarget};
    use crate::plugin_host::connections::HostConnection;
    use crate::plugin_host::dispatcher::plugin_main;
    use crate::plugin_host::ids::PluginId;
    use crate::plugin_host::loader::{self, fixtures::build, Library};
    use crate::plugin_host::testing::{fake_lock, FakeConnection};
    use crate::plugin_host::{manager, Activation, LoadedPlugin};
    use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
    use std::sync::Arc;

    static UNDER_TEST: AtomicPtr<Mutex<AudioMixer>> = AtomicPtr::new(std::ptr::null_mut());
    static LOCK_WAS_FREE: AtomicBool = AtomicBool::new(false);

    unsafe extern "C" fn probe_source(
        p: *mut f32,
        n: u32,
        _c: u16,
        _r: u32,
        _s: bool,
        _u: u32,
    ) -> bool {
        let m = &*UNDER_TEST.load(Ordering::SeqCst);
        LOCK_WAS_FREE.store(m.try_lock().is_ok(), Ordering::SeqCst);
        for i in 0..n as usize {
            *p.add(i) *= 0.5;
        }
        true
    }

    #[test]
    fn hooks_run_outside_the_mixer_lock_and_change_the_mix() {
        let _g = fake_lock();
        let (mut m, mut c) = fixture();
        m.users.insert(1, speaker(1, 0.4));
        let mixer: &'static Mutex<AudioMixer> = Box::leak(Box::new(Mutex::new(m)));
        UNDER_TEST.store(mixer as *const _ as *mut _, Ordering::SeqCst);
        install_for_test(vec![HookTarget {
            plugin: PluginId(900),
            conn: 77,
            input: None,
            source: Some(probe_source),
            output: None,
            budget: Arc::default(),
        }]);
        c.shared(mixer, 480, false, Some(ConnId(77)));
        assert!(LOCK_WAS_FREE.load(Ordering::SeqCst));
        for _ in 0..960 {
            assert!((c.pop().unwrap() - 0.2).abs() < 1e-6);
        }
        // Another connection's audio is not hooked.
        mixer
            .lock()
            .unwrap()
            .users
            .get_mut(&1)
            .unwrap()
            .jitter_queue
            .extend(std::iter::repeat_n(0.4, 480));
        c.shared(mixer, 480, false, Some(ConnId(78)));
        for _ in 0..960 {
            assert!((c.pop().unwrap() - 0.4).abs() < 1e-6);
        }
        install_for_test(vec![]);
    }

    #[test]
    fn deafened_and_non_finite_hook_output_is_silenced() {
        let (mut m, mut c) = fixture();
        m.users.insert(1, speaker(1, 0.4));
        let f = m.render_decode(480);
        assert_eq!(f.active().len(), 1);
        assert_eq!(f.active()[0].len, 480);
        assert_eq!(f.active()[0].session, 1);
        assert!(!m.users[&1].is_talking);
        assert!(f.active()[0].is_speech);
        m.render_mix(&f);
        m.recycle(f);
        let mut mix = m.take_mix();
        assert_eq!(mix.len(), 960);
        mix[0] = f32::NAN;
        c.collect(480, |out| m.push_output(mix, false, out));
        assert_eq!(c.pop().unwrap(), 0.0);
        for _ in 1..960 {
            assert!((c.pop().unwrap() - 0.4).abs() < 1e-6);
        }
        m.users
            .get_mut(&1)
            .unwrap()
            .jitter_queue
            .extend(std::iter::repeat_n(0.4, 480));
        c.shared(&Mutex::new(m), 480, true, None);
        for _ in 0..960 {
            assert_eq!(c.pop().unwrap(), 0.0);
        }
    }

    struct Fixture {
        plugin: Arc<LoadedPlugin>,
        lib: Arc<Library>,
        conn: ConnId,
        _fake: Arc<FakeConnection>,
    }

    impl Fixture {
        fn counter(&self, name: &str) -> i32 {
            let c = std::ffi::CString::new(name).unwrap();
            // SAFETY: fixture exports `int name(void)`.
            unsafe {
                let p = libc::dlsym(self.lib.handle as *mut libc::c_void, c.as_ptr());
                assert!(!p.is_null(), "{name}");
                let f: unsafe extern "C" fn() -> i32 = std::mem::transmute(p);
                f()
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = manager().deactivate(self.plugin.id);
        }
    }

    fn hook_fixture(source: &str, variant: &str) -> Fixture {
        let m = manager();
        let fake = FakeConnection::new();
        fake.update(|s| s.synchronized = true);
        let dyn_conn: Arc<dyn HostConnection> = fake.clone();
        let conn = m.connections.register(&dyn_conn, 1);
        let lib = loader::open(&build(source, variant, &[])).unwrap();
        let symbols = loader::resolve(&lib).unwrap();
        let key = format!("test:{variant}");
        let plugin = m
            .activate(Activation {
                key: key.clone(),
                path: lib.realpath.clone(),
                symbols,
                library: Some(Arc::clone(&lib)),
                granted_caps: 0,
                extension_allowed: false,
                positional_enabled: false,
                keyboard_enabled: false,
                audio_hooks_enabled: true,
                binding: crate::plugin_host::binding::BindingPolicy::BoundConnection,
                follow_focus: false,
            })
            .unwrap();
        if plugin.audio_connection() != Some(conn) {
            m.bind_to_connection(&key, conn).unwrap();
            plugin_main().call_api(|| ()).unwrap();
        }
        assert_eq!(plugin.audio_connection(), Some(conn));
        Fixture {
            plugin,
            lib,
            conn,
            _fake: fake,
        }
    }

    #[test]
    fn audio_invert_fixture_inverts_input_sources_and_output() {
        let _g = fake_lock();
        let fx = hook_fixture("audio_invert.c", "audio_invert");
        // onAudioInput: 16-bit mono 48 kHz, only for the bound connection.
        let mut mic = vec![0.5f32; 960];
        AudioMixer::process_capture(Some(ConnId(fx.conn.raw() + 1000)), &mut mic, true);
        assert_eq!(fx.counter("fixture_input_calls"), 0);
        AudioMixer::process_capture(None, &mut mic, true);
        assert_eq!(mic[0], 0.5);
        AudioMixer::process_capture(Some(fx.conn), &mut mic, true);
        assert_eq!(fx.counter("fixture_input_calls"), 1);
        assert_eq!(fx.counter("fixture_last_frames"), 960);
        assert_eq!(fx.counter("fixture_last_channels"), 1);
        assert_eq!(fx.counter("fixture_last_rate"), 48000);
        assert_eq!(fx.counter("fixture_last_speech"), 1);
        assert!(mic.iter().all(|&s| (s + 0.5).abs() < 1e-3), "{}", mic[0]);

        // onAudioSourceFetched negates the user, onAudioOutputAboutToPlay the
        // mix: a lone speaker comes out twice inverted, a source alone once.
        let (mut m, mut c) = fixture();
        m.users.insert(9, speaker(9, 0.4));
        let mixer = Mutex::new(m);
        c.shared(&mixer, 480, false, Some(fx.conn));
        assert_eq!(fx.counter("fixture_source_calls"), 1);
        assert_eq!(fx.counter("fixture_last_user"), 9);
        // Buffered speech of a user no longer flagged talking is still speech
        // (Mumble passes isSpeech = true for every user source).
        assert_eq!(fx.counter("fixture_last_speech"), 1);
        assert_eq!(fx.counter("fixture_output_calls"), 1);
        assert_eq!(fx.counter("fixture_last_frames"), 480);
        assert_eq!(fx.counter("fixture_last_channels"), 2);
        for _ in 0..960 {
            assert!((c.pop().unwrap() - 0.4).abs() < 1e-6);
        }
        let mut pcm = [0.25f32; 4];
        assert!(crate::plugin_host::audio_hooks::on_audio_source_fetched(
            fx.conn, &mut pcm, 1, 48000, true, 9
        ));
        assert_eq!(pcm, [-0.25; 4]);
        // Silence (no primed users) still reaches the output hook.
        c.shared(&mixer, 480, false, Some(fx.conn));
        assert_eq!(fx.counter("fixture_output_calls"), 2);
        // Toggling the audio-hook switch removes it.
        fx.plugin.set_audio_hooks_enabled(false);
        // Off plugin-main the rebuild is posted to plugin-main; flush it.
        plugin_main().call_api(|| ()).unwrap();
        c.shared(&mixer, 480, false, Some(fx.conn));
        assert_eq!(fx.counter("fixture_output_calls"), 2);
        fx.plugin.set_audio_hooks_enabled(true);
        plugin_main().call_api(|| ()).unwrap();
        c.shared(&mixer, 480, false, Some(fx.conn));
        assert_eq!(fx.counter("fixture_output_calls"), 3);
        // Disabled plugins are dropped from the hook list.
        let id = fx.plugin.id;
        drop(fx);
        assert!(crate::plugin_host::audio_hooks::budget(id).is_none());
    }

    #[test]
    fn sleeping_fixture_is_bypassed_after_repeated_overruns() {
        use crate::plugin_host::audio_hooks::{budget, OVERRUN_LIMIT};
        let _g = fake_lock();
        let fx = hook_fixture("audio_sleep.c", "audio_sleep");
        let (m, mut c) = fixture();
        let mixer = Mutex::new(m);
        for _ in 0..OVERRUN_LIMIT {
            c.shared(&mixer, 480, false, Some(fx.conn));
            while c.pop().is_ok() {}
        }
        assert!(budget(fx.plugin.id).unwrap().bypassed());
        assert_eq!(fx.counter("fixture_calls"), OVERRUN_LIMIT as i32);
        // Bypassed: no further calls and the mix is untouched (no +0.25).
        c.shared(&mixer, 480, false, Some(fx.conn));
        for _ in 0..960 {
            assert_eq!(c.pop().unwrap(), 0.0);
        }
        let mut mic = vec![0.1f32; 960];
        AudioMixer::process_capture(Some(fx.conn), &mut mic, true);
        assert_eq!(fx.counter("fixture_calls"), OVERRUN_LIMIT as i32);
        // Binding changes keep the bypass (budget survives refresh).
        crate::plugin_host::audio_hooks::refresh();
        plugin_main().call_api(|| ()).unwrap();
        assert!(budget(fx.plugin.id).unwrap().bypassed());
    }

    #[test]
    fn no_hook_runs_during_or_after_mumble_shutdown() {
        use std::sync::atomic::AtomicBool;
        let _g = fake_lock();
        let fx = hook_fixture("audio_sleep.c", "audio_sleep_shutdown");
        let conn = fx.conn;
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                let (m, mut c) = fixture();
                let mixer = Mutex::new(m);
                let mut mic = vec![0.1f32; 480];
                while !stop.load(Ordering::SeqCst) {
                    c.shared(&mixer, 480, false, Some(conn));
                    AudioMixer::process_capture(Some(conn), &mut mic, true);
                    while c.pop().is_ok() {}
                }
            })
        };
        // Deactivate while a 10 ms hook is executing on the worker.
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while fx.counter("fixture_in_hook") == 0 {
            assert!(Instant::now() < deadline, "hook never ran");
            std::thread::yield_now();
        }
        manager().deactivate(fx.plugin.id).unwrap();
        // Keep rendering with whatever snapshot the worker holds.
        std::thread::sleep(std::time::Duration::from_millis(50));
        stop.store(true, Ordering::SeqCst);
        worker.join().unwrap();
        assert!(fx.counter("fixture_calls") >= 1);
        assert_eq!(fx.counter("fixture_shutdown_during_hook"), 0);
        assert_eq!(fx.counter("fixture_calls_after_shutdown"), 0);
        assert!(crate::plugin_host::audio_hooks::budget(fx.plugin.id).is_none());
    }

    unsafe extern "C" fn fast_input_hook(
        _p: *mut i16,
        _n: u32,
        _c: u16,
        _r: u32,
        _s: bool,
    ) -> bool {
        false
    }
    unsafe extern "C" fn sleepy_output_hook(_p: *mut f32, _n: u32, _c: u16, _r: u32) -> bool {
        std::thread::sleep(std::time::Duration::from_millis(3));
        false
    }

    #[test]
    fn fast_input_hook_cannot_keep_a_slow_output_hook_alive() {
        use crate::plugin_host::audio_hooks::OVERRUN_LIMIT;
        let _g = fake_lock();
        let budget = Arc::default();
        install_for_test(vec![HookTarget {
            plugin: PluginId(901),
            conn: 79,
            input: Some(fast_input_hook),
            source: None,
            output: Some(sleepy_output_hook),
            budget: Arc::clone(&budget),
        }]);
        let (m, mut c) = fixture();
        let mixer = Mutex::new(m);
        let mut mic = vec![0.1f32; 480];
        for _ in 0..OVERRUN_LIMIT {
            AudioMixer::process_capture(Some(ConnId(79)), &mut mic, true);
            c.shared(&mixer, 480, false, Some(ConnId(79)));
            AudioMixer::process_capture(Some(ConnId(79)), &mut mic, false);
            while c.pop().is_ok() {}
        }
        let b: &crate::plugin_host::audio_hooks::HookBudget = &budget;
        assert!(b.bypassed());
        install_for_test(vec![]);
    }

    #[test]
    #[ignore = "A benchmark: prints a time, checks nothing. Run it with --release --ignored --nocapture"]
    fn render_cost_for_ten_simultaneous_speakers() {
        let (mut m, mut c) = fixture();
        m.spatial = true;
        for id in 1..=10 {
            m.users.insert(id, speaker(id, 0.02));
        }
        let start = Instant::now();
        for _ in 0..500 {
            for u in m.users.values_mut() {
                u.jitter_queue.extend(std::iter::repeat_n(0.02, 480));
            }
            c.render(&mut m, 480, false);
            while c.pop().is_ok() {}
        }
        eprintln!(
            "10-speaker stereo mixer: {:?} for 5 seconds of audio",
            start.elapsed()
        );
    }
}
