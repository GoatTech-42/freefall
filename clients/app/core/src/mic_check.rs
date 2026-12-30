//! Settings, Voice: how loud the microphone is, and what the brain hears from
//! it. The test is a spoken request like any other, on backends that only
//! pretend: it never sees the screen or acts, and it ends once it was heard.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::audio;
use crate::bridge::{AppError, Bridge, BridgeConfig, NullSink, TaskInfo, TaskState};
use crate::mic::{Microphone, SampleSink};
use crate::os::{AppEntry, BackendFactory, FakeFactory, Prepared};
use crate::owner::OwnerToken;
use crate::voice::Ptt;
use freefall_client_core::protocol::Mode;

/// The level is read many times a second; without a reader the microphone closes.
const UNREAD: Duration = Duration::from_secs(1);
/// A microphone that gave sound and then nothing for this long is gone.
const SILENT: Duration = Duration::from_secs(1);
/// One that has just opened may take longer: a wireless headset changes its connection first.
const OPENING: Duration = Duration::from_secs(5);
/// Longest the brain may take to say what it heard.
const ANSWER: Duration = Duration::from_secs(40);

/// How loud a microphone is, and since when it says nothing. Silence is sound
/// too: an open microphone always sends samples.
#[derive(Default)]
struct Level {
    now: AtomicU32,
    /// When it opened, then when the last samples came; None while it is closed.
    heard: Mutex<Option<(Instant, Duration)>>,
}

impl Level {
    fn set(&self, level: f32, patience: Duration) {
        self.now.store(level.to_bits(), Ordering::SeqCst);
        *self.heard.lock().unwrap() = Some((Instant::now(), patience));
    }
    fn close(&self) {
        self.now.store(0, Ordering::SeqCst);
        *self.heard.lock().unwrap() = None;
    }
    fn gone(&self) -> bool {
        self.heard
            .lock()
            .unwrap()
            .is_some_and(|(at, patience)| at.elapsed() > patience)
    }
    fn get(&self) -> f64 {
        f32::from_bits(self.now.load(Ordering::SeqCst)).into()
    }
}

/// A microphone that also says how loud it is.
struct Metered {
    inner: Box<dyn Microphone>,
    level: Arc<Level>,
}

impl Microphone for Metered {
    fn choose(&mut self, device: &str) {
        self.inner.choose(device);
    }
    fn start(&mut self, mut sink: SampleSink) -> Result<(), String> {
        self.level.set(0.0, OPENING);
        let level = self.level.clone();
        self.inner
            .start(Box::new(move |samples| {
                level.set(audio::level(samples) as f32, SILENT);
                sink(samples);
            }))
            .inspect_err(|_| self.level.close())
    }
    fn stop(&mut self) {
        self.inner.stop();
        self.level.close();
    }
    fn running(&self) -> bool {
        self.inner.running()
    }
    fn label(&self) -> &'static str {
        self.inner.label()
    }
}

const GONE: &str = "the microphone sends nothing any more";

struct Meter {
    mic: Metered,
    /// When the level was last asked for; None while the microphone is closed.
    asked: Option<Instant>,
}

impl Meter {
    fn close(&mut self) {
        self.mic.stop();
        self.asked = None;
    }
}

/// The pretend backends, and a run that still asks nobody new to receive the voice.
struct Hearing;

impl BackendFactory for Hearing {
    fn client_name(&self) -> String {
        FakeFactory.client_name()
    }
    fn label(&self) -> &'static str {
        "microphone test"
    }
    fn build(&self, mode: Mode, private: Option<&str>) -> Result<Prepared, String> {
        FakeFactory.build(mode, private)
    }
    fn list_apps(&self) -> Result<Vec<AppEntry>, String> {
        Ok(Vec::new())
    }
}

pub struct MicCheck {
    bridge: Bridge,
    talk: Ptt,
    talk_level: Arc<Level>,
    meter: Arc<Mutex<Meter>>,
    meter_level: Arc<Level>,
}

impl MicCheck {
    /// Two microphones: one to listen for the test, one for the level alone.
    pub fn new(cfg: BridgeConfig, fake: bool, talk: Box<dyn Microphone>, meter: Box<dyn Microphone>) -> Self {
        let factory: Arc<dyn BackendFactory> = if fake { Arc::new(FakeFactory) } else { Arc::new(Hearing) };
        let bridge = Bridge::new(cfg, factory, Arc::new(NullSink));
        let (talk_level, meter_level) = (Arc::<Level>::default(), Arc::<Level>::default());
        MicCheck {
            talk: Ptt::new(
                bridge.clone(),
                Box::new(Metered {
                    inner: talk,
                    level: talk_level.clone(),
                }),
            ),
            bridge,
            talk_level,
            meter: Arc::new(Mutex::new(Meter {
                mic: Metered {
                    inner: meter,
                    level: meter_level.clone(),
                },
                asked: None,
            })),
            meter_level,
        }
    }

    /// The brain in use now, as the app's own tasks know it.
    pub fn brain(&self, owner: Option<OwnerToken>) {
        self.bridge.set_owner(owner);
    }

    /// Where it is, and the user's own server it was started with.
    pub fn brain_at(&self, url: &str, server: Option<&str>) {
        self.bridge.set_brain_url(url);
        self.bridge.set_server(server);
    }

    pub fn choose(&self, device: &str) {
        self.talk.choose(device);
        let mut m = self.meter.lock().unwrap();
        m.close();
        m.mic.choose(device);
    }

    /// How loud it is now, 0 to 1. The microphone opens for it, and closes by
    /// itself soon after nobody asks any more.
    pub fn level(&self) -> Result<f64, String> {
        if self.talk.recording() {
            return if self.talk_level.gone() {
                Err(GONE.into())
            } else {
                Ok(self.talk_level.get())
            };
        }
        let mut m = self.meter.lock().unwrap();
        if m.asked.is_some() && self.meter_level.gone() {
            m.close();
            return Err(GONE.into());
        }
        if m.asked.is_none() {
            m.mic.start(Box::new(|_| {}))?;
            let meter = self.meter.clone();
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(UNREAD / 5);
                    let mut m = meter.lock().unwrap();
                    match m.asked {
                        Some(t) if t.elapsed() < UNREAD => {}
                        Some(_) => return m.close(),
                        None => return,
                    }
                }
            });
        }
        m.asked = Some(Instant::now());
        Ok(self.meter_level.get())
    }

    pub fn begin(&self) -> Result<(), AppError> {
        self.meter.lock().unwrap().close();
        self.talk.press("dry-run", None)
    }

    /// Stop listening and wait for the words; "" when nothing was heard.
    pub fn end(&self) -> Result<String, AppError> {
        self.talk.release();
        let until = Instant::now() + ANSWER;
        loop {
            // Only those the user already accepted get the voice: a test asks nothing new.
            if let Some(ask) = self.bridge.overlay().confirm {
                self.bridge.answer_confirm(&ask.confirm_id, false);
            }
            let last = self.bridge.tasks().pop();
            if let Some(result) = last.as_ref().and_then(heard) {
                self.finish();
                return result;
            }
            if last.is_none() || Instant::now() > until {
                self.finish();
                return Err(AppError::with("generic", "the brain did not answer"));
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    /// The next test can begin once this one's session is gone.
    fn finish(&self) {
        self.bridge.stop_running();
        let until = Instant::now() + Duration::from_secs(3);
        while self.bridge.busy() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    pub fn cancel(&self) {
        self.talk.abort();
        self.bridge.stop_running();
    }
}

/// What a test came to; None while the brain is still working on it.
fn heard(task: &TaskInfo) -> Option<Result<String, AppError>> {
    if !task.text.is_empty() {
        return Some(Ok(task.text.clone()));
    }
    match (task.state, task.error.as_deref().unwrap_or_default()) {
        (TaskState::Running, _) => None,
        (TaskState::Failed, e) if !e.starts_with("no audio") && !e.starts_with("no speech heard") => {
            Some(Err(AppError::with("generic", e)))
        }
        _ => Some(Ok(String::new())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mic::FakeMic;

    fn check(talk: &FakeMic, meter: &FakeMic) -> MicCheck {
        let cfg = BridgeConfig {
            brain_url: "ws://127.0.0.1:1/v1/session".into(),
            seconds: 5,
        };
        MicCheck::new(cfg, false, Box::new(talk.clone()), Box::new(meter.clone()))
    }

    #[test]
    fn the_level_follows_the_microphone_which_closes_when_nobody_looks() {
        let mic = FakeMic::default();
        let c = check(&FakeMic::default(), &mic);
        assert_eq!(mic.opened(), 0);
        assert_eq!(c.level(), Ok(0.0));
        mic.feed(&[i16::MAX; 100]);
        assert!(c.level().unwrap() > 0.9);
        assert_eq!(mic.opened(), 1);
        let end = Instant::now() + Duration::from_secs(20);
        while mic.running_now() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!mic.running_now(), "closed by itself");
        assert_eq!(c.level(), Ok(0.0), "and it opens again");
        assert_eq!(mic.opened(), 2);
    }

    #[test]
    fn an_unplugged_microphone_is_closed_and_said_instead_of_freezing_the_level() {
        let mic = FakeMic::default();
        let c = check(&FakeMic::default(), &mic);
        c.level().unwrap();
        mic.feed(&[i16::MAX; 100]);
        let (start, end) = (Instant::now(), Instant::now() + Duration::from_secs(20));
        // Asked all the time, as the page does.
        while c.level().is_ok() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(start.elapsed() >= SILENT && Instant::now() < end);
        assert!(!mic.running_now(), "closed");
        assert_eq!(c.level(), Ok(0.0), "and tried again");
        assert_eq!(mic.opened(), 2);
    }

    #[test]
    fn a_microphone_that_does_not_open_says_why() {
        let c = check(
            &FakeMic::failing("no microphone found"),
            &FakeMic::failing("no microphone found"),
        );
        assert_eq!(c.level(), Err("no microphone found".into()));
        assert_eq!(c.begin().unwrap_err().code, "mic");
    }

    #[test]
    fn a_test_records_only_while_it_listens_and_ends_with_the_reason() {
        let (mic, meter) = (FakeMic::default(), FakeMic::default());
        let c = check(&mic, &meter);
        c.level().unwrap();
        c.begin().unwrap();
        assert!(mic.running_now() && !meter.running_now(), "one of them at a time");
        mic.feed(&[i16::MAX; 100]);
        assert!(c.level().unwrap() > 0.9, "the level of the test itself");
        let why = c.end().unwrap_err();
        assert!(!mic.running_now());
        assert!(why.detail.unwrap().contains("cannot reach the brain"));
        c.cancel();
    }

    #[test]
    fn the_words_the_brain_heard_are_the_result() {
        let mut t = TaskInfo {
            id: 1,
            text: String::new(),
            mode: "dry-run",
            app: None,
            state: TaskState::Running,
            lines: vec![],
            error: None,
            note: None,
        };
        assert!(heard(&t).is_none(), "still listening");
        t.text = "open the calculator".into();
        assert_eq!(heard(&t).unwrap().unwrap(), "open the calculator");
        t.text.clear();
        t.state = TaskState::Failed;
        t.error = Some("no speech heard".into());
        assert_eq!(heard(&t).unwrap().unwrap(), "");
        t.error = Some("provider error: 401".into());
        assert_eq!(heard(&t).unwrap().unwrap_err().detail.unwrap(), "provider error: 401");
    }
}
