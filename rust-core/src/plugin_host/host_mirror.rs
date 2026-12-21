//! Lock-free copies of values Swift owns.
//!
//! Swift is the source of truth for audio settings, self mute/deaf, local
//! mutes and the transmission mode. It pushes every change through the
//! `PluginManagerFfi` mirror setters; Mumble API code reads them here without
//! locks or round trips. Requests that *change* a value (e.g.
//! `requestLocalUserMute`) are written back through the UI delegate and only
//! land here once Swift echoes them via a setter.
//!
//! The focused connection is not mirrored here: it lives in
//! [`super::connections::ConnectionRegistry`].

use super::connections::ConnId;
use super::mumble_ffi::{SettingsKey, TransmissionMode};
use arc_swap::ArcSwap;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;

/// An `f64` stored in an `AtomicU64`.
#[derive(Debug)]
struct AtomicF64(AtomicU64);

impl AtomicF64 {
    fn new(v: f64) -> Self {
        Self(AtomicU64::new(v.to_bits()))
    }
    fn get(&self) -> f64 {
        f64::from_bits(self.0.load(Ordering::Relaxed))
    }
    fn set(&self, v: f64) {
        self.0.store(v.to_bits(), Ordering::Relaxed)
    }
}

/// Value of a Mumble setting key, typed as upstream types it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SettingValue {
    Int(i64),
    Double(f64),
}

/// The mirror. All accessors are wait-free.
#[derive(Debug)]
pub struct HostMirror {
    transmission_mode: AtomicI32,
    /// Voice hold in Mumble units (10 ms frames), as `getMumbleSetting_int` reports.
    voice_hold: AtomicI64,
    vad_silence_threshold: AtomicF64,
    vad_speech_threshold: AtomicF64,
    pa_minimum_distance: AtomicF64,
    pa_maximum_distance: AtomicF64,
    pa_bloom: AtomicF64,
    pa_minimum_volume: AtomicF64,
    self_mute: AtomicBool,
    self_deaf: AtomicBool,
    /// Mumble's single global microphone-activation override flag.
    mic_activation_override: AtomicBool,
    local_mutes: ArcSwap<HashSet<(ConnId, u32)>>,
}

impl Default for HostMirror {
    fn default() -> Self {
        // Mumble 1.5 defaults.
        Self {
            transmission_mode: AtomicI32::new(TransmissionMode::VOICE_ACTIVATION),
            voice_hold: AtomicI64::new(50),
            vad_silence_threshold: AtomicF64::new(0.25),
            vad_speech_threshold: AtomicF64::new(0.5),
            pa_minimum_distance: AtomicF64::new(1.0),
            pa_maximum_distance: AtomicF64::new(15.0),
            pa_bloom: AtomicF64::new(0.5),
            pa_minimum_volume: AtomicF64::new(0.8),
            self_mute: AtomicBool::new(false),
            self_deaf: AtomicBool::new(false),
            mic_activation_override: AtomicBool::new(false),
            local_mutes: ArcSwap::from_pointee(HashSet::new()),
        }
    }
}

impl HostMirror {
    pub fn new() -> Self {
        Self::default()
    }

    // -- transmission -------------------------------------------------------

    /// `MUMBLE_TM_*`.
    pub fn transmission_mode(&self) -> i32 {
        self.transmission_mode.load(Ordering::Relaxed)
    }
    pub fn set_transmission_mode(&self, mode: i32) {
        self.transmission_mode.store(mode, Ordering::Relaxed)
    }

    // -- settings -----------------------------------------------------------

    pub fn voice_hold(&self) -> i64 {
        self.voice_hold.load(Ordering::Relaxed)
    }
    pub fn set_voice_hold(&self, frames: i64) {
        self.voice_hold.store(frames, Ordering::Relaxed)
    }
    pub fn vad_thresholds(&self) -> (f64, f64) {
        (
            self.vad_silence_threshold.get(),
            self.vad_speech_threshold.get(),
        )
    }
    pub fn set_vad_thresholds(&self, silence: f64, speech: f64) {
        self.vad_silence_threshold.set(silence);
        self.vad_speech_threshold.set(speech);
    }
    /// `(minimum distance, maximum distance, bloom, minimum volume)`.
    pub fn positional_settings(&self) -> (f64, f64, f64, f64) {
        (
            self.pa_minimum_distance.get(),
            self.pa_maximum_distance.get(),
            self.pa_bloom.get(),
            self.pa_minimum_volume.get(),
        )
    }
    pub fn set_positional_settings(
        &self,
        min_distance: f64,
        max_distance: f64,
        bloom: f64,
        min_volume: f64,
    ) {
        self.pa_minimum_distance.set(min_distance);
        self.pa_maximum_distance.set(max_distance);
        self.pa_bloom.set(bloom);
        self.pa_minimum_volume.set(min_volume);
    }

    /// Typed value for a `MUMBLE_SK_*` key; `None` for unknown keys.
    pub fn setting(&self, key: i32) -> Option<SettingValue> {
        Some(match key {
            SettingsKey::AUDIO_INPUT_VOICE_HOLD => SettingValue::Int(self.voice_hold()),
            SettingsKey::AUDIO_INPUT_VAD_SILENCE_THRESHOLD => {
                SettingValue::Double(self.vad_silence_threshold.get())
            }
            SettingsKey::AUDIO_INPUT_VAD_SPEECH_THRESHOLD => {
                SettingValue::Double(self.vad_speech_threshold.get())
            }
            SettingsKey::AUDIO_OUTPUT_PA_MINIMUM_DISTANCE => {
                SettingValue::Double(self.pa_minimum_distance.get())
            }
            SettingsKey::AUDIO_OUTPUT_PA_MAXIMUM_DISTANCE => {
                SettingValue::Double(self.pa_maximum_distance.get())
            }
            SettingsKey::AUDIO_OUTPUT_PA_BLOOM => SettingValue::Double(self.pa_bloom.get()),
            SettingsKey::AUDIO_OUTPUT_PA_MINIMUM_VOLUME => {
                SettingValue::Double(self.pa_minimum_volume.get())
            }
            _ => return None,
        })
    }

    /// Store a setting value as Swift echoed it. Returns false for an unknown
    /// key or a type mismatch.
    pub fn store_setting(&self, key: i32, value: SettingValue) -> bool {
        match (key, value) {
            (SettingsKey::AUDIO_INPUT_VOICE_HOLD, SettingValue::Int(v)) => self.set_voice_hold(v),
            (SettingsKey::AUDIO_INPUT_VAD_SILENCE_THRESHOLD, SettingValue::Double(v)) => {
                self.vad_silence_threshold.set(v)
            }
            (SettingsKey::AUDIO_INPUT_VAD_SPEECH_THRESHOLD, SettingValue::Double(v)) => {
                self.vad_speech_threshold.set(v)
            }
            (SettingsKey::AUDIO_OUTPUT_PA_MINIMUM_DISTANCE, SettingValue::Double(v)) => {
                self.pa_minimum_distance.set(v)
            }
            (SettingsKey::AUDIO_OUTPUT_PA_MAXIMUM_DISTANCE, SettingValue::Double(v)) => {
                self.pa_maximum_distance.set(v)
            }
            (SettingsKey::AUDIO_OUTPUT_PA_BLOOM, SettingValue::Double(v)) => self.pa_bloom.set(v),
            (SettingsKey::AUDIO_OUTPUT_PA_MINIMUM_VOLUME, SettingValue::Double(v)) => {
                self.pa_minimum_volume.set(v)
            }
            _ => return false,
        }
        true
    }

    // -- self state ---------------------------------------------------------

    pub fn self_mute(&self) -> bool {
        self.self_mute.load(Ordering::Relaxed)
    }
    pub fn set_self_mute(&self, v: bool) {
        self.self_mute.store(v, Ordering::Relaxed)
    }
    pub fn self_deaf(&self) -> bool {
        self.self_deaf.load(Ordering::Relaxed)
    }
    pub fn set_self_deaf(&self, v: bool) {
        self.self_deaf.store(v, Ordering::Relaxed)
    }
    pub fn mic_activation_override(&self) -> bool {
        self.mic_activation_override.load(Ordering::Relaxed)
    }
    pub fn set_mic_activation_override(&self, v: bool) {
        self.mic_activation_override.store(v, Ordering::Relaxed)
    }

    // -- local mutes --------------------------------------------------------

    pub fn is_locally_muted(&self, conn: ConnId, session: u32) -> bool {
        self.local_mutes.load().contains(&(conn, session))
    }
    pub fn set_local_mute(&self, conn: ConnId, session: u32, muted: bool) {
        self.local_mutes.rcu(|set| {
            let mut next = HashSet::clone(set);
            if muted {
                next.insert((conn, session));
            } else {
                next.remove(&(conn, session));
            }
            next
        });
    }
    /// Replace all local mutes of one connection (Swift resync).
    pub fn replace_local_mutes(&self, conn: ConnId, sessions: &[u32]) {
        self.local_mutes.rcu(|set| {
            let mut next: HashSet<_> = set.iter().copied().filter(|(c, _)| *c != conn).collect();
            next.extend(sessions.iter().map(|&s| (conn, s)));
            next
        });
    }
    /// Drop the local mutes of a retired connection.
    pub fn forget_connection(&self, conn: ConnId) {
        self.replace_local_mutes(conn, &[]);
    }
    /// Snapshot of all local mutes.
    pub fn local_mutes(&self) -> Arc<HashSet<(ConnId, u32)>> {
        self.local_mutes.load_full()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_setters() {
        let m = HostMirror::new();
        assert_eq!(m.transmission_mode(), TransmissionMode::VOICE_ACTIVATION);
        m.set_transmission_mode(TransmissionMode::PUSH_TO_TALK);
        assert_eq!(m.transmission_mode(), TransmissionMode::PUSH_TO_TALK);
        m.set_vad_thresholds(0.1, 0.9);
        assert_eq!(m.vad_thresholds(), (0.1, 0.9));
        m.set_positional_settings(2.0, 20.0, 0.3, 0.4);
        assert_eq!(m.positional_settings(), (2.0, 20.0, 0.3, 0.4));
        m.set_self_mute(true);
        m.set_self_deaf(true);
        m.set_mic_activation_override(true);
        assert!(m.self_mute() && m.self_deaf() && m.mic_activation_override());
    }

    #[test]
    fn settings_are_typed_like_upstream() {
        let m = HostMirror::new();
        assert_eq!(
            m.setting(SettingsKey::AUDIO_INPUT_VOICE_HOLD),
            Some(SettingValue::Int(50))
        );
        assert_eq!(
            m.setting(SettingsKey::AUDIO_OUTPUT_PA_BLOOM),
            Some(SettingValue::Double(0.5))
        );
        assert_eq!(m.setting(SettingsKey::INVALID), None);
        assert_eq!(m.setting(99), None);
        assert!(m.store_setting(
            SettingsKey::AUDIO_OUTPUT_PA_BLOOM,
            SettingValue::Double(0.7)
        ));
        assert!(!m.store_setting(SettingsKey::AUDIO_OUTPUT_PA_BLOOM, SettingValue::Int(1)));
        assert!(!m.store_setting(
            SettingsKey::AUDIO_INPUT_VOICE_HOLD,
            SettingValue::Double(1.0)
        ));
        assert_eq!(
            m.setting(SettingsKey::AUDIO_OUTPUT_PA_BLOOM),
            Some(SettingValue::Double(0.7))
        );
    }

    #[test]
    fn local_mutes_per_connection() {
        let m = HostMirror::new();
        m.set_local_mute(ConnId(0), 5, true);
        m.set_local_mute(ConnId(1), 5, true);
        assert!(m.is_locally_muted(ConnId(0), 5));
        m.set_local_mute(ConnId(0), 5, false);
        assert!(!m.is_locally_muted(ConnId(0), 5));
        assert!(m.is_locally_muted(ConnId(1), 5));
        m.replace_local_mutes(ConnId(1), &[7, 8]);
        assert!(!m.is_locally_muted(ConnId(1), 5));
        assert!(m.is_locally_muted(ConnId(1), 8));
        m.forget_connection(ConnId(1));
        assert!(m.local_mutes().is_empty());
    }
}
