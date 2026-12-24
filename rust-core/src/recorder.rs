//! Recording on its own thread, so slow storage never stalls the audio
//! worker. Blocks that do not fit into the bounded queue become silence of
//! the same length: the recording keeps its timeline.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::audio_file::{Flac, Wav};

#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordingFormat {
    Wav,
    /// Lossless, about half the size.
    Flac,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct RecordingOptions {
    pub format: RecordingFormat,
    /// One file per speaker, all starting together and equally long, in a
    /// folder. Otherwise one file: we are on the left, the others on the right.
    pub separate_speakers: bool,
}

/// How a recording ended.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct RecordingResult {
    /// The file, or the folder of a recording with separate speakers.
    pub path: String,
    pub files: u32,
    /// Recorded length in 48 kHz frames.
    pub frames: u64,
    /// Frames replaced by silence because the disk was too slow.
    pub dropped_frames: u64,
    /// Why the recording ended early; the file holds what was written.
    pub error: Option<String>,
}

type Finished = Box<dyn FnOnce(RecordingResult) + Send>;
/// The name of a session, while it is on the server.
pub type Names = Box<dyn Fn(u32) -> Option<String> + Send>;

/// Audio of one block. Without separate speakers `own` is stereo: we and the
/// mix of the others.
#[derive(Default)]
struct Block {
    own: Vec<i16>,
    speakers: Vec<(u32, Vec<i16>)>,
}

enum Message {
    Block(Block),
    Silence(u64),
}

/// 10 s of 10 ms blocks.
const QUEUE_BLOCKS: usize = 1000;
/// Files are brought up to date this often, so a crash loses at most this much.
const FLUSH_FRAMES: u64 = 48_000 * 2;
/// Longest wait for the file to be completed when stopping.
const STOP_TIMEOUT: Duration = Duration::from_secs(3);

/// One audio file; the test double fails or blocks.
pub(crate) trait Sink: Send {
    /// Interleaved samples.
    fn write(&mut self, samples: &[i16]) -> Result<(), String>;
    fn silence(&mut self, frames: u64) -> Result<(), String>;
    fn flush(&mut self) -> Result<(), String>;
    fn finish(self: Box<Self>) -> Result<(), String>;
}

fn create(path: &Path, format: RecordingFormat, channels: u16) -> Result<Box<dyn Sink>, String> {
    let file = std::fs::File::create_new(path).map_err(|e| e.to_string())?;
    Ok(match format {
        RecordingFormat::Wav => Box::new(Wav::new(file, channels).map_err(|e| e.to_string())?),
        RecordingFormat::Flac => Box::new(Flac::new(file, channels).map_err(|e| e.to_string())?),
    })
}

/// Files named after who speaks in them.
struct Speakers {
    folder: PathBuf,
    format: RecordingFormat,
    names: Names,
    /// By name, with the frames written: someone who reconnects gets another
    /// session, but goes on in the same file.
    tracks: HashMap<String, (Box<dyn Sink>, u64)>,
    /// Who a session was, for what still plays after they left.
    known: HashMap<u32, String>,
}

impl Speakers {
    fn write(&mut self, session: u32, samples: &[i16], position: u64) -> Result<(), String> {
        if let Some(name) = (self.names)(session) {
            self.known.insert(session, name);
        }
        let name = self.known.get(&session).cloned();
        let name = name.unwrap_or_else(|| session.to_string());
        if !self.tracks.contains_key(&name) {
            let sink = create(&self.free_path(&name), self.format, 1)?;
            self.tracks.insert(name.clone(), (sink, 0));
        }
        if let Some((sink, written)) = self.tracks.get_mut(&name) {
            if *written < position {
                sink.silence(position - *written)?;
            }
            sink.write(samples)?;
            *written = position.max(*written) + samples.len() as u64;
        }
        Ok(())
    }

    /// Everybody else was silent until `position`.
    fn catch_up(&mut self, position: u64) -> Result<(), String> {
        for (sink, written) in self.tracks.values_mut() {
            if *written < position {
                sink.silence(position - *written)?;
                *written = position;
            }
        }
        Ok(())
    }

    fn free_path(&self, name: &str) -> PathBuf {
        let name = file_name(name);
        (1..)
            .map(|n| match n {
                1 => format!("{name}.{}", extension(self.format)),
                n => format!("{name} {n}.{}", extension(self.format)),
            })
            .map(|file| self.folder.join(file))
            // The disk decides: it may not tell upper and lower case apart.
            .find(|path| !path.exists())
            .unwrap_or_default()
    }
}

fn extension(format: RecordingFormat) -> &'static str {
    match format {
        RecordingFormat::Wav => "wav",
        RecordingFormat::Flac => "flac",
    }
}

/// A file name for anything a server may call a user.
fn file_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_control() || "/\\:".contains(c) {
                '_'
            } else {
                c
            }
        })
        .take(50)
        .collect();
    match clean.trim().trim_start_matches('.') {
        "" => "_".into(),
        name => name.into(),
    }
}

/// A recording in progress. Dropping it ends the recording without waiting.
pub struct Recorder {
    tx: Option<SyncSender<Message>>,
    done: Receiver<()>,
    /// Silence owed for blocks that did not fit.
    missed: u64,
    block: Block,
    separate_speakers: bool,
    failed: Arc<std::sync::atomic::AtomicBool>,
}

impl Recorder {
    /// Create `path` (a file, or a folder for separate speakers) and start
    /// recording. `finished` runs exactly once, on the recorder thread, when
    /// everything is written or writing failed.
    pub fn start(
        path: &str,
        options: &RecordingOptions,
        own_name: &str,
        names: Names,
        finished: Finished,
    ) -> Result<Self, String> {
        let format = options.format;
        if !options.separate_speakers {
            let sink = create(Path::new(path), format, 2)?;
            return Self::with_sink(path, sink, None, QUEUE_BLOCKS, finished);
        }
        std::fs::create_dir(path).map_err(|e| e.to_string())?;
        let speakers = Speakers {
            folder: path.into(),
            format,
            names,
            tracks: HashMap::new(),
            known: HashMap::new(),
        };
        let own = create(&speakers.free_path(own_name), format, 1)?;
        Self::with_sink(path, own, Some(speakers), QUEUE_BLOCKS, finished)
    }

    fn with_sink(
        path: &str,
        sink: Box<dyn Sink>,
        speakers: Option<Speakers>,
        blocks: usize,
        finished: Finished,
    ) -> Result<Self, String> {
        let (tx, rx) = sync_channel(blocks);
        let (done_tx, done) = sync_channel(1);
        let failed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let failed_in = Arc::clone(&failed);
        let path = path.to_string();
        let separate_speakers = speakers.is_some();
        std::thread::Builder::new()
            .name("swimble-recorder".into())
            .spawn(move || {
                let result = run(path, sink, speakers, rx, &failed_in);
                finished(result);
                let _ = done_tx.send(());
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            tx: Some(tx),
            done,
            missed: 0,
            block: Block::default(),
            separate_speakers,
            failed,
        })
    }

    /// Whether writing already failed (the recording is over).
    pub fn has_failed(&self) -> bool {
        self.failed.load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn wants_speakers(&self) -> bool {
        self.separate_speakers && !self.has_failed()
    }

    /// Add one frame of the current block; nothing is written until
    /// [`Self::commit`].
    pub fn push(&mut self, own: f32, others: f32) {
        self.block.own.push(to_i16(own));
        if !self.separate_speakers {
            self.block.own.push(to_i16(others));
        }
    }

    /// What one person says in the current block (mono, from its start).
    pub fn push_speaker(&mut self, session: u32, samples: Vec<i16>) {
        if self.separate_speakers {
            self.block.speakers.push((session, samples));
        }
    }

    /// Hand the current block to the recorder thread. Never blocks.
    pub fn commit(&mut self) {
        let channels = if self.separate_speakers { 1 } else { 2 };
        let frames = (self.block.own.len() / channels) as u64;
        let next = Block {
            own: Vec::with_capacity(self.block.own.len()),
            speakers: Vec::new(),
        };
        let block = std::mem::replace(&mut self.block, next);
        let Some(tx) = &self.tx else { return };
        if self.missed > 0 {
            match tx.try_send(Message::Silence(self.missed)) {
                Ok(()) => self.missed = 0,
                Err(_) => {
                    self.missed += frames;
                    return;
                }
            }
        }
        if let Err(TrySendError::Full(_)) = tx.try_send(Message::Block(block)) {
            self.missed += frames;
        }
    }

    /// End the recording and wait (bounded) until the file is complete.
    pub fn stop(mut self) {
        if let Some(tx) = self.tx.take() {
            if self.missed > 0 {
                let _ = tx.try_send(Message::Silence(self.missed));
            }
        }
        match self.done.recv_timeout(STOP_TIMEOUT) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => {}
            Err(RecvTimeoutError::Timeout) => {
                crate::log!("[recording] still writing after {STOP_TIMEOUT:?}");
            }
        }
    }
}

pub(crate) fn to_i16(x: f32) -> i16 {
    (x.clamp(-1.0, 1.0) * 32767.0) as i16
}

fn run(
    path: String,
    mut sink: Box<dyn Sink>,
    mut speakers: Option<Speakers>,
    rx: Receiver<Message>,
    failed: &std::sync::atomic::AtomicBool,
) -> RecordingResult {
    let channels = if speakers.is_some() { 1 } else { 2 };
    let mut frames = 0u64;
    let mut dropped_frames = 0u64;
    let mut since_flush = 0u64;
    let mut error = None;
    while let Ok(message) = rx.recv() {
        let result = (|| {
            let written = match message {
                Message::Block(block) => {
                    sink.write(&block.own)?;
                    if let Some(speakers) = &mut speakers {
                        for (session, samples) in &block.speakers {
                            speakers.write(*session, samples, frames)?;
                        }
                    }
                    (block.own.len() / channels) as u64
                }
                Message::Silence(n) => {
                    sink.silence(n)?;
                    dropped_frames += n;
                    n
                }
            };
            frames += written;
            since_flush += written;
            if since_flush >= FLUSH_FRAMES {
                since_flush = 0;
                sink.flush()?;
                if let Some(speakers) = &mut speakers {
                    speakers.catch_up(frames)?;
                    for (sink, _) in speakers.tracks.values_mut() {
                        sink.flush()?;
                    }
                }
            }
            Ok::<_, String>(())
        })();
        if let Err(e) = result {
            error = Some(e);
            break;
        }
    }
    // No more input is accepted, and the files are completed even after an
    // error, so what was recorded stays playable.
    drop(rx);
    let mut files = vec![sink];
    if let Some(mut speakers) = speakers {
        if let Err(e) = speakers.catch_up(frames) {
            error.get_or_insert(e);
        }
        files.extend(speakers.tracks.into_values().map(|(sink, _)| sink));
    }
    let count = files.len() as u32;
    for file in files {
        if let Err(e) = file.finish() {
            error.get_or_insert(e);
        }
    }
    if error.is_some() {
        failed.store(true, std::sync::atomic::Ordering::Release);
    }
    RecordingResult {
        path,
        files: count,
        frames,
        dropped_frames,
        error,
    }
}

/// The shared slot the audio worker records through.
#[derive(Default)]
pub struct RecorderSlot(Mutex<Option<Recorder>>);

impl RecorderSlot {
    pub fn lock(&self) -> std::sync::MutexGuard<'_, Option<Recorder>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn is_recording(&self) -> bool {
        self.lock().as_ref().is_some_and(|r| !r.has_failed())
    }
    pub fn wants_speakers(&self) -> bool {
        self.lock().as_ref().is_some_and(Recorder::wants_speakers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    const MIXED: RecordingOptions = RecordingOptions {
        format: RecordingFormat::Wav,
        separate_speakers: false,
    };

    fn result_of(sink: Box<dyn Sink>, blocks: usize) -> (Recorder, Receiver<RecordingResult>) {
        let (tx, rx) = channel();
        let r = Recorder::with_sink(
            "x.wav",
            sink,
            None,
            blocks,
            Box::new(move |r| {
                let _ = tx.send(r);
            }),
        )
        .unwrap();
        (r, rx)
    }

    fn block(r: &mut Recorder, value: f32) {
        for _ in 0..480 {
            r.push(value, -value);
        }
        r.commit();
    }

    #[test]
    fn writes_a_complete_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.wav");
        let (tx, rx) = channel();
        let mut r = Recorder::start(
            path.to_str().unwrap(),
            &MIXED,
            "me",
            Box::new(|_| None),
            Box::new(move |r| {
                let _ = tx.send(r);
            }),
        )
        .unwrap();
        block(&mut r, 0.5);
        block(&mut r, 2.0);
        r.stop();
        // Complete as soon as `stop` returns.
        let mut wav = hound::WavReader::open(&path).unwrap();
        let samples: Vec<i16> = wav.samples::<i16>().map(|s| s.unwrap()).collect();
        assert_eq!(samples.len(), 1920);
        assert_eq!(&samples[..2], &[16383, -16383]);
        assert_eq!(&samples[960..962], &[32767, -32767]);
        let result = rx.recv().unwrap();
        assert_eq!((result.frames, result.error), (960, None));
        let nowhere = "/nonexistent/dir/x.wav";
        assert!(
            Recorder::start(nowhere, &MIXED, "", Box::new(|_| None), Box::new(|_| {})).is_err()
        );
    }

    struct Failing(u32);
    impl Sink for Failing {
        fn silence(&mut self, _: u64) -> Result<(), String> {
            Ok(())
        }
        fn write(&mut self, _: &[i16]) -> Result<(), String> {
            self.0 += 1;
            if self.0 > 1 {
                Err("disk full".into())
            } else {
                Ok(())
            }
        }
        fn flush(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn finish(self: Box<Self>) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn a_write_error_ends_the_recording_and_is_reported() {
        let (mut r, rx) = result_of(Box::new(Failing(0)), 16);
        block(&mut r, 0.1);
        block(&mut r, 0.1);
        let result = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(result.error.as_deref(), Some("disk full"));
        assert_eq!(result.frames, 480);
        assert!(r.has_failed());
        // Later audio is ignored, and stopping does not hang.
        block(&mut r, 0.1);
        r.stop();
    }

    struct Gated(Receiver<()>, Arc<Mutex<Vec<i16>>>, bool);
    impl Sink for Gated {
        fn silence(&mut self, frames: u64) -> Result<(), String> {
            self.write(&vec![0; frames as usize * 2])
        }
        fn write(&mut self, samples: &[i16]) -> Result<(), String> {
            if !self.2 {
                self.2 = true;
                let _ = self.0.recv();
            }
            self.1.lock().unwrap().extend_from_slice(samples);
            Ok(())
        }
        fn flush(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn finish(self: Box<Self>) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn a_stalled_disk_never_blocks_and_keeps_the_timeline() {
        let (gate_tx, gate) = channel();
        let written = Arc::new(Mutex::new(Vec::new()));
        let (mut r, rx) = result_of(Box::new(Gated(gate, Arc::clone(&written), false)), 2);
        let start = std::time::Instant::now();
        for _ in 0..20 {
            block(&mut r, 0.5);
        }
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "commit must not block"
        );
        gate_tx.send(()).unwrap();
        // Once the disk recovers, the gap is filled before new audio.
        std::thread::sleep(Duration::from_millis(100));
        block(&mut r, 0.5);
        r.stop();
        let result = rx.recv().unwrap();
        assert_eq!(result.frames, 21 * 480);
        assert!(result.dropped_frames >= 17 * 480);
        let written = written.lock().unwrap();
        assert_eq!(written.len(), 2 * 21 * 480);
        assert_ne!(written[0], 0);
        assert_ne!(written[written.len() - 1], 0);
    }

    fn flac(path: &Path) -> Vec<i32> {
        let mut reader = claxon::FlacReader::open(path).unwrap();
        assert_eq!(reader.streaminfo().channels, 1);
        reader.samples().map(|s| s.unwrap()).collect()
    }

    #[test]
    fn speakers_get_their_own_files_of_equal_length() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("call");
        // Ann is session 5; Bob gets her number after she left, and she
        // comes back as 9.
        let online = Arc::new(Mutex::new(HashMap::from([(5, "Ann"), (6, "a/nn:")])));
        let names = Arc::clone(&online);
        let (tx, rx) = channel();
        let options = RecordingOptions {
            format: RecordingFormat::Flac,
            separate_speakers: true,
        };
        let mut r = Recorder::start(
            folder.to_str().unwrap(),
            &options,
            "ann",
            Box::new(move |id| names.lock().unwrap().get(&id).map(|n| n.to_string())),
            Box::new(move |r| {
                let _ = tx.send(r);
            }),
        )
        .unwrap();
        assert!(r.wants_speakers());
        let mut say = |who: &[(u32, i16)]| {
            for &(session, value) in who {
                r.push_speaker(session, vec![value; 480]);
            }
            block(&mut r, 0.25);
            std::thread::sleep(Duration::from_millis(30));
        };
        say(&[]);
        say(&[(5, 100), (6, 300)]);
        online.lock().unwrap().remove(&5);
        say(&[(5, 101)]); // What she said before she left.
        *online.lock().unwrap() = HashMap::from([(5, "Bob"), (9, "Ann")]);
        say(&[(5, 200), (9, 102)]);
        say(&[]);
        r.stop();
        let result = rx.recv().unwrap();
        assert_eq!((result.files, result.frames), (4, 5 * 480));
        assert_eq!(result.error, None);
        let blocks = |name: &str| -> Vec<i32> {
            let samples = flac(&folder.join(name));
            assert_eq!(samples.len(), 5 * 480, "{name}");
            samples.chunks(480).map(|c| c[479]).collect()
        };
        let quarter = to_i16(0.25) as i32;
        assert_eq!(blocks("ann.flac"), vec![quarter; 5]);
        // A Mac's disk does not tell "ann" and "Ann" apart.
        let ann = if folder.join("Ann 2.flac").exists() {
            "Ann 2.flac"
        } else {
            "Ann.flac"
        };
        assert_eq!(blocks(ann), [0, 100, 101, 102, 0]);
        assert_eq!(blocks("Bob.flac"), [0, 0, 0, 200, 0]);
        assert_eq!(blocks("a_nn_.flac"), [0, 300, 0, 0, 0]);
    }

    #[test]
    fn any_user_name_makes_a_file_name() {
        for (name, file) in [
            ("../../x", "_.._x"),
            ("...", "_"),
            ("  ", "_"),
            ("Zoë 🎧", "Zoë 🎧"),
            ("a\0b\n", "a_b_"),
        ] {
            assert_eq!(file_name(name), file);
        }
        assert_eq!(file_name(&"é".repeat(300)).chars().count(), 50);
    }
}
