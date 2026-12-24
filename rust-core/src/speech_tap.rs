//! Hands what each person says to a listener (live captions), in pieces large
//! enough that the calls don't matter.

use crate::SpeechListener;
use std::collections::BTreeMap;

/// 100 ms at 48 kHz.
const PIECE: usize = 4800;

pub struct SpeechTap {
    listener: Box<dyn SpeechListener>,
    /// People talking now, with what was not handed over yet.
    talking: BTreeMap<u32, Vec<i16>>,
}

impl SpeechTap {
    pub fn new(listener: Box<dyn SpeechListener>) -> Self {
        Self {
            listener,
            talking: BTreeMap::new(),
        }
    }

    /// One rendered block: everyone heard in it, with their samples.
    pub fn push(&mut self, speakers: &[(u32, Vec<i16>)]) {
        let listener = &self.listener;
        self.talking.retain(|session, rest| {
            let talks = speakers.iter().any(|(s, _)| s == session);
            if !talks {
                listener.on_speech(*session, std::mem::take(rest), true);
            }
            talks
        });
        for (session, samples) in speakers {
            let waiting = self.talking.entry(*session).or_default();
            waiting.extend_from_slice(samples);
            if waiting.len() >= PIECE {
                listener.on_speech(*session, std::mem::take(waiting), false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    type Calls = Arc<Mutex<Vec<(u32, usize, bool)>>>;
    struct Log(Calls);
    impl SpeechListener for Log {
        fn on_speech(&self, session: u32, samples: Vec<i16>, ended: bool) {
            self.0.lock().unwrap().push((session, samples.len(), ended));
        }
    }

    #[test]
    fn hands_over_pieces_and_the_end() {
        let calls = Calls::default();
        let mut tap = SpeechTap::new(Box::new(Log(Arc::clone(&calls))));
        for _ in 0..10 {
            tap.push(&[(1, vec![1; 480])]);
        }
        assert_eq!(*calls.lock().unwrap(), [(1, 4800, false)]);
        // Someone else starts, then the first one stops, then both are quiet.
        tap.push(&[(1, vec![1; 480]), (2, vec![2; 480])]);
        tap.push(&[(2, vec![2; 480])]);
        tap.push(&[]);
        tap.push(&[]);
        assert_eq!(calls.lock().unwrap()[1..], [(1, 480, true), (2, 960, true)]);
    }
}
