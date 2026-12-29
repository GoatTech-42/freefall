//! The microphone behind one trait: a fake for tests, a command source on
//! Linux (`pw-record`, else `arecord`, already 24 kHz mono PCM16) and cpal
//! (WASAPI) on Windows. It is opened only while the talk key is held and
//! closed on release; nothing here keeps a stream open.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// Receives 24 kHz mono PCM16 samples from the microphone's thread.
pub type SampleSink = Box<dyn FnMut(&[i16]) + Send>;

pub trait Microphone: Send {
    /// The device to open next, by the name [`names`] gives; "" is the system's choice.
    fn choose(&mut self, _device: &str) {}
    /// Open the device and start delivering 24 kHz mono samples to `sink`.
    fn start(&mut self, sink: SampleSink) -> Result<(), String>;
    /// Close the device. Safe to repeat.
    fn stop(&mut self);
    fn running(&self) -> bool;
    /// A short label for the UI ("pw-record", "cpal", "fake").
    fn label(&self) -> &'static str;
}

/// A microphone that plays what a test feeds it.
#[derive(Clone, Default)]
pub struct FakeMic {
    inner: Arc<Mutex<FakeState>>,
}

#[derive(Default)]
struct FakeState {
    sink: Option<SampleSink>,
    opened: usize,
    closed: usize,
    fail: Option<String>,
    device: String,
}

impl FakeMic {
    pub fn device(&self) -> String {
        self.inner.lock().unwrap().device.clone()
    }
    pub fn failing(why: &str) -> Self {
        let m = FakeMic::default();
        m.inner.lock().unwrap().fail = Some(why.into());
        m
    }
    /// Deliver samples as if the device produced them (only while open).
    pub fn feed(&self, samples: &[i16]) {
        if let Some(s) = self.inner.lock().unwrap().sink.as_mut() {
            s(samples);
        }
    }
    pub fn running_now(&self) -> bool {
        self.inner.lock().unwrap().sink.is_some()
    }
    pub fn opened(&self) -> usize {
        self.inner.lock().unwrap().opened
    }
    pub fn closed(&self) -> usize {
        self.inner.lock().unwrap().closed
    }
}

impl Microphone for FakeMic {
    fn choose(&mut self, device: &str) {
        self.inner.lock().unwrap().device = device.into();
    }
    fn start(&mut self, sink: SampleSink) -> Result<(), String> {
        let mut s = self.inner.lock().unwrap();
        if let Some(why) = &s.fail {
            return Err(why.clone());
        }
        s.sink = Some(sink);
        s.opened += 1;
        Ok(())
    }
    fn stop(&mut self) {
        let mut s = self.inner.lock().unwrap();
        if s.sink.take().is_some() {
            s.closed += 1;
        }
    }
    fn running(&self) -> bool {
        self.inner.lock().unwrap().sink.is_some()
    }
    fn label(&self) -> &'static str {
        "fake"
    }
}

/// A synthetic microphone for `--fake` runs: a 300 Hz tone at real-time speed
/// while open. It never touches a real device.
#[derive(Default)]
pub struct ToneMic {
    stop: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Microphone for ToneMic {
    fn start(&mut self, mut sink: SampleSink) -> Result<(), String> {
        if self.thread.is_some() {
            return Ok(());
        }
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        self.stop = Some(tx);
        self.thread = Some(std::thread::spawn(move || {
            let mut n = 0usize;
            while matches!(
                rx.recv_timeout(std::time::Duration::from_millis(40)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ) {
                let block: Vec<i16> = (0..960)
                    .map(|i| (((n + i) as f64 * 2.0 * std::f64::consts::PI * 300.0 / 24_000.0).sin() * 12_000.0) as i16)
                    .collect();
                n += 960;
                sink(&block);
            }
        }));
        Ok(())
    }
    fn stop(&mut self) {
        self.stop.take();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
    fn running(&self) -> bool {
        self.thread.is_some()
    }
    fn label(&self) -> &'static str {
        "tone"
    }
}

/// A program that writes raw 24 kHz mono s16le PCM to its stdout. The
/// program is started on `start` and killed on `stop`.
pub struct CommandMic {
    candidates: Vec<(String, Vec<String>)>,
    label: &'static str,
    child: Option<Child>,
    reader: Option<JoinHandle<()>>,
}

impl CommandMic {
    /// `candidates`: programs tried in order until one starts.
    pub fn new(label: &'static str, candidates: Vec<(String, Vec<String>)>) -> Self {
        CommandMic {
            candidates,
            label,
            child: None,
            reader: None,
        }
    }

    /// Linux: PipeWire's `pw-record`, else ALSA's `arecord`.
    pub fn linux() -> Self {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        CommandMic::new(
            "pw-record",
            vec![
                (
                    "pw-record".into(),
                    s(&["--rate", "24000", "--channels", "1", "--format", "s16", "-"]),
                ),
                (
                    "arecord".into(),
                    s(&["-q", "-t", "raw", "-f", "S16_LE", "-r", "24000", "-c", "1"]),
                ),
            ],
        )
    }
}

impl Microphone for CommandMic {
    fn start(&mut self, mut sink: SampleSink) -> Result<(), String> {
        if self.child.is_some() {
            return Ok(());
        }
        let mut last = String::from("no recorder program is set");
        for (program, args) in &self.candidates {
            match Command::new(program)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(mut child) => {
                    let mut out = child.stdout.take().ok_or("no recorder output")?;
                    self.reader = Some(std::thread::spawn(move || {
                        let mut buf = [0u8; 4096];
                        let mut odd: Option<u8> = None;
                        while let Ok(n) = out.read(&mut buf) {
                            if n == 0 {
                                break;
                            }
                            let mut bytes = Vec::with_capacity(n + 1);
                            bytes.extend(odd.take());
                            bytes.extend_from_slice(&buf[..n]);
                            if bytes.len() % 2 == 1 {
                                odd = bytes.pop();
                            }
                            let samples: Vec<i16> = bytes
                                .chunks_exact(2)
                                .map(|b| i16::from_le_bytes([b[0], b[1]]))
                                .collect();
                            sink(&samples);
                        }
                    }));
                    self.child = Some(child);
                    self.label = if program == "arecord" { "arecord" } else { "pw-record" };
                    return Ok(());
                }
                Err(e) => last = format!("cannot start {program}: {e}"),
            }
        }
        Err(last)
    }

    fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some(r) = self.reader.take() {
            let _ = r.join();
        }
    }

    fn running(&self) -> bool {
        self.child.is_some()
    }

    fn label(&self) -> &'static str {
        self.label
    }
}

impl Drop for CommandMic {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The platform's microphone: PipeWire or ALSA tools on Linux, cpal on Windows.
pub fn system_mic() -> Box<dyn Microphone> {
    #[cfg(windows)]
    {
        Box::new(cpal_mic::CpalMic::new())
    }
    #[cfg(not(windows))]
    {
        Box::new(CommandMic::linux())
    }
}

/// The microphones to choose from. Empty where the choice is made in the
/// system's own sound settings (Linux).
pub fn names() -> Vec<String> {
    #[cfg(windows)]
    {
        cpal_mic::names()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Windows (WASAPI through cpal). Unverified: type-checked from Linux only.
#[cfg(windows)]
mod cpal_mic {
    use super::{Microphone, SampleSink};
    use crate::audio::Resampler;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use std::sync::mpsc::{Sender, channel};
    use std::thread::JoinHandle;

    fn name(dev: &cpal::Device) -> Option<String> {
        dev.description().ok().map(|d| d.name().to_string())
    }

    pub fn names() -> Vec<String> {
        let mut all: Vec<String> = cpal::default_host()
            .input_devices()
            .map(|devices| devices.filter_map(|d| name(&d)).collect())
            .unwrap_or_default();
        all.sort();
        all.dedup();
        all
    }

    pub struct CpalMic {
        device: String,
        stop: Option<Sender<()>>,
        thread: Option<JoinHandle<()>>,
    }

    impl CpalMic {
        pub fn new() -> Self {
            CpalMic {
                device: String::new(),
                stop: None,
                thread: None,
            }
        }
    }

    impl Microphone for CpalMic {
        fn choose(&mut self, device: &str) {
            self.device = device.into();
        }
        fn start(&mut self, sink: SampleSink) -> Result<(), String> {
            if self.thread.is_some() {
                return Ok(());
            }
            let (stop_tx, stop_rx) = channel::<()>();
            let (ready_tx, ready_rx) = channel::<Result<(), String>>();
            let device = self.device.clone();
            // The stream lives on its own thread: it is not Send on every host.
            self.thread = Some(std::thread::spawn(move || {
                let built = (|| -> Result<cpal::Stream, String> {
                    let host = cpal::default_host();
                    // Never another one than the user picked: they would talk to nobody.
                    let dev = if device.is_empty() {
                        host.default_input_device().ok_or("no microphone found")?
                    } else {
                        host.input_devices()
                            .map_err(|e| e.to_string())?
                            .find(|d| name(d).as_deref() == Some(&device))
                            .ok_or_else(|| format!("{device} is not connected"))?
                    };
                    let cfg = dev.default_input_config().map_err(|e| e.to_string())?;
                    let mut rs = Resampler::new(cfg.sample_rate(), cfg.channels());
                    let mut sink = sink;
                    let format = cfg.sample_format();
                    let config = cfg.config();
                    let err = |e: cpal::Error| eprintln!("microphone: {e}");
                    let stream = match format {
                        cpal::SampleFormat::F32 => {
                            dev.build_input_stream(config, move |d: &[f32], _: &_| sink(&rs.push_f32(d)), err, None)
                        }
                        cpal::SampleFormat::I16 => {
                            dev.build_input_stream(config, move |d: &[i16], _: &_| sink(&rs.push_i16(d)), err, None)
                        }
                        other => return Err(format!("unsupported microphone format {other}")),
                    }
                    .map_err(|e| e.to_string())?;
                    stream.play().map_err(|e| e.to_string())?;
                    Ok(stream)
                })();
                match built {
                    Ok(stream) => {
                        let _ = ready_tx.send(Ok(()));
                        let _ = stop_rx.recv();
                        drop(stream);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            }));
            self.stop = Some(stop_tx);
            match ready_rx.recv() {
                Ok(Ok(())) => Ok(()),
                Ok(Err(e)) => {
                    self.stop();
                    Err(e)
                }
                Err(_) => {
                    self.stop();
                    Err("the microphone thread ended".into())
                }
            }
        }

        fn stop(&mut self) {
            if let Some(tx) = self.stop.take() {
                let _ = tx.send(());
            }
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }

        fn running(&self) -> bool {
            self.thread.is_some()
        }

        fn label(&self) -> &'static str {
            "cpal"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    #[cfg(unix)]
    use std::time::Instant;

    #[test]
    fn the_tone_mic_makes_real_time_audio_and_stops() {
        let mut m = ToneMic::default();
        let n = Arc::new(AtomicUsize::new(0));
        let c = n.clone();
        m.start(Box::new(move |s| {
            c.fetch_add(s.len(), Ordering::SeqCst);
        }))
        .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        m.stop();
        let got = n.load(Ordering::SeqCst);
        assert!((2000..=8000).contains(&got), "{got}");
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(n.load(Ordering::SeqCst), got, "nothing after stop");
        assert!(!m.running());
    }

    #[test]
    fn the_fake_mic_delivers_only_while_open() {
        let mut m = FakeMic::default();
        let got = Arc::new(AtomicUsize::new(0));
        let g = got.clone();
        m.feed(&[1, 2, 3]);
        m.start(Box::new(move |s| {
            g.fetch_add(s.len(), Ordering::SeqCst);
        }))
        .unwrap();
        m.feed(&[1, 2, 3]);
        assert!(m.running());
        m.stop();
        m.feed(&[1, 2, 3]);
        assert_eq!(got.load(Ordering::SeqCst), 3);
        assert_eq!((m.opened(), m.closed()), (1, 1));
        m.stop();
        assert_eq!(m.closed(), 1, "stop is safe to repeat");
    }

    #[cfg(unix)]
    #[test]
    fn a_command_mic_reads_pcm_from_the_program_and_stops_it() {
        // `head -c` stands in for the recorder: 4001 bytes of 0x01, an odd count.
        let mut m = CommandMic::new(
            "test",
            vec![(
                "sh".into(),
                vec![
                    "-c".into(),
                    "head -c 4001 /dev/zero | tr '\\0' '\\1'; exec sleep 30".into(),
                ],
            )],
        );
        let samples = Arc::new(Mutex::new(Vec::<i16>::new()));
        let s = samples.clone();
        m.start(Box::new(move |x| s.lock().unwrap().extend_from_slice(x)))
            .unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while samples.lock().unwrap().len() < 2000 {
            assert!(Instant::now() < end, "no samples");
            std::thread::sleep(Duration::from_millis(20));
        }
        let t = Instant::now();
        m.stop();
        assert!(
            t.elapsed() < Duration::from_secs(5),
            "the program was killed, not waited out"
        );
        assert!(!m.running());
        let got = samples.lock().unwrap();
        assert_eq!(got.len(), 2000, "the odd last byte is not a sample");
        assert!(got.iter().all(|s| *s == 0x0101));
    }

    #[test]
    fn a_missing_recorder_says_so_and_the_next_candidate_is_tried() {
        let mut m = CommandMic::new("x", vec![("freefall-no-such-recorder".into(), vec![])]);
        let err = m.start(Box::new(|_| {})).unwrap_err();
        assert!(err.contains("freefall-no-such-recorder"), "{err}");
        #[cfg(windows)]
        let ok_cmd = ("cmd".into(), vec!["/C".into(), "exit 0".into()]);
        #[cfg(not(windows))]
        let ok_cmd = ("sh".into(), vec!["-c".into(), "exit 0".into()]);
        let mut m = CommandMic::new("x", vec![("freefall-no-such-recorder".into(), vec![]), ok_cmd]);
        assert!(m.start(Box::new(|_| {})).is_ok());
        m.stop();
    }
}
