//! Stop, from the window, the tray menu or a shortcut: the task ends first,
//! and what can take time (the voice, the microphone) follows on threads of
//! its own. A request that still waits for the brain is dropped too.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::bridge::{AppError, Bridge};
use crate::speech::Voice;
use crate::voice::Ptt;

/// Counts how often Stop was pressed. A request remembers the count it began
/// with, so a press at any moment before its task runs is not lost.
#[derive(Default)]
pub struct Stops(AtomicU64);

impl Stops {
    pub fn count(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }

    /// Drop the request that still waits.
    pub fn waiting(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }

    /// Stop whatever waits or runs now.
    pub fn everything(&self, bridge: &Bridge, voice: &Arc<Voice>, ptt: &Arc<Ptt>) {
        self.waiting();
        let task = bridge.running();
        if let Some(id) = task {
            bridge.stop(id);
        }
        quiet(voice, ptt, task);
    }

    /// Wait while `wait` says so. An error once Stop was pressed after `since`.
    pub fn hold(&self, since: u64, wait: &dyn Fn() -> bool, longest: Duration) -> Result<(), AppError> {
        let end = Instant::now() + longest;
        while wait() && Instant::now() < end {
            self.still(since)?;
            std::thread::sleep(Duration::from_millis(50));
        }
        self.still(since)
    }

    /// Start the task, unless Stop was pressed after `since`.
    pub fn start(
        &self,
        since: u64,
        bridge: &Bridge,
        text: &str,
        mode: &str,
        private: Option<&str>,
    ) -> Result<u64, AppError> {
        self.still(since)?;
        let id = bridge.ask(text, mode, private)?;
        // Pressed between the check and the start: it found no task to stop.
        if self.count() != since {
            bridge.stop(id);
        }
        Ok(id)
    }

    fn still(&self, since: u64) -> Result<(), AppError> {
        if self.count() == since {
            Ok(())
        } else {
            Err(AppError::new("cancelled"))
        }
    }
}

/// The voice stops and the microphone closes. Either can hang on its device,
/// so neither waits for the other and the caller waits for none.
pub fn quiet(voice: &Arc<Voice>, ptt: &Arc<Ptt>, task: Option<u64>) {
    let (voice, ptt) = (voice.clone(), ptt.clone());
    std::thread::spawn(move || voice.stop());
    std::thread::spawn(move || match task {
        Some(id) => ptt.abort_task(id),
        None => ptt.abort(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{BridgeConfig, NullSink, TEST_WAIT, TaskState};
    use crate::mic::{FakeMic, Microphone, SampleSink};
    use crate::os::FakeFactory;
    use crate::speech::{FakeSpeaker, Speaker};
    use std::sync::Mutex;

    /// A device that hangs until the gate opens.
    struct Hung(Arc<Mutex<()>>);
    impl Speaker for Hung {
        fn speak(&mut self, _: &str, _: f64) -> Result<(), String> {
            Ok(())
        }
        fn stop(&mut self) {
            drop(self.0.lock());
        }
    }
    impl Microphone for Hung {
        fn start(&mut self, _: SampleSink) -> Result<(), String> {
            Ok(())
        }
        fn stop(&mut self) {
            drop(self.0.lock());
        }
        fn running(&self) -> bool {
            false
        }
        fn label(&self) -> &'static str {
            "hung"
        }
        fn choose(&mut self, _: &str) {}
    }

    /// A bridge whose brain accepts the connection and then says nothing.
    fn bridge() -> (Bridge, std::net::TcpListener) {
        let brain = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let cfg = BridgeConfig {
            brain_url: format!("ws://{}/v1/session", brain.local_addr().unwrap()),
            seconds: 5,
        };
        (Bridge::new(cfg, Arc::new(FakeFactory), Arc::new(NullSink)), brain)
    }

    fn state(b: &Bridge) -> TaskState {
        b.tasks().last().unwrap().state
    }

    #[test]
    fn a_hung_speaker_or_microphone_does_not_hold_the_stop_back() {
        let (b, _brain) = bridge();
        let gate = Arc::new(Mutex::new(()));
        let shut = gate.lock().unwrap();
        let voice = Arc::new(Voice::new(Box::new(Hung(gate.clone()))));
        let ptt = Arc::new(Ptt::new(b.clone(), Box::new(Hung(gate.clone()))));
        ptt.press("dry-run", None).unwrap();
        let began = Instant::now();
        Stops::default().everything(&b, &voice, &ptt);
        assert!(began.elapsed() < Duration::from_secs(1));
        assert!(b.stopping(), "the task was told while both devices still hang");
        drop(shut);
        let end = Instant::now() + TEST_WAIT;
        while (state(&b) == TaskState::Running || ptt.recording()) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(state(&b), TaskState::Stopped);
        assert!(!ptt.recording());
    }

    #[test]
    fn stop_drops_a_request_that_waits_for_the_brain() {
        let (b, _brain) = bridge();
        let (voice, ptt) = (
            Arc::new(Voice::new(Box::new(FakeSpeaker::default()))),
            Arc::new(Ptt::new(b.clone(), Box::new(FakeMic::default()))),
        );
        let stops = Arc::new(Stops::default());
        let since = stops.count();
        let waits = {
            let stops = stops.clone();
            std::thread::spawn(move || stops.hold(since, &|| true, TEST_WAIT))
        };
        std::thread::sleep(Duration::from_millis(100));
        stops.everything(&b, &voice, &ptt);
        assert_eq!(waits.join().unwrap().unwrap_err().code, "cancelled");
        // Pressed after the wait and before the start: nothing starts either.
        assert_eq!(
            stops.start(since, &b, "hi", "dry-run", None).unwrap_err().code,
            "cancelled"
        );
        assert!(b.tasks().is_empty());
        // A new request is not held to an old press.
        assert!(stops.start(stops.count(), &b, "hi", "dry-run", None).is_ok());
    }

    #[test]
    fn a_late_stop_leaves_the_next_recording_alone() {
        let (b, _brain) = bridge();
        let mic = FakeMic::default();
        let ptt = Ptt::new(b, Box::new(mic.clone()));
        ptt.press("dry-run", None).unwrap();
        ptt.abort_task(99);
        assert!(ptt.recording() && mic.running_now());
        ptt.abort_task(1);
        assert!(!ptt.recording() && !mic.running_now());
    }
}
