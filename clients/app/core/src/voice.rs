//! One press records either a single request or a live conversation.
//! In live mode pauses end each utterance. Both modes close the microphone
//! after [`MAX_HOLD`] and discard unfinished audio on dismissal.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::audio::Chunker;
use crate::bridge::{AppError, Bridge};
use crate::mic::Microphone;

/// A key held this long is let go (a stuck key must not keep the microphone open).
pub const MAX_HOLD: Duration = Duration::from_secs(60);

#[derive(Clone, Copy)]
struct Recording {
    // The timer and audio worker belong to the original press, even after
    // a live conversation has moved on to another task.
    first: u64,
    task: u64,
    live: bool,
    sending: bool,
}

#[derive(Clone)]
pub struct Ptt {
    bridge: Bridge,
    mic: Arc<Mutex<Box<dyn Microphone>>>,
    chunker: Arc<Mutex<Chunker>>,
    /// The voice task being recorded, if the key is down.
    held: Arc<Mutex<Option<Recording>>>,
    /// The latest chunk's level (0..1, `audio::level`) as f32 bits; 0 when closed.
    level: Arc<AtomicU32>,
}

impl Ptt {
    pub fn new(bridge: Bridge, mic: Box<dyn Microphone>) -> Self {
        Ptt {
            bridge,
            mic: Arc::new(Mutex::new(mic)),
            chunker: Arc::new(Mutex::new(Chunker::new(40))),
            held: Arc::new(Mutex::new(None)),
            level: Arc::new(AtomicU32::new(0)),
        }
    }

    /// How loud the microphone is right now (0..1), for the bar's waveform.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    /// The input device for the next press ("" = the system default).
    pub fn set_device(&self, name: &str) {
        self.mic.lock().unwrap().set_device(name);
    }

    pub fn recording(&self) -> bool {
        self.held.lock().unwrap().is_some()
    }

    /// The talk key went down. A repeat (key auto-repeat) changes nothing.
    pub fn press(&self, mode: &str, private: Option<&str>) -> Result<(), AppError> {
        self.press_with_context(mode, private, None)
    }

    pub fn press_with_context(&self, mode: &str, private: Option<&str>, previous: Option<u64>) -> Result<(), AppError> {
        self.begin(mode, private, previous, false)
    }

    pub fn live(&self) -> bool {
        // Called by the reply callback, which must never wait for a
        // redirect that is itself waiting for the old worker to exit.
        self.held.try_lock().map_or(true, |held| held.is_some_and(|r| r.live))
    }

    pub fn begin(&self, mode: &str, private: Option<&str>, previous: Option<u64>, live: bool) -> Result<(), AppError> {
        // Drive hides the bar before acting. An open microphone must stay visible.
        if live && mode == "drive" {
            return Err(AppError {
                code: "drive_gated",
                detail: None,
            });
        }
        let mut held = self.held.lock().unwrap();
        if let Some(r) = *held {
            return if r.live == live {
                Ok(())
            } else {
                Err(AppError {
                    code: "busy",
                    detail: None,
                })
            };
        }
        let id = self.bridge.start(None, mode, private, previous)?;
        *self.chunker.lock().unwrap() = Chunker::new(40);
        let (bridge, chunker, level) = (self.bridge.clone(), self.chunker.clone(), self.level.clone());
        let (tx, rx) = mpsc::sync_channel(100);
        let gap = Arc::new(AtomicBool::new(false));
        let overflow = gap.clone();
        let started = self.mic.lock().unwrap().start(Box::new(move |samples| {
            level.store((crate::audio::level(samples) as f32).to_bits(), Ordering::Relaxed);
            for c in chunker.lock().unwrap().push(samples) {
                if live {
                    // Never block the audio callback waiting for a session.
                    if tx.try_send(c).is_err() {
                        // A gap could change the meaning of a command. Cancel
                        // the stream instead of submitting incomplete speech.
                        overflow.store(true, Ordering::Release);
                    }
                } else {
                    bridge.voice_chunk(c);
                }
            }
        }));
        if let Err(why) = started {
            // No microphone: the voice task is stopped, nothing is sent.
            self.bridge.stop(id);
            return Err(AppError {
                code: "mic",
                detail: Some(why),
            });
        }
        *held = Some(Recording {
            first: id,
            task: id,
            live,
            sending: true,
        });
        if live {
            let this = self.clone();
            let mode = mode.to_owned();
            let private = private.map(str::to_owned);
            std::thread::spawn(move || {
                this.listen(id, &mode, private.as_deref(), rx, &gap);
                this.finish(Some(id), false);
            });
        }
        // A stuck key lets go by itself.
        let this = self.clone();
        std::thread::spawn(move || {
            std::thread::sleep(MAX_HOLD);
            this.finish(Some(id), !live);
        });
        Ok(())
    }

    /// The talk key came up.
    pub fn release(&self) {
        self.finish(None, true);
    }

    /// Dismissing the launcher discards the utterance.
    pub fn cancel(&self) {
        self.finish(None, false);
    }

    pub fn abort_task(&self, id: u64) {
        let recording = *self.held.lock().unwrap();
        if let Some(r) = recording.filter(|r| r.task == id) {
            self.finish(Some(r.first), false);
        }
    }

    fn finish(&self, expected: Option<u64>, send: bool) {
        let mut held = self.held.lock().unwrap();
        let Some(r) = held.filter(|r| expected.is_none_or(|id| id == r.first)) else {
            return;
        };
        *held = None;
        self.mic.lock().unwrap().stop();
        self.level.store(0, Ordering::Relaxed);
        let tail = self.chunker.lock().unwrap().flush();
        if !send || r.live {
            if r.sending {
                self.bridge.stop(r.task);
            }
            return;
        }
        if let Some(tail) = tail {
            self.bridge.voice_chunk(tail);
        }
        self.bridge.voice_end();
    }

    /// Stop recording without sending the end (the task is being stopped).
    pub fn abort(&self) {
        self.finish(None, false);
    }

    // One 40 ms chunk at a time. A short leading buffer preserves the
    // beginning of a correction while we distinguish speech from a click.
    fn listen(&self, first: u64, mode: &str, private: Option<&str>, rx: Receiver<Vec<u8>>, gap: &AtomicBool) {
        let mut gate = SpeechGate::default();
        while let Ok(chunk) = rx.recv() {
            if gap.load(Ordering::Acquire) {
                return;
            }
            let event = gate.feed(chunk);
            if matches!(event, Speech::Quiet) {
                continue;
            }
            let mut held = self.held.lock().unwrap();
            let Some(r) = held.as_mut().filter(|r| r.first == first) else {
                return;
            };
            match event {
                Speech::Begin(prefix) => {
                    if !r.sending {
                        // A short pause may have started transcription while
                        // the user continued speaking. Keep that audio queued.
                        let parent_id = r.task;
                        let deadline = Instant::now() + Duration::from_secs(3);
                        loop {
                            let Some(parent) = self.bridge.tasks().pop() else {
                                return;
                            };
                            if parent.id != parent_id
                                || matches!(
                                    parent.state,
                                    crate::bridge::TaskState::Stopped | crate::bridge::TaskState::Failed
                                )
                            {
                                return;
                            }
                            if !parent.text.is_empty() {
                                break;
                            }
                            if Instant::now() >= deadline {
                                return;
                            }
                            drop(held);
                            std::thread::sleep(Duration::from_millis(30));
                            held = self.held.lock().unwrap();
                            if held.is_none_or(|current| current.first != first) {
                                return;
                            }
                        }
                        let r = held.as_mut().unwrap();
                        let Ok(next) = self.bridge.start(None, mode, private, Some(r.task)) else {
                            return;
                        };
                        r.task = next;
                        r.sending = true;
                    }
                    for c in prefix {
                        self.bridge.voice_chunk(c);
                    }
                }
                Speech::Chunk(c, ended) => {
                    self.bridge.voice_chunk(c);
                    if ended {
                        self.bridge.voice_end();
                        r.sending = false;
                    }
                }
                Speech::Quiet => {}
            }
        }
    }
}

#[derive(Default)]
struct SpeechGate {
    prefix: std::collections::VecDeque<Vec<u8>>,
    loud: usize,
    quiet: usize,
    speaking: bool,
}

enum Speech {
    Quiet,
    Begin(std::collections::VecDeque<Vec<u8>>),
    Chunk(Vec<u8>, bool),
}

impl SpeechGate {
    fn feed(&mut self, chunk: Vec<u8>) -> Speech {
        let power: f64 = chunk
            .chunks_exact(2)
            .map(|b| f64::from(i16::from_le_bytes([b[0], b[1]])).powi(2))
            .sum();
        // Hysteresis keeps quiet syllables after the louder onset.
        let threshold: f64 = if self.speaking { 180.0 } else { 350.0 };
        let loud = power > threshold.powi(2) * (chunk.len() / 2) as f64;
        if self.speaking {
            self.quiet = if loud { 0 } else { self.quiet + 1 };
            let ended = self.quiet >= 15; // 600 ms of quiet.
            if ended {
                *self = Self::default();
            }
            return Speech::Chunk(chunk, ended);
        }
        self.prefix.push_back(chunk);
        if self.prefix.len() > 8 {
            self.prefix.pop_front();
        }
        self.loud = if loud { self.loud + 1 } else { 0 };
        if self.loud >= 3 {
            self.speaking = true;
            return Speech::Begin(std::mem::take(&mut self.prefix));
        }
        Speech::Quiet
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{BridgeConfig, NullSink};
    use crate::mic::FakeMic;
    use crate::os::FakeFactory;

    fn ptt(mic: FakeMic) -> Ptt {
        let bridge = Bridge::new(
            BridgeConfig {
                brain_url: "ws://127.0.0.1:1/v1/session".into(),
                seconds: 5,
            },
            Arc::new(FakeFactory),
            Arc::new(NullSink),
        );
        Ptt::new(bridge, Box::new(mic))
    }

    #[test]
    fn speech_gate_keeps_the_onset_ignores_an_isolated_click_and_rearms() {
        let mut gate = SpeechGate::default();
        let silence = || vec![0; 1920];
        let speech = || crate::audio::le_bytes(&[1200; 960]);
        for _ in 0..2 {
            assert!(matches!(gate.feed(speech()), Speech::Quiet));
            for _ in 0..10 {
                assert!(matches!(gate.feed(silence()), Speech::Quiet));
            }
            gate.feed(speech());
            gate.feed(speech());
            let Speech::Begin(prefix) = gate.feed(speech()) else {
                panic!("no onset")
            };
            assert_eq!(prefix.len(), 8);
            assert_eq!(prefix[5], speech());
            for _ in 0..14 {
                assert!(matches!(gate.feed(silence()), Speech::Chunk(_, false)));
            }
            assert!(matches!(gate.feed(silence()), Speech::Chunk(_, true)));
        }
    }

    #[test]
    fn the_microphone_is_open_only_between_press_and_release() {
        let mic = FakeMic::default();
        let p = ptt(mic.clone());
        assert_eq!((mic.opened(), mic.closed()), (0, 0));
        assert!(!mic.running_now());
        p.press("dry-run", None).unwrap();
        assert!(p.recording() && mic.running_now());
        p.press("dry-run", None).unwrap(); // auto-repeat
        assert_eq!(mic.opened(), 1);
        p.release();
        assert!(!p.recording() && !mic.running_now());
        assert_eq!((mic.opened(), mic.closed()), (1, 1));
        p.release(); // a second release does nothing
        assert_eq!(mic.closed(), 1);
    }

    #[test]
    fn the_level_follows_the_microphone_and_drops_to_zero_on_release() {
        let mic = FakeMic::default();
        let p = ptt(mic.clone());
        assert_eq!(p.level(), 0.0);
        p.press("dry-run", None).unwrap();
        mic.feed(&[12_000; 960]);
        assert!(p.level() > 0.5, "{}", p.level());
        mic.feed(&[0; 960]);
        assert_eq!(p.level(), 0.0, "silence reads as silence");
        p.release();
        assert_eq!(p.level(), 0.0);
    }

    #[test]
    fn a_terminal_event_only_closes_its_own_recording() {
        let mic = FakeMic::default();
        let p = ptt(mic.clone());
        p.press("dry-run", None).unwrap();
        let id = p.held.lock().unwrap().unwrap().task;
        p.abort_task(id + 1);
        assert!(mic.running_now());
        p.abort_task(id);
        assert!(!mic.running_now() && !p.recording());
        p.release();
        assert_eq!(mic.closed(), 1);
    }

    #[test]
    fn no_microphone_means_no_voice_task() {
        let mic = FakeMic::failing("no microphone found");
        let p = ptt(mic);
        let e = p.press("dry-run", None).unwrap_err();
        assert_eq!(e.code, "mic");
        assert!(!p.recording());
        assert_eq!(e.detail.as_deref(), Some("no microphone found"));
    }

    #[test]
    fn a_drive_voice_request_is_refused_before_the_microphone_opens() {
        let mic = FakeMic::default();
        let p = ptt(mic.clone());
        assert_eq!(p.press("drive", None).unwrap_err().code, "drive_gated");
        assert_eq!(mic.opened(), 0);
    }
}
