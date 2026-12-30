//! Push to talk: the key goes down, a voice task starts and the microphone
//! opens; the key comes up, the microphone closes and the brain transcribes
//! what it was sent. The microphone is open only in between, and never
//! longer than [`MAX_HOLD`].

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::audio::Chunker;
use crate::bridge::{AppError, Bridge};
use crate::mic::Microphone;

/// A key held this long is let go (a stuck key must not keep the microphone open).
pub const MAX_HOLD: Duration = Duration::from_secs(60);

pub struct Ptt {
    bridge: Bridge,
    mic: Arc<Mutex<Box<dyn Microphone>>>,
    chunker: Arc<Mutex<Chunker>>,
    /// The voice task being recorded, if the key is down.
    held: Arc<Mutex<Option<u64>>>,
}

impl Ptt {
    pub fn new(bridge: Bridge, mic: Box<dyn Microphone>) -> Self {
        Ptt {
            bridge,
            mic: Arc::new(Mutex::new(mic)),
            chunker: Arc::new(Mutex::new(Chunker::new(40))),
            held: Arc::new(Mutex::new(None)),
        }
    }

    /// Record from this microphone from the next press on ("" = the system's choice).
    pub fn choose(&self, device: &str) {
        self.mic.lock().unwrap().choose(device);
    }

    pub fn recording(&self) -> bool {
        self.held.lock().unwrap().is_some()
    }

    /// The talk key went down. A repeat (key auto-repeat) changes nothing.
    pub fn press(&self, mode: &str, private: Option<&str>) -> Result<(), AppError> {
        let mut held = self.held.lock().unwrap();
        if held.is_some() {
            return Ok(());
        }
        let id = self.bridge.voice_begin(mode, private)?;
        *self.chunker.lock().unwrap() = Chunker::new(40);
        let (bridge, chunker) = (self.bridge.clone(), self.chunker.clone());
        let started = self.mic.lock().unwrap().start(Box::new(move |samples| {
            for c in chunker.lock().unwrap().push(samples) {
                bridge.voice_chunk(c);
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
        *held = Some(id);
        // A stuck key lets go by itself.
        let (held_arc, this) = (self.held.clone(), self.clone_parts());
        std::thread::spawn(move || {
            std::thread::sleep(MAX_HOLD);
            if *held_arc.lock().unwrap() == Some(id) {
                this.release();
            }
        });
        Ok(())
    }

    /// The talk key came up.
    pub fn release(&self) {
        let mut held = self.held.lock().unwrap();
        if held.take().is_none() {
            return;
        }
        self.mic.lock().unwrap().stop();
        if let Some(tail) = self.chunker.lock().unwrap().flush() {
            self.bridge.voice_chunk(tail);
        }
        self.bridge.voice_end();
    }

    /// Stop recording without sending the end (the task is being stopped).
    pub fn abort(&self) {
        self.abort_if(|_| true);
    }

    /// The same for one task only: a stop that comes late never ends the next recording.
    pub fn abort_task(&self, task: u64) {
        self.abort_if(|held| held == task);
    }

    fn abort_if(&self, this: impl Fn(u64) -> bool) {
        let mut held = self.held.lock().unwrap();
        if held.is_some_and(this) {
            *held = None;
            self.mic.lock().unwrap().stop();
            self.chunker.lock().unwrap().flush();
        }
    }

    fn clone_parts(&self) -> Ptt {
        Ptt {
            bridge: self.bridge.clone(),
            mic: self.mic.clone(),
            chunker: self.chunker.clone(),
            held: self.held.clone(),
        }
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
