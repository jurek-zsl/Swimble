//! WAV recording on its own thread, so slow storage never stalls the audio
//! worker. Blocks that do not fit into the bounded queue become silence of
//! the same length: the recording keeps its timeline.
use std::path::Path;
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How a recording ended.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct RecordingResult {
    pub path: String,
    /// Recorded length in 48 kHz frames.
    pub frames: u64,
    /// Frames replaced by silence because the disk was too slow.
    pub dropped_frames: u64,
    /// Why the recording ended early; the file holds what was written.
    pub error: Option<String>,
}

type Finished = Box<dyn FnOnce(RecordingResult) + Send>;

enum Message {
    Frames(Vec<[i16; 2]>),
    Silence(u64),
}

/// 5 s of 10 ms blocks.
const QUEUE_BLOCKS: usize = 500;
/// The header is rewritten this often, so a crash loses at most this much.
const FLUSH_FRAMES: u64 = 48_000 * 2;
/// A WAV file cannot describe more than 4 GiB.
const MAX_FRAMES: u64 = (u32::MAX as u64 - 4096) / 4;
/// Longest wait for the file to be completed when stopping.
const STOP_TIMEOUT: Duration = Duration::from_secs(3);

/// Where samples go; the test double fails or blocks.
pub(crate) trait Sink: Send {
    fn write(&mut self, frame: [i16; 2]) -> Result<(), String>;
    fn flush(&mut self) -> Result<(), String>;
    fn finish(self: Box<Self>) -> Result<(), String>;
}

struct Wav(hound::WavWriter<std::io::BufWriter<std::fs::File>>);

impl Sink for Wav {
    fn write(&mut self, frame: [i16; 2]) -> Result<(), String> {
        for sample in frame {
            self.0.write_sample(sample).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<(), String> {
        self.0.flush().map_err(|e| e.to_string())
    }
    fn finish(self: Box<Self>) -> Result<(), String> {
        self.0.finalize().map_err(|e| e.to_string())
    }
}

/// A recording in progress. Dropping it ends the recording without waiting.
pub struct Recorder {
    tx: Option<SyncSender<Message>>,
    done: Receiver<()>,
    /// Silence owed for blocks that did not fit.
    missed: u64,
    block: Vec<[i16; 2]>,
    failed: Arc<std::sync::atomic::AtomicBool>,
}

impl Recorder {
    /// Create `path` and start recording. `finished` runs exactly once, on
    /// the recorder thread, when the file is complete or writing failed.
    pub fn start(path: &str, finished: Finished) -> Result<Self, String> {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let file = hound::WavWriter::create(Path::new(path), spec).map_err(|e| e.to_string())?;
        Self::with_sink(path, Box::new(Wav(file)), QUEUE_BLOCKS, finished)
    }

    pub(crate) fn with_sink(
        path: &str,
        sink: Box<dyn Sink>,
        blocks: usize,
        finished: Finished,
    ) -> Result<Self, String> {
        let (tx, rx) = sync_channel(blocks);
        let (done_tx, done) = sync_channel(1);
        let failed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let failed_in = Arc::clone(&failed);
        let path = path.to_string();
        std::thread::Builder::new()
            .name("swimble-recorder".into())
            .spawn(move || {
                let result = run(path, sink, rx, &failed_in);
                finished(result);
                let _ = done_tx.send(());
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            tx: Some(tx),
            done,
            missed: 0,
            block: Vec::with_capacity(480),
            failed,
        })
    }

    /// Whether writing already failed (the recording is over).
    pub fn has_failed(&self) -> bool {
        self.failed.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Add one frame of the current block; nothing is written until
    /// [`Self::commit`].
    pub fn push(&mut self, left: f32, right: f32) {
        let convert = |x: f32| (x.clamp(-1.0, 1.0) * 32767.0) as i16;
        self.block.push([convert(left), convert(right)]);
    }

    /// Hand the current block to the recorder thread. Never blocks.
    pub fn commit(&mut self) {
        let block = std::mem::replace(&mut self.block, Vec::with_capacity(480));
        let Some(tx) = &self.tx else { return };
        if self.missed > 0 {
            match tx.try_send(Message::Silence(self.missed)) {
                Ok(()) => self.missed = 0,
                Err(_) => {
                    self.missed += block.len() as u64;
                    return;
                }
            }
        }
        if let Err(TrySendError::Full(Message::Frames(block))) = tx.try_send(Message::Frames(block))
        {
            self.missed += block.len() as u64;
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
                eprintln!("[recording] still writing after {STOP_TIMEOUT:?}");
            }
        }
    }
}

fn run(
    path: String,
    mut sink: Box<dyn Sink>,
    rx: Receiver<Message>,
    failed: &std::sync::atomic::AtomicBool,
) -> RecordingResult {
    let mut frames = 0u64;
    let mut dropped_frames = 0u64;
    let mut since_flush = 0u64;
    let mut error = None;
    while let Ok(message) = rx.recv() {
        let result = (|| {
            let written = match message {
                Message::Frames(block) => {
                    for frame in &block {
                        sink.write(*frame)?;
                    }
                    block.len() as u64
                }
                Message::Silence(n) => {
                    for _ in 0..n {
                        sink.write([0, 0])?;
                    }
                    dropped_frames += n;
                    n
                }
            };
            frames += written;
            since_flush += written;
            if since_flush >= FLUSH_FRAMES {
                since_flush = 0;
                sink.flush()?;
            }
            if frames >= MAX_FRAMES {
                return Err("The recording reached the size limit of WAV files.".to_string());
            }
            Ok(())
        })();
        if let Err(e) = result {
            error = Some(e);
            break;
        }
    }
    // No more input is accepted, and the header is written even after an
    // error, so what was recorded stays playable.
    drop(rx);
    if let Err(e) = sink.finish() {
        error.get_or_insert(e);
    }
    if error.is_some() {
        failed.store(true, std::sync::atomic::Ordering::Release);
    }
    RecordingResult {
        path,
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn result_of(sink: Box<dyn Sink>, blocks: usize) -> (Recorder, Receiver<RecordingResult>) {
        let (tx, rx) = channel();
        let r = Recorder::with_sink(
            "x.wav",
            sink,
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
        assert!(Recorder::start("/nonexistent/dir/x.wav", Box::new(|_| {})).is_err());
    }

    struct Failing(u32);
    impl Sink for Failing {
        fn write(&mut self, _: [i16; 2]) -> Result<(), String> {
            self.0 += 1;
            if self.0 > 480 {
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

    struct Gated(Receiver<()>, Arc<Mutex<Vec<[i16; 2]>>>, bool);
    impl Sink for Gated {
        fn write(&mut self, frame: [i16; 2]) -> Result<(), String> {
            if !self.2 {
                self.2 = true;
                let _ = self.0.recv();
            }
            self.1.lock().unwrap().push(frame);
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
        assert_eq!(written.len(), 21 * 480);
        assert_ne!(written[0], [0, 0]);
        assert_ne!(written[written.len() - 1], [0, 0]);
    }
}
