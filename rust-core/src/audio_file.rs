//! The audio files a recording is written to: 48 kHz, 16 bit.
use std::io::{Error, Seek, SeekFrom, Write};

use flacenc::bitsink::ByteSink;
use flacenc::component::{BitRepr, StreamInfo};
use flacenc::error::{Verified, Verify};
use flacenc::source::{Fill, FrameBuf};

use crate::recorder::Sink;

type File = std::io::BufWriter<std::fs::File>;
const RATE: u32 = 48_000;

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub struct Wav {
    file: File,
    channels: u16,
    /// Bytes of audio.
    length: u64,
}

impl Wav {
    const HEADER: u64 = 44;

    pub fn new(file: std::fs::File, channels: u16) -> Result<Self, Error> {
        let mut wav = Self {
            file: File::new(file),
            channels,
            length: 0,
        };
        wav.update()?;
        Ok(wav)
    }

    /// Write the header for the audio so far, and go back to the end.
    fn update(&mut self) -> Result<(), Error> {
        let frame = self.channels * 2;
        let length = self.length as u32;
        let mut header = Vec::with_capacity(44);
        header.extend(b"RIFF");
        header.extend((length + 36).to_le_bytes());
        header.extend(b"WAVEfmt ");
        header.extend(16u32.to_le_bytes());
        header.extend(1u16.to_le_bytes());
        header.extend(self.channels.to_le_bytes());
        header.extend(RATE.to_le_bytes());
        header.extend((RATE * frame as u32).to_le_bytes());
        header.extend(frame.to_le_bytes());
        header.extend(16u16.to_le_bytes());
        header.extend(b"data");
        header.extend(length.to_le_bytes());
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&header)?;
        let end = Self::HEADER + self.length;
        self.file.seek(SeekFrom::Start(end))?;
        // Silence at the end was only skipped so far.
        self.file.get_ref().set_len(end)
    }

    /// Sizes in the header are 32 bits.
    fn grow(&mut self, bytes: u64) -> Result<(), String> {
        if self.length + bytes > u32::MAX as u64 - 4096 {
            return Err("The recording reached the size limit of WAV files.".into());
        }
        self.length += bytes;
        Ok(())
    }
}

impl Sink for Wav {
    fn write(&mut self, samples: &[i16]) -> Result<(), String> {
        self.grow(samples.len() as u64 * 2)?;
        samples
            .iter()
            .try_for_each(|s| self.file.write_all(&s.to_le_bytes()))
            .map_err(text)
    }
    fn silence(&mut self, frames: u64) -> Result<(), String> {
        let bytes = frames * self.channels as u64 * 2;
        self.grow(bytes)?;
        // The disk fills a gap with zeros.
        self.file
            .seek(SeekFrom::Current(bytes as i64))
            .map(drop)
            .map_err(text)
    }
    fn flush(&mut self) -> Result<(), String> {
        self.update().and_then(|_| self.file.flush()).map_err(text)
    }
    fn finish(mut self: Box<Self>) -> Result<(), String> {
        self.flush()
    }
}

pub struct Flac {
    file: File,
    config: Verified<flacenc::config::Encoder>,
    info: StreamInfo,
    channels: usize,
    /// Interleaved samples waiting for a full block.
    pending: Vec<i32>,
    blocks: usize,
    frames: u64,
}

impl Flac {
    const BLOCK: usize = 4096;

    pub fn new(file: std::fs::File, channels: u16) -> Result<Self, Error> {
        let config = flacenc::config::Encoder::default()
            .into_verified()
            .map_err(|(_, e)| Error::other(e.to_string()))?;
        let info = StreamInfo::new(RATE as usize, channels as usize, 16)
            .map_err(|e| Error::other(e.to_string()))?;
        let mut flac = Self {
            file: File::new(file),
            config,
            info,
            channels: channels as usize,
            pending: Vec::with_capacity(Self::BLOCK * channels as usize),
            blocks: 0,
            frames: 0,
        };
        // Until the end the length is given as unknown, so a file that was
        // cut off by a crash still plays.
        flac.write_header(0)?;
        Ok(flac)
    }

    fn write_header(&mut self, frames: u64) -> Result<(), Error> {
        let block = (Self::BLOCK as u16).to_be_bytes();
        let format = (RATE as u64) << 44 | (self.channels as u64 - 1) << 41 | 15 << 36;
        self.file.write_all(b"fLaC\x80\0\0\x22")?;
        self.file.write_all(&block)?;
        self.file.write_all(&block)?;
        // Frame sizes: unknown.
        self.file.write_all(&[0; 6])?;
        self.file.write_all(&(format | frames).to_be_bytes())?;
        // No checksum of the audio; every frame has its own.
        self.file.write_all(&[0; 16])
    }

    fn encode(&mut self) -> Result<(), String> {
        let frames = self.pending.len() / self.channels;
        if frames == 0 {
            return Ok(());
        }
        let mut buffer = FrameBuf::with_size(self.channels, frames.max(32)).map_err(text)?;
        self.pending.resize(frames.max(32) * self.channels, 0);
        buffer.fill_interleaved(&self.pending).map_err(text)?;
        let frame =
            flacenc::encode_fixed_size_frame(&self.config, &buffer, self.blocks, &self.info)
                .map_err(text)?;
        let mut bytes = ByteSink::new();
        frame.write(&mut bytes).map_err(text)?;
        self.file.write_all(bytes.as_slice()).map_err(text)?;
        self.pending.clear();
        self.blocks += 1;
        self.frames += frames.max(32) as u64;
        Ok(())
    }
}

impl Sink for Flac {
    fn write(&mut self, mut samples: &[i16]) -> Result<(), String> {
        while !samples.is_empty() {
            let room = Self::BLOCK * self.channels - self.pending.len();
            let (now, later) = samples.split_at(room.min(samples.len()));
            self.pending.extend(now.iter().map(|&s| s as i32));
            samples = later;
            if self.pending.len() == Self::BLOCK * self.channels {
                self.encode()?;
            }
        }
        Ok(())
    }
    fn silence(&mut self, frames: u64) -> Result<(), String> {
        let zeros = [0i16; 960];
        let mut left = frames as usize * self.channels;
        while left > 0 {
            let now = left.min(zeros.len());
            self.write(&zeros[..now])?;
            left -= now;
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<(), String> {
        self.file.flush().map_err(text)
    }
    fn finish(mut self: Box<Self>) -> Result<(), String> {
        self.encode()?;
        self.file.seek(SeekFrom::Start(0)).map_err(text)?;
        self.write_header(self.frames)
            .and_then(|_| self.file.flush())
            .map_err(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn speech(frames: usize, channels: usize) -> Vec<i16> {
        (0..frames * channels)
            .map(|i| {
                let t = (i / channels) as f32 / 48_000.0;
                let wave = (t * 880.0).sin() * 0.3 + (t * 5000.0 + (i % channels) as f32).sin();
                (wave * 9000.0) as i16 ^ (i as i16 & 7)
            })
            .collect()
    }

    #[test]
    fn flac_keeps_every_sample() {
        let dir = tempfile::tempdir().unwrap();
        for channels in [1usize, 2] {
            let path = dir.path().join(format!("{channels}.flac"));
            let file = std::fs::File::create_new(&path).unwrap();
            let mut flac = Box::new(Flac::new(file, channels as u16).unwrap());
            let mut expected = Vec::new();
            for part in speech(48_000, channels).chunks(480 * channels) {
                flac.write(part).unwrap();
                expected.extend(part.iter().map(|&s| s as i32));
            }
            flac.silence(9600).unwrap();
            expected.extend(vec![0; 9600 * channels]);
            let mut extremes = vec![i16::MIN; 480 * channels];
            extremes[..240].fill(i16::MAX);
            flac.write(&extremes).unwrap();
            expected.extend(extremes.iter().map(|&s| s as i32));
            flac.finish().unwrap();
            let mut reader = claxon::FlacReader::open(&path).unwrap();
            let info = reader.streaminfo();
            assert_eq!((info.sample_rate, info.bits_per_sample), (48_000, 16));
            assert_eq!(info.samples, Some(expected.len() as u64 / channels as u64));
            let samples: Vec<i32> = reader.samples().map(|s| s.unwrap()).collect();
            assert!(samples == expected);
            let size = std::fs::metadata(&path).unwrap().len();
            assert!(size < expected.len() as u64 * 2, "{size}");
        }
    }

    /// Someone may speak for the first time hours into a recording. Catching
    /// up must fit into the recorder's queue.
    #[test]
    fn hours_of_silence_are_written_quickly() {
        let dir = tempfile::tempdir().unwrap();
        let hour = 48_000 * 3600;
        let start = std::time::Instant::now();
        let file = std::fs::File::create_new(dir.path().join("a.wav")).unwrap();
        let mut wav = Box::new(Wav::new(file, 1).unwrap());
        wav.silence(4 * hour).unwrap();
        wav.write(&[7]).unwrap();
        wav.finish().unwrap();
        let mut wav = hound::WavReader::open(dir.path().join("a.wav")).unwrap();
        assert_eq!(wav.len() as u64, 4 * hour + 1);
        wav.seek(4 * hour as u32).unwrap();
        assert_eq!(wav.samples::<i16>().next().unwrap().unwrap(), 7);
        let wav_time = start.elapsed();

        let start = std::time::Instant::now();
        let path = dir.path().join("a.flac");
        let mut flac = Box::new(Flac::new(std::fs::File::create_new(&path).unwrap(), 1).unwrap());
        flac.silence(4 * hour).unwrap();
        flac.finish().unwrap();
        eprintln!(
            "4 h of silence: wav {wav_time:?}, flac {:?}",
            start.elapsed()
        );
        assert!(std::fs::metadata(&path).unwrap().len() < 4_000_000);
    }
}
