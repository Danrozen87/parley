//! Microphone in, speaker out, and the small amount of DSP in between.
//!
//! All of it runs at speech rates on one core's spare change, so it is written for
//! clarity: a 6th-order low-pass and linear interpolation are plenty for voice.

use crate::cfg::{log, Cfg};
use crate::vad::{FRAME, RATE};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, InterfaceType, SizedSample};
use std::collections::VecDeque;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    z: [f32; 2],
}

impl Biquad {
    fn lowpass(cutoff: f32, rate: f32, q: f32) -> Biquad {
        let w = 2.0 * std::f32::consts::PI * cutoff / rate;
        let (alpha, cos) = (w.sin() / (2.0 * q), w.cos());
        let a0 = 1.0 + alpha;
        Biquad { b: [(1.0 - cos) / 2.0 / a0, (1.0 - cos) / a0, (1.0 - cos) / 2.0 / a0], a: [-2.0 * cos / a0, (1.0 - alpha) / a0], z: [0.0; 2] }
    }

    fn run(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// Streaming sample-rate converter: band-limit to the lower rate, then interpolate.
pub struct Resampler {
    step: f64,
    pos: f64,
    prev: f32,
    down: bool,
    lp: Option<[Biquad; 3]>,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Resampler {
        let (from, to) = (from.max(1), to.max(1));
        // 6th-order Butterworth just under the lower rate's Nyquist, run at the higher rate:
        // what would alias (or image) is 30 dB down before it can land on speech.
        let lp = (from != to).then(|| {
            let (cut, rate) = (0.425 * from.min(to) as f32, from.max(to) as f32);
            [0.5176, std::f32::consts::FRAC_1_SQRT_2, 1.9319].map(|q| Biquad::lowpass(cut, rate, q))
        });
        Resampler { step: f64::from(from) / f64::from(to), pos: 0.0, prev: 0.0, down: from > to, lp }
    }

    fn filter(lp: &mut Option<[Biquad; 3]>, x: f32) -> f32 {
        lp.iter_mut().flatten().fold(x, |x, stage| stage.run(x))
    }

    pub fn run(&mut self, input: &[f32], out: &mut Vec<f32>) {
        for &raw in input {
            let x = if self.down { Self::filter(&mut self.lp, raw) } else { raw };
            while self.pos < 1.0 {
                let y = self.prev + (x - self.prev) * self.pos as f32;
                out.push(if self.down { y } else { Self::filter(&mut self.lp, y) });
                self.pos += self.step;
            }
            self.pos -= 1.0;
            self.prev = x;
        }
    }
}

fn pick(devices: impl Iterator<Item = cpal::Device>, want: &str) -> Option<cpal::Device> {
    let want = want.trim().to_lowercase();
    if want.is_empty() {
        return None;
    }
    let mut devices = devices;
    devices.find(|d| d.description().is_ok_and(|x| x.name().to_lowercase().contains(&want)))
}

/// Does this output reach only the user's ears? cpal's CoreAudio backend reports a device's
/// name but not its kind, so on macOS the name is the evidence: AirPods, "External
/// Headphones", any headset. A speaker is never guessed to be headphones; the cost of a
/// miss is only that `barge_in = on` has to be set by hand.
pub fn is_headphones(name: &str) -> bool {
    let n = name.to_lowercase();
    ["airpods", "earpods", "headphone", "headset", "earbud", "earphone", "wh-1000", "wf-1000", "wh1000", "wf1000"].iter().any(|k| n.contains(k))
}

/// Where the system cannot tell what is behind an output (Linux: ALSA reports a sound
/// server, PipeWire or PulseAudio, and not the headphones or the Bluetooth headset it
/// routes to), the output is taken for loudspeakers unless its name says otherwise. This
/// is said in `status` and `doctor`.
pub const UNKNOWN_OUTPUT: &str = "the sound system does not say whether headphones or a Bluetooth headset are behind it, so it is treated as loudspeakers: talking over the voice is off. Set headphones = on if you wear them.";

/// Can this platform tell headphones and wireless devices apart from loudspeakers?
pub fn output_kind_known() -> bool {
    cfg!(any(target_os = "macos", windows))
}

/// The output parley speaks on and what is known of it, for `status`: its name, how it is
/// attached, whether it is taken for headphones, and when parley last played on it.
pub fn speaker_story(cfg: &Cfg) -> String {
    let (name, kind) = match std::env::var("PARLEY_SPK_FILE") {
        Ok(path) => (format!("file {path}"), String::new()),
        Err(_) => {
            let host = cpal::default_host();
            let dev = host.output_devices().ok().and_then(|d| pick(d, cfg.get("output_device"))).or_else(|| host.default_output_device());
            let desc = dev.as_ref().and_then(|d| d.description().ok().map(|x| (d, x)));
            let Some((dev, desc)) = desc else { return "no audio output found".to_string() };
            let name = desc.name().to_string();
            let wireless = is_wireless_mic(&name) || attached(dev, &desc) == InterfaceType::Bluetooth;
            let typed = matches!(desc.device_type(), cpal::DeviceType::Headphones | cpal::DeviceType::Headset | cpal::DeviceType::Earpiece);
            let kind = match cfg.get("headphones") {
                "on" => "headphones (headphones = on)".to_string(),
                "off" => "loudspeakers (headphones = off)".to_string(),
                _ if typed => "headphones, as the system says".to_string(),
                _ if is_headphones(&name) => "headphones, by its name".to_string(),
                _ if output_kind_known() => "loudspeakers".to_string(),
                _ => UNKNOWN_OUTPUT.to_string(),
            };
            (name.clone(), if wireless { format!("Bluetooth, {kind}") } else { kind })
        }
    };
    let last = match last_output() {
        Some((was, at)) if was == name => at.elapsed().map_or(String::new(), |ago| format!("; last sound {} ago", text_ago(ago))),
        Some(_) => "; parley last played on another output".to_string(),
        None => String::new(),
    };
    if kind.is_empty() {
        format!("{name}{last}")
    } else {
        format!("{name}: {kind}{last}")
    }
}

/// "12 s", "4 min", "3 h".
fn text_ago(d: Duration) -> String {
    match d.as_secs() {
        s if s < 120 => format!("{s} s"),
        s if s < 7200 => format!("{} min", s / 60),
        s => format!("{} h", s / 3600),
    }
}

/// The `headphones` setting has the last word: on, off, or auto (what the device says).
fn headphones_by(cfg: &Cfg, detected: bool) -> bool {
    match cfg.get("headphones") {
        "on" => true,
        "off" => false,
        _ => detected,
    }
}

/// A microphone on a wireless headset: opening it drops the headset to call quality.
pub fn is_wireless_mic(name: &str) -> bool {
    let n = name.to_lowercase();
    ["airpods", "headset", "earbud", "buds", "bluetooth", "hands-free"].iter().any(|k| n.contains(k))
}

/// How a device is attached. cpal's CoreAudio backend leaves this unknown, but the device's
/// UID says it in a way no language setting or renaming changes: built-in devices are
/// "BuiltIn...", Bluetooth ones are their address ("AC-90-85-01-02-03:input"), and USB
/// ones belong to "AppleUSBAudioEngine". On Linux the id is an ALSA device name, and the
/// one kind it shows is a Bluetooth device reached through BlueALSA ("bluealsa:..."). A
/// headset routed by PipeWire or PulseAudio is behind "pipewire", "pulse" or "default",
/// which say nothing, so it stays unknown and is taken for what its name says.
pub fn link(reported: InterfaceType, uid: &str) -> InterfaceType {
    let address = |s: &str| {
        let head = s.split(':').next().unwrap_or("");
        head.len() == 17 && head.split('-').count() == 6 && head.split('-').all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()))
    };
    match reported {
        InterfaceType::Unknown if uid.starts_with("BuiltIn") => InterfaceType::BuiltIn,
        InterfaceType::Unknown if address(uid) => InterfaceType::Bluetooth,
        InterfaceType::Unknown if uid.starts_with("AppleUSBAudioEngine") => InterfaceType::Usb,
        InterfaceType::Unknown if uid.starts_with("bluealsa") => InterfaceType::Bluetooth,
        other => other,
    }
}

/// Talking over parley's voice only works when the microphone cannot hear that voice, which
/// is a fact about the output alone: headphones with the Mac's own microphone still qualify.
pub fn barge_in(setting: &str, headphones: bool) -> bool {
    match setting {
        "on" => true,
        "off" => false,
        _ => headphones,
    }
}

/// One input as the system lists it: name, how it is attached, and whether it is the default.
pub type Input = (String, InterfaceType, bool);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Why {
    /// `input_device` names it.
    Configured,
    /// The system default, and nothing speaks against it.
    Default,
    /// The default is a wireless headset's microphone; this one leaves the headset alone.
    SparesHeadset,
    /// The default is a wireless headset's microphone and there is nothing else to use.
    HeadsetOnly,
    /// A recording standing in for the microphone (tests).
    File,
}

fn wireless(input: &Input) -> bool {
    input.1 == InterfaceType::Bluetooth || is_wireless_mic(&input.0)
}

/// How good a stand-in for a headset's microphone this input is; 0 means never. Only inputs
/// known to be real, wired microphones qualify: an unknown one may be a virtual device that
/// delivers silence, or a phone that would wake up.
fn stand_in(input: &Input) -> u8 {
    let name = input.0.to_lowercase();
    match input.1 {
        _ if wireless(input) => 0,
        InterfaceType::BuiltIn => 3,
        _ if ["macbook", "imac", "built-in", "builtin", "internal", "hda intel"].iter().any(|k| name.contains(k)) => 2,
        InterfaceType::Usb | InterfaceType::Thunderbolt | InterfaceType::FireWire | InterfaceType::Pci | InterfaceType::Line => 1,
        _ => 0,
    }
}

/// Which microphone to open, and why. A configured `input_device` always wins. Otherwise the
/// system default, unless that is a wireless headset: opening its microphone switches the
/// headset to the call profile and degrades everything it plays, so the Mac's own
/// microphone is used instead when there is one.
pub fn choose_mic(want: &str, inputs: &[Input]) -> Option<(usize, Why)> {
    let want = want.trim().to_lowercase();
    if !want.is_empty() && want != "auto" {
        if let Some(i) = inputs.iter().position(|d| d.0.to_lowercase().contains(&want)) {
            return Some((i, Why::Configured));
        }
    }
    let default = inputs.iter().position(|d| d.2).or((!inputs.is_empty()).then_some(0))?;
    if !wireless(&inputs[default]) {
        return Some((default, Why::Default));
    }
    // The first of the best: `max_by_key` would take the last on a tie.
    let best = (0..inputs.len()).rev().max_by_key(|i| stand_in(&inputs[*i])).filter(|i| stand_in(&inputs[*i]) > 0);
    Some(best.map_or((default, Why::HeadsetOnly), |i| (i, Why::SparesHeadset)))
}

/// The outcome of `choose_mic` in words, for `doctor`, `status` and the log.
#[derive(Clone, Debug, PartialEq)]
pub struct MicPlan {
    pub name: String,
    pub why: Why,
    /// The default input that was passed over.
    pub instead_of: Option<String>,
    /// Listening on this microphone puts a headset into call quality.
    pub call_quality: bool,
}

impl MicPlan {
    pub fn of(want: &str, inputs: &[Input]) -> Option<(usize, MicPlan)> {
        let (i, why) = choose_mic(want, inputs)?;
        let passed_over = || inputs.iter().find(|d| d.2).or(inputs.first()).map(|d| d.0.clone());
        let instead_of = (why == Why::SparesHeadset).then(passed_over).flatten();
        Some((i, MicPlan { name: inputs[i].0.clone(), why, instead_of, call_quality: wireless(&inputs[i]) }))
    }

    pub fn story(&self) -> String {
        let name = &self.name;
        match (self.why, &self.instead_of) {
            (Why::Configured, _) => format!("{name} (set as input_device)"),
            (Why::Default, _) => format!("{name} (the system default)"),
            (Why::SparesHeadset, Some(other)) => format!("{name}, not the default {other}: a headset's own microphone would drop it to call quality"),
            (Why::SparesHeadset, None) => format!("{name}, so the headset keeps full quality"),
            (Why::HeadsetOnly, _) => format!("{name} (a headset's own microphone, and no other microphone was found)"),
            (Why::File, _) => name.clone(),
        }
    }
}

/// `PARLEY_INPUTS` stands in for the system's device list, as `name|kind|default; ...`,
/// so the choice can be tested end to end without hardware.
fn listed(spec: &str) -> Vec<Input> {
    let one = |d: &str| {
        let mut f = d.split('|').map(str::trim);
        let name = f.next().filter(|n| !n.is_empty())?.to_string();
        let kind = match f.next().unwrap_or("") {
            "builtin" => InterfaceType::BuiltIn,
            "bluetooth" => InterfaceType::Bluetooth,
            "usb" => InterfaceType::Usb,
            "virtual" => InterfaceType::Virtual,
            _ => InterfaceType::Unknown,
        };
        Some((name, kind, f.next() == Some("default")))
    };
    spec.split(';').filter_map(one).collect()
}

fn attached(dev: &cpal::Device, desc: &cpal::DeviceDescription) -> InterfaceType {
    let linked = link(desc.interface_type(), dev.id().ok().as_ref().map_or("", |id| id.id()));
    if cfg!(windows) {
        return by_kind(linked, desc.device_type());
    }
    linked
}

/// On Windows, WASAPI says how most devices are attached (cpal reads the enumerator: HDAUDIO
/// built in, USB, BTHENUM Bluetooth) and what they are (the form factor: headphones, headset,
/// speakers). A Bluetooth headset's microphone is the exception: it comes through the
/// hands-free enumerator, which cpal does not name, so it is unknown. An unknown device that
/// says it is a headset or a handset is taken for that: a wired headset is reported as
/// built in or USB, and keeps its own kind.
pub fn by_kind(reported: InterfaceType, kind: cpal::DeviceType) -> InterfaceType {
    match (reported, kind) {
        (InterfaceType::Unknown, cpal::DeviceType::Headset | cpal::DeviceType::Handset) => InterfaceType::Bluetooth,
        (other, _) => other,
    }
}

/// The system's inputs, in its order, with the devices themselves.
fn inputs(host: &cpal::Host) -> (Vec<cpal::Device>, Vec<Input>) {
    let default = host.default_input_device().and_then(|d| d.id().ok());
    let devices: Vec<cpal::Device> = host.input_devices().map(Iterator::collect).unwrap_or_default();
    let describe = |d: &cpal::Device| {
        let desc = d.description().ok()?;
        Some((desc.name().to_string(), attached(d, &desc), default.is_some() && d.id().ok() == default))
    };
    let (devices, list): (Vec<_>, Vec<_>) = devices.into_iter().filter_map(|d| describe(&d).map(|i| (d, i))).unzip();
    (devices, list)
}

/// Which microphone a session would use, without opening it.
pub fn mic_plan(cfg: &Cfg) -> Result<MicPlan, String> {
    let want = cfg.get("input_device");
    if let Ok(spec) = std::env::var("PARLEY_INPUTS") {
        return MicPlan::of(want, &listed(&spec)).map(|(_, p)| p).ok_or_else(|| "no microphone found".to_string());
    }
    if let Ok(path) = std::env::var("PARLEY_MIC_FILE") {
        return Ok(MicPlan { name: format!("file {path}"), why: Why::File, instead_of: None, call_quality: false });
    }
    MicPlan::of(want, &inputs(&cpal::default_host()).1).map(|(_, p)| p).ok_or_else(|| "no microphone found".to_string())
}

fn describe(e: &cpal::Error, what: &str) -> String {
    match e.kind() {
        ErrorKind::PermissionDenied => format!("{what} permission denied"),
        _ => format!("{what}: {e}"),
    }
}

pub enum Got {
    Frame(Vec<f32>),
    Timeout,
    /// The source ended (only a test or file source does).
    Closed,
}

/// Tests (`PARLEY_MIC_ECHO`, with `PARLEY_MIC_FILE` and `PARLEY_SPK_FILE`): what the file
/// speaker plays reaches the recorded microphone too, as a laptop's speakers reach its
/// microphone in a room. Frames of 16 kHz, heard before the recording's next one; a drain
/// throws them away, as it throws away what a real microphone queued.
static ECHO: Mutex<VecDeque<Vec<f32>>> = Mutex::new(VecDeque::new());

fn echo_on() -> bool {
    std::env::var_os("PARLEY_MIC_ECHO").is_some()
}

fn echo() -> std::sync::MutexGuard<'static, VecDeque<Vec<f32>>> {
    ECHO.lock().unwrap_or_else(|e| e.into_inner())
}

/// The microphone as a stream of 20 ms, 16 kHz mono frames.
pub struct Mic {
    rx: Receiver<Vec<f32>>,
    _stream: Option<cpal::Stream>,
    /// Which microphone this is and why it was chosen.
    pub plan: MicPlan,
    /// Fed from a file: skips the checks that only make sense for hardware.
    pub synthetic: bool,
}

/// The standby's choice (standby.rs): as a listener's, except that a wireless headset's own
/// microphone is passed over for a built-in, wired or USB one even when `input_device` names
/// it. The standby listens for hours, and the headset should keep its full sound.
pub fn standby_plan(want: &str, inputs: &[Input]) -> Option<(usize, MicPlan)> {
    let chosen = MicPlan::of(want, inputs)?;
    if chosen.1.call_quality {
        if let Some(spared) = MicPlan::of("auto", inputs).filter(|(_, p)| !p.call_quality) {
            return Some(spared);
        }
    }
    Some(chosen)
}

/// Which microphone the standby would use, without opening it.
pub fn standby_mic_plan(cfg: &Cfg) -> Result<MicPlan, String> {
    if let Ok(spec) = std::env::var("PARLEY_INPUTS") {
        return standby_plan(cfg.get("input_device"), &listed(&spec)).map(|(_, p)| p).ok_or_else(|| "no microphone found".to_string());
    }
    if std::env::var("PARLEY_MIC_FILE").is_ok() {
        return mic_plan(cfg);
    }
    standby_plan(cfg.get("input_device"), &inputs(&cpal::default_host()).1).map(|(_, p)| p).ok_or_else(|| "no microphone found".to_string())
}

impl Mic {
    pub fn open(cfg: &Cfg) -> Result<Mic, String> {
        Mic::open_as(cfg, false)
    }

    /// The standby's microphone (`standby_plan`).
    pub fn open_standby(cfg: &Cfg) -> Result<Mic, String> {
        Mic::open_as(cfg, true)
    }

    fn open_as(cfg: &Cfg, standby: bool) -> Result<Mic, String> {
        if let Ok(path) = std::env::var("PARLEY_MIC_FILE") {
            return Mic::from_file(&path, mic_plan(cfg)?);
        }
        let (mut devices, list) = inputs(&cpal::default_host());
        let plan = if standby { standby_plan(cfg.get("input_device"), &list) } else { MicPlan::of(cfg.get("input_device"), &list) };
        let (i, plan) = plan.ok_or("no microphone found")?;
        let dev = devices.swap_remove(i);
        let sc = dev.default_input_config().map_err(|e| describe(&e, "microphone"))?;
        let (tx, rx) = mpsc::sync_channel(256);
        let stream = match input::<f32>(&dev, &sc, tx.clone()) {
            Err(e) if e.kind() == ErrorKind::UnsupportedConfig => input::<i16>(&dev, &sc, tx),
            other => other,
        }
        .map_err(|e| describe(&e, "microphone"))?;
        stream.play().map_err(|e| describe(&e, "microphone"))?;
        Ok(Mic { rx, _stream: Some(stream), plan, synthetic: false })
    }

    /// Raw 16 kHz mono s16le (or such a WAV) played as if it were the microphone.
    fn from_file(path: &str, plan: MicPlan) -> Result<Mic, String> {
        let mut bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        if bytes.starts_with(b"RIFF") && bytes.len() > 44 {
            bytes.drain(..44);
        }
        let fast = std::env::var_os("PARLEY_FAST").is_some();
        let (tx, rx) = mpsc::sync_channel(256);
        std::thread::spawn(move || {
            let began = Instant::now();
            for (i, chunk) in bytes.as_chunks::<{ FRAME * 2 }>().0.iter().enumerate() {
                let frame = chunk.as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0).collect();
                if tx.send(frame).is_err() {
                    return;
                }
                // Paced against the clock, not frame by frame: a sleep always overshoots a
                // little, and fifty of those a second would play the recording slow.
                if !fast {
                    std::thread::sleep((began + Duration::from_millis(20) * (i as u32 + 1)).saturating_duration_since(Instant::now()));
                }
            }
        });
        Ok(Mic { rx, _stream: None, plan, synthetic: true })
    }

    pub fn recv(&self, wait: Duration) -> Got {
        if self.synthetic {
            if let Some(f) = echo().pop_front() {
                return Got::Frame(f);
            }
        }
        match self.rx.recv_timeout(wait) {
            Ok(f) => Got::Frame(f),
            Err(RecvTimeoutError::Timeout) => Got::Timeout,
            Err(RecvTimeoutError::Disconnected) => Got::Closed,
        }
    }

    /// Throw away whatever was captured so far (parley's own voice, a chime).
    pub fn drain(&self) {
        if self.synthetic {
            echo().clear();
        } else {
            while self.rx.try_recv().is_ok() {}
        }
    }
}

fn input<T>(dev: &cpal::Device, sc: &cpal::SupportedStreamConfig, tx: SyncSender<Vec<f32>>) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let ch = usize::from(sc.channels().max(1));
    let mut rs = Resampler::new(sc.sample_rate(), RATE);
    let (mut mono, mut acc) = (Vec::new(), Vec::new());
    dev.build_input_stream(
        sc.config(),
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            mono.clear();
            mono.extend(data.chunks_exact(ch).map(|f| f.iter().map(|s| f32::from_sample_(*s)).sum::<f32>() / ch as f32));
            rs.run(&mono, &mut acc);
            while acc.len() >= FRAME {
                let rest = acc.split_off(FRAME);
                // A full queue means nobody is listening right now; dropping is correct.
                let _ = tx.try_send(std::mem::replace(&mut acc, rest));
            }
        },
        |e| log(&format!("microphone stream: {e}")),
        None,
    )
}

#[derive(Clone, Copy)]
pub enum Chime {
    /// Your turn: parley is listening.
    Ready,
    /// Got it: your words are on their way to Claude.
    Heard,
    /// The open floor has closed: from here on, say "Claude" first.
    Sleep,
    /// Something failed; a spoken notice may follow.
    Error,
    /// Claude is still working: nothing to say, nothing to do.
    Pulse,
    /// You were heard: played the instant you start talking while Claude works.
    Tick,
    /// Just the name was said: the next sentence is taken. Short, so it cannot eat that
    /// sentence's first words, and soft.
    Armed,
}

impl Chime {
    /// Notes as (Hz, ms), and how loud. The pulse is half as loud as the others and shorter
    /// than anything the turn detector accepts as speech, so it can never be taken for a turn.
    /// The tick is one note two octaves above the pulse and a fifth of its length: too short
    /// even to start a take, and not to be confused with "still working".
    fn notes(self) -> (&'static [(f32, u32)], f32) {
        match self {
            Chime::Ready => (&[(660.0, 70), (990.0, 110)], 0.14),
            Chime::Heard => (&[(990.0, 70)], 0.14),
            Chime::Sleep => (&[(660.0, 90), (440.0, 140)], 0.14),
            Chime::Error => (&[(330.0, 200)], 0.14),
            Chime::Pulse => (&[(392.0, 80), (523.25, 110)], 0.07),
            Chime::Tick => (&[(1568.0, 36)], 0.06),
            Chime::Armed => (&[(523.25, 60), (659.25, 90)], 0.10),
        }
    }

    /// A recorded sound that replaces the notes, built into the binary: 16-bit PCM WAV.
    fn recording(self) -> Option<&'static [u8]> {
        match self {
            Chime::Ready => Some(include_bytes!("../sounds/ready.wav")),
            Chime::Heard => Some(include_bytes!("../sounds/heard.wav")),
            Chime::Error => Some(include_bytes!("../sounds/error.wav")),
            _ => None,
        }
    }
}

/// The samples of a 16-bit PCM WAV as mono, with its rate. None for anything else.
pub fn wav(bytes: &[u8]) -> Option<(Vec<f32>, u32)> {
    let u16le = |i: usize| bytes.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32le = |i: usize| bytes.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    if bytes.get(0..4)? != b"RIFF" || bytes.get(8..12)? != b"WAVE" {
        return None;
    }
    let (mut at, mut fmt) = (12, None);
    while at + 8 <= bytes.len() {
        let (id, len) = (&bytes[at..at + 4], u32le(at + 4)? as usize);
        let body = at + 8;
        match id {
            b"fmt " => fmt = Some((u16le(body)?, u16le(body + 2)?, u32le(body + 4)?, u16le(body + 14)?)),
            b"data" => {
                let (format, channels, rate, bits) = fmt?;
                if format != 1 || bits != 16 || channels == 0 {
                    return None;
                }
                let ch = usize::from(channels);
                let data = bytes.get(body..(body + len).min(bytes.len()))?;
                let mono = data
                    .chunks_exact(2 * ch)
                    .map(|f| f.as_chunks::<2>().0.iter().map(|s| f32::from(i16::from_le_bytes([s[0], s[1]])) / 32768.0).sum::<f32>() / ch as f32)
                    .collect();
                return Some((mono, rate));
            }
            _ => {}
        }
        at = body + len + (len & 1);
    }
    None
}

/// Playback stands still while this is set, and what is queued stays queued: somebody may be
/// speaking over a reply, and until that is known nothing of the reply is lost.
static HELD: AtomicBool = AtomicBool::new(false);
/// Was playback ever held in this process? Then `ends` no longer says when a sound ends.
static WAS_HELD: AtomicBool = AtomicBool::new(false);

/// Playback held for as long as this exists.
pub struct Hold(());

impl Hold {
    pub fn new() -> Hold {
        WAS_HELD.store(true, Relaxed);
        HELD.store(true, Relaxed);
        Hold(())
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        HELD.store(false, Relaxed);
    }
}

/// The speaker as a queue of mono samples at the device's own rate.
pub struct Speaker {
    queue: Arc<Mutex<VecDeque<f32>>>,
    broken: Arc<AtomicBool>,
    _stream: Option<cpal::Stream>,
    sink: Option<std::fs::File>,
    pub rate: u32,
    pub name: String,
    /// Output goes to the user's ears only, so the microphone cannot hear it.
    pub headphones: bool,
    /// A wireless link, which swallows the first instant of sound after idling.
    pub wireless: bool,
    /// When the last sample pushed so far will have left the queue.
    ends: Instant,
    /// When the first audible sample was pushed.
    pub first: Option<Instant>,
    /// The output was idle for a long while, or is not the one parley last played on: the
    /// first sound gets a near-silent lead-in that wakes a sleeping link (`wake_up`).
    wake: bool,
}

/// How long an output may sit silent before its link is taken to be asleep.
pub const WAKE_AFTER: Duration = Duration::from_secs(5 * 60);
/// The lead-in that wakes it: long enough for a Bluetooth link to come back (they take 100
/// to 300 ms), and far too quiet to hear (-66 dBFS).
const WAKE_MS: u32 = 350;
const WAKE_LEVEL: f32 = 0.0005;

/// Does an output need waking before it speaks? `last` is what parley last played on, and
/// when (`state/output`): another device, a long silence, or nothing known, all say yes.
pub fn needs_wake(last: Option<(&str, std::time::SystemTime)>, name: &str, now: std::time::SystemTime) -> bool {
    match last {
        Some((was, at)) => was != name || now.duration_since(at).is_ok_and(|idle| idle > WAKE_AFTER),
        None => true,
    }
}

/// What parley last played on, and when, as `state/output` keeps it.
pub fn last_output() -> Option<(String, std::time::SystemTime)> {
    let path = crate::cfg::state_dir().join("output");
    let name = std::fs::read_to_string(&path).ok()?;
    let at = std::fs::metadata(&path).and_then(|m| m.modified()).ok()?;
    Some((name.trim().to_string(), at))
}

impl Speaker {
    pub fn open(cfg: &Cfg) -> Result<Speaker, String> {
        let queue = Arc::new(Mutex::new(VecDeque::new()));
        let broken = Arc::new(AtomicBool::new(false));
        if let Ok(path) = std::env::var("PARLEY_SPK_FILE") {
            let sink = std::fs::OpenOptions::new().create(true).append(true).open(&path).map_err(|e| format!("{path}: {e}"))?;
            return Ok(Speaker {
                queue,
                broken,
                _stream: None,
                sink: Some(sink),
                rate: 24_000,
                name: format!("file {path}"),
                headphones: headphones_by(cfg, false),
                wireless: false,
                ends: Instant::now(),
                first: None,
                wake: Speaker::asleep(&format!("file {path}")),
            });
        }
        let host = cpal::default_host();
        let dev = host
            .output_devices()
            .ok()
            .and_then(|d| pick(d, cfg.get("output_device")))
            .or_else(|| host.default_output_device())
            .ok_or("no audio output found")?;
        let desc = dev.description().ok();
        let sc = dev.default_output_config().map_err(|e| describe(&e, "audio output"))?;
        let stream = match output::<f32>(&dev, &sc, queue.clone(), broken.clone()) {
            Err(e) if e.kind() == ErrorKind::UnsupportedConfig => output::<i16>(&dev, &sc, queue.clone(), broken.clone()),
            other => other,
        }
        .map_err(|e| describe(&e, "audio output"))?;
        stream.play().map_err(|e| describe(&e, "audio output"))?;
        let name = desc.as_ref().map_or_else(|| "speaker".to_string(), |d| d.name().to_string());
        let headphones = headphones_by(
            cfg,
            is_headphones(&name)
                || desc
                    .as_ref()
                    .is_some_and(|d| matches!(d.device_type(), cpal::DeviceType::Headphones | cpal::DeviceType::Headset | cpal::DeviceType::Earpiece)),
        );
        let wireless = is_wireless_mic(&name) || desc.as_ref().is_some_and(|d| attached(&dev, d) == InterfaceType::Bluetooth);
        let (rate, ends) = (sc.sample_rate(), Instant::now());
        let wake = Speaker::asleep(&name);
        Ok(Speaker { queue, broken, _stream: Some(stream), sink: None, rate, name, headphones, wireless, ends, first: None, wake })
    }

    /// Has this output been silent long enough to be asleep, or is it another one?
    fn asleep(name: &str) -> bool {
        let last = last_output();
        needs_wake(last.as_ref().map(|(n, at)| (n.as_str(), *at)), name, std::time::SystemTime::now())
    }

    /// Note that sound was played on this output just now (`state/output`).
    fn played(&self) {
        let _ = std::fs::write(crate::cfg::state_dir().join("output"), &self.name);
    }

    /// False once the device went away (unplugged, Bluetooth profile switch): reopen.
    pub fn ok(&self) -> bool {
        !self.broken.load(Relaxed)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<f32>> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn push(&mut self, mono: &[f32]) {
        if self.first.is_none() && mono.iter().any(|x| x.abs() > WAKE_LEVEL * 2.0) {
            self.first = Some(Instant::now());
        }
        self.ends = self.ends.max(Instant::now()) + Duration::from_secs_f64(mono.len() as f64 / f64::from(self.rate));
        match &mut self.sink {
            Some(f) => {
                let bytes: Vec<u8> = mono.iter().flat_map(|x| ((x.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
                let _ = f.write_all(&bytes);
                if echo_on() {
                    let mut heard = Vec::new();
                    Resampler::new(self.rate, RATE).run(mono, &mut heard);
                    echo().extend(heard.chunks(FRAME).map(|c| {
                        let mut frame = c.to_vec();
                        frame.resize(FRAME, 0.0);
                        frame
                    }));
                }
                // A file has no playback to measure: the level goes to the strip as it is written.
                #[cfg(not(test))]
                {
                    let sum: f32 = mono.iter().map(|x| x * x).sum();
                    crate::cfg::meter('o', 10.0 * (sum / mono.len().max(1) as f32 + 1e-12).log10() - 8.0);
                }
            }
            None => self.lock().extend(mono),
        }
    }

    /// How much of what was pushed has yet to be heard.
    pub fn ahead(&self) -> Duration {
        self.ends.saturating_duration_since(Instant::now())
    }

    pub fn queued(&self) -> usize {
        self.lock().len()
    }

    pub fn clear(&self) {
        self.lock().clear();
    }

    /// Wait until everything queued has been heard. `stop` returning true cuts it short.
    pub fn finish(&self, stop: &mut dyn FnMut() -> bool) -> bool {
        while self.queued() > 0 && self.ok() {
            if stop() {
                self.clear();
                return false;
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        // The queue is empty, but the device still holds a moment of sound. Wait only if
        // that moment has not already passed.
        if self.sink.is_none() {
            let ends = if WAS_HELD.load(Relaxed) { self.ends.max(Instant::now()) } else { self.ends };
            std::thread::sleep((ends + Duration::from_millis(120)).saturating_duration_since(Instant::now()));
        }
        if self.first.is_some() {
            self.played();
        }
        true
    }

    /// Before the first sound: on an output that has slept (`wake`), a near-silent lead-in
    /// that wakes its link, since parley cannot hear whether its first words came out; on a
    /// wireless one that has not, a moment of silence that lets the link catch up.
    pub fn lead_in(&mut self) {
        if self.wake {
            self.wake = false;
            let mut seed = 0x9e37_79b9u32;
            let hiss: Vec<f32> = (0..self.rate * WAKE_MS / 1000)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    ((seed >> 8) as f32 / 8_388_608.0 - 1.0) * WAKE_LEVEL
                })
                .collect();
            log(&format!("{}: idle for a long while, or new: {WAKE_MS} ms of near silence first, to wake it", self.name));
            self.push(&hiss);
        } else if self.wireless && self.queued() == 0 {
            self.push(&vec![0.0; (self.rate * 3 / 20) as usize]);
        }
    }

    /// Queue a chime and return at once; it plays while the caller gets on with its work.
    pub fn chime_start(&mut self, kind: Chime) {
        self.lead_in();
        let mut v = Vec::new();
        if let Some((pcm, rate)) = kind.recording().and_then(wav) {
            Resampler::new(rate, self.rate).run(&pcm, &mut v);
        } else {
            let (notes, gain) = kind.notes();
            for &(hz, ms) in notes {
                tone(self.rate, hz, ms, gain, &mut v);
            }
        }
        self.push(&v);
    }

    pub fn chime(&mut self, kind: Chime) {
        self.chime_start(kind);
        self.finish(&mut || false);
    }
}

/// The waiting loop: played softly, over and over, while Claude works, on headphones only (a
/// microphone would hear it from a loudspeaker). It fades out whenever the user or parley's
/// voice needs the floor, and back in when it is free.
pub struct Bed {
    spk: Speaker,
    pcm: Vec<f32>,
    at: usize,
    gain: f32,
}

impl Bed {
    /// How far ahead the loop is queued: little, so a fade starts almost at once.
    const AHEAD: Duration = Duration::from_millis(200);
    /// The length of a fade in or out.
    const FADE_S: f32 = 0.15;
    /// How loud the loop plays, against the recording as it is: 18% under it.
    const LEVEL: f32 = 0.82;

    pub fn new(spk: Speaker) -> Option<Bed> {
        let (raw, rate) = wav(include_bytes!("../sounds/waiting.wav"))?;
        let mut pcm = Vec::new();
        Resampler::new(rate, spk.rate).run(&raw, &mut pcm);
        (!pcm.is_empty()).then_some(Bed { spk, pcm, at: 0, gain: 0.0 })
    }

    /// Keep the loop going (`on`) or fading out, a few milliseconds at a time.
    pub fn feed(&mut self, on: bool) {
        let target = if on { Self::LEVEL } else { 0.0 };
        let step = 1.0 / (Self::FADE_S * self.spk.rate as f32);
        let chunk = (self.spk.rate / 50) as usize; // 20 ms
        while self.spk.ahead() < Self::AHEAD && (on || self.gain > 0.0) {
            let mut out = Vec::with_capacity(chunk);
            for _ in 0..chunk {
                self.gain = if self.gain < target { (self.gain + step).min(target) } else { (self.gain - step).max(target) };
                out.push(self.pcm[self.at] * self.gain);
                self.at = (self.at + 1) % self.pcm.len();
            }
            self.spk.push(&out);
        }
    }

    /// Fade out now, ahead of something that needs the floor.
    pub fn hush(&mut self) {
        let step = 1.0 / (Self::FADE_S * self.spk.rate as f32);
        let mut out = Vec::new();
        while self.gain > 0.0 {
            self.gain = (self.gain - step).max(0.0);
            out.push(self.pcm[self.at] * self.gain);
            self.at = (self.at + 1) % self.pcm.len();
        }
        self.spk.push(&out);
    }
}

fn tone(rate: u32, hz: f32, ms: u32, gain: f32, out: &mut Vec<f32>) {
    let n = rate * ms / 1000;
    let fade = (rate / 125).max(1) as f32; // 8 ms raised-cosine edges: no clicks
    for i in 0..n {
        let edge = (i.min(n - i) as f32 / fade).min(1.0);
        let env = 0.5 - 0.5 * (std::f32::consts::PI * edge).cos();
        out.push((2.0 * std::f32::consts::PI * hz * i as f32 / rate as f32).sin() * gain * env);
    }
}

fn output<T>(
    dev: &cpal::Device,
    sc: &cpal::SupportedStreamConfig,
    queue: Arc<Mutex<VecDeque<f32>>>,
    broken: Arc<AtomicBool>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let ch = usize::from(sc.channels().max(1));
    dev.build_output_stream(
        sc.config(),
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            if HELD.load(Relaxed) {
                data.fill(T::from_sample_(0.0));
                return;
            }
            let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
            let (mut sum, mut n) = (0.0f32, 0usize);
            for frame in data.chunks_mut(ch) {
                let x = q.pop_front().unwrap_or(0.0);
                (sum, n) = (sum + x * x, n + 1);
                frame.fill(T::from_sample_(x));
            }
            // What is being played right now, for the control strip's bars.
            #[cfg(not(test))]
            if sum > 0.0 {
                crate::cfg::meter('o', 10.0 * (sum / n.max(1) as f32 + 1e-12).log10() - 8.0);
            }
            #[cfg(test)]
            let _ = (sum, n);
        },
        move |e| {
            if e.kind() != ErrorKind::Xrun {
                broken.store(true, Relaxed);
            }
            log(&format!("audio output stream: {e}"));
        },
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f32, rate: u32, secs: f32) -> Vec<f32> {
        (0..(rate as f32 * secs) as usize).map(|i| (2.0 * std::f32::consts::PI * hz * i as f32 / rate as f32).sin() * 0.5).collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    fn convert(input: &[f32], from: u32, to: u32, chunk: usize) -> Vec<f32> {
        let (mut rs, mut out) = (Resampler::new(from, to), Vec::new());
        input.chunks(chunk).for_each(|c| rs.run(c, &mut out));
        out
    }

    #[test]
    fn downsampling_keeps_voice_and_removes_what_would_alias() {
        for from in [48_000, 44_100, 24_000] {
            let out = convert(&sine(1000.0, from, 1.0), from, 16_000, 480);
            assert!((out.len() as i64 - 16_000).abs() <= 2, "{from}: {} samples", out.len());
            let level = rms(&out[1600..]);
            assert!((level - 0.3536).abs() < 0.02, "{from}: 1 kHz came through at {level}");
        }
        // 12 kHz cannot exist at 16 kHz; unfiltered it would fold down to 4 kHz at full level.
        let out = convert(&sine(12_000.0, 48_000, 1.0), 48_000, 16_000, 480);
        assert!(rms(&out[1600..]) < 0.02, "alias leaked: {}", rms(&out[1600..]));
    }

    #[test]
    fn upsampling_for_playback_is_clean_and_chunking_does_not_matter() {
        let voice = sine(440.0, 24_000, 1.0);
        let a = convert(&voice, 24_000, 48_000, 4096);
        let b = convert(&voice, 24_000, 48_000, 7);
        assert_eq!(a.len(), b.len());
        assert!(a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 1e-6), "output depends on chunk size");
        assert!((a.len() as i64 - 48_000).abs() <= 2);
        assert!((rms(&a[4800..]) - 0.3536).abs() < 0.02);
        let odd = convert(&voice, 24_000, 44_100, 1000);
        assert!((odd.len() as i64 - 44_100).abs() <= 2);
        assert_eq!(convert(&voice, 16_000, 16_000, 100).len(), voice.len(), "same rate passes straight through");
    }

    #[test]
    fn devices_are_classified_by_name() {
        for ears in ["AirPods Pro", "Anna's AirPods Max", "External Headphones", "Jabra Evolve2 Headset", "Galaxy Earbuds"] {
            assert!(is_headphones(ears), "{ears}");
        }
        for room in ["MacBook Pro Speakers", "Studio Display Speakers", "LG UltraFine", "Beats Pill", "Jabra Speak 510", "Scarlett 2i2 USB", ""] {
            assert!(!is_headphones(room), "{room}: a loudspeaker must never be taken for headphones");
        }
        assert!(is_wireless_mic("AirPods Pro") && is_wireless_mic("Galaxy Buds2 Pro") && !is_wireless_mic("MacBook Pro Microphone"));
    }

    #[test]
    fn chimes_are_short_quiet_and_click_free() {
        let mut v = Vec::new();
        tone(48_000, 660.0, 70, 0.14, &mut v);
        assert_eq!(v.len(), 3360);
        assert!(v[0].abs() < 1e-3 && v[v.len() - 1].abs() < 0.01, "starts and ends at silence");
        assert!(v.iter().all(|x| x.abs() <= 0.14));
    }

    #[test]
    fn the_turn_sounds_are_recordings_that_start_and_end_quietly() {
        for (kind, ms) in [(Chime::Ready, 1020), (Chime::Heard, 1120), (Chime::Error, 1080)] {
            let (pcm, rate) = wav(kind.recording().unwrap()).expect("a 16-bit PCM WAV");
            assert_eq!(rate, 48_000);
            assert!((pcm.len() as i64 - 48 * ms).abs() <= 1, "{ms} ms, got {} samples", pcm.len());
            assert!(pcm[0].abs() < 0.01 && pcm[pcm.len() - 1].abs() < 0.01, "no pop at either end");
            let peak = pcm.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            assert!((0.3..=0.45).contains(&peak), "all three equally loud, well below full scale: {peak}");
        }
        assert!(wav(b"RIFF\0\0\0\0WAVE").is_none() && wav(b"not a wav").is_none());
        for other in [Chime::Sleep, Chime::Pulse, Chime::Tick, Chime::Armed] {
            assert!(other.recording().is_none(), "the others keep their notes");
        }
    }

    #[test]
    fn the_waiting_loop_is_soft_and_loops_without_a_seam() {
        let (pcm, rate) = wav(include_bytes!("../sounds/waiting.wav")).expect("a 16-bit PCM WAV");
        assert_eq!((rate, pcm.len()), (48_000, 144_000), "three seconds");
        assert!((pcm[0] - pcm[pcm.len() - 1]).abs() < 0.01, "no jump where it starts over");
        let peak = pcm.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(peak < 0.25, "a bed under the work, not a chime: {peak}");
        assert!(is_headphones("WH-1000XM5") && is_headphones("Sony WF-1000XM4"));
    }

    #[test]
    fn the_working_pulse_is_two_soft_notes_that_cannot_pass_for_speech() {
        let (notes, gain) = Chime::Pulse.notes();
        assert_eq!(notes.len(), 2);
        assert!(notes[0].0 < notes[1].0, "it rises, like a question still open");
        assert!(gain <= 0.07, "half as loud as the chimes that ask for attention");
        let ms: u32 = notes.iter().map(|n| n.1).sum();
        assert!(ms < 240, "{ms} ms: the turn detector ignores voiced bursts shorter than 240 ms");
        for &(hz, ms) in notes {
            let mut v = Vec::new();
            tone(24_000, hz, ms, gain, &mut v);
            assert!(v[0].abs() < 1e-3 && v[v.len() - 1].abs() < 0.01, "{hz} Hz starts and ends at silence");
            assert!(v.iter().all(|x| x.abs() <= gain));
            let step = v.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
            assert!(step < 0.012, "{hz} Hz jumps by {step} between samples: that would click");
        }
        for other in [Chime::Ready, Chime::Heard, Chime::Sleep, Chime::Error] {
            assert!(other.notes().1 > gain);
        }
    }

    #[test]
    fn the_listening_tick_is_too_short_to_be_speech_and_unlike_the_pulse() {
        use crate::vad::{Ev, Vad, FRAME};
        let (notes, gain) = Chime::Tick.notes();
        let (pulse, pulse_gain) = Chime::Pulse.notes();
        assert_eq!(notes.len(), 1, "one note, where the pulse has two");
        assert!(notes[0].1 < 120, "the turn detector needs 120 ms of voice to hear an onset");
        assert!(notes[0].0 >= 2.0 * pulse[1].0 && gain <= pulse_gain, "far above the pulse in pitch, and no louder");
        // Played into the microphone at full level, over and over, it never starts a take.
        let mut tick = Vec::new();
        tone(16_000, notes[0].0, notes[0].1, 0.5, &mut tick);
        let mut vad = Vad::new(900, None);
        let mut room: Vec<f32> = Vec::new();
        for _ in 0..20 {
            room.extend(&tick);
            room.extend(std::iter::repeat_n(0.0001, 16_000 / 2));
        }
        assert!(room.as_chunks::<FRAME>().0.iter().all(|f| vad.push(f) == Ev::None), "a tick was taken for speech");
        let step = tick.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(tick[0].abs() < 1e-3 && step < 0.35, "starts at silence, no click");
    }

    fn dev(name: &str, kind: InterfaceType, default: bool) -> Input {
        (name.to_string(), kind, default)
    }

    #[test]
    fn the_standby_passes_a_headset_over_even_when_it_is_configured() {
        let mac = || dev("MacBook Pro Microphone", InterfaceType::BuiltIn, false);
        let xm5 = || dev("WH-1000XM5", InterfaceType::Bluetooth, true);
        let name = |want: &str, list: Vec<Input>| standby_plan(want, &list).map(|(_, p)| (p.name, p.why));
        assert_eq!(name("WH-1000XM5", vec![xm5(), mac()]), Some(("MacBook Pro Microphone".to_string(), Why::SparesHeadset)));
        assert_eq!(name("macbook", vec![xm5(), mac()]), Some(("MacBook Pro Microphone".to_string(), Why::Configured)));
        assert_eq!(name("WH-1000XM5", vec![xm5()]), Some(("WH-1000XM5".to_string(), Why::Configured)), "the only one: kept, and said once");
    }

    #[test]
    fn the_microphone_is_chosen_so_a_headset_keeps_its_quality() {
        use InterfaceType::{Aggregate, Bluetooth, BuiltIn, Unknown, Usb, Virtual};
        use Why::{Configured, Default, HeadsetOnly, SparesHeadset};
        let mac = || dev("MacBook Pro Microphone", BuiltIn, false);
        let pods = || dev("Sam's AirPods Pro", Bluetooth, true);
        // (what is configured, the inputs, the name chosen, why)
        let table: Vec<(&str, Vec<Input>, &str, Why)> = vec![
            ("", vec![dev("MacBook Pro Microphone", BuiltIn, true)], "MacBook Pro Microphone", Default),
            ("auto", vec![dev("MacBook Pro Microphone", BuiltIn, true), dev("Sam's AirPods Pro", Bluetooth, false)], "MacBook Pro Microphone", Default),
            ("", vec![pods(), mac()], "MacBook Pro Microphone", SparesHeadset),
            ("auto", vec![mac(), pods()], "MacBook Pro Microphone", SparesHeadset),
            ("", vec![pods()], "Sam's AirPods Pro", HeadsetOnly),
            // An explicit choice always wins, even when it costs the headset its quality.
            ("airpods", vec![pods(), mac()], "Sam's AirPods Pro", Configured),
            ("macbook", vec![pods(), mac()], "MacBook Pro Microphone", Configured),
            ("Scarlett", vec![dev("MacBook Pro Microphone", BuiltIn, true), dev("Scarlett 2i2 USB", Usb, false)], "Scarlett 2i2 USB", Configured),
            // A configured device that is not there falls back to the automatic choice.
            ("Scarlett", vec![pods(), mac()], "MacBook Pro Microphone", SparesHeadset),
            // Known by name only: a headset the system does not report as Bluetooth, a renamed
            // Mac microphone on a Swedish system.
            ("", vec![dev("Jabra Evolve2 Headset", Unknown, true), dev("MacBook Pro-mikrofon", Unknown, false)], "MacBook Pro-mikrofon", SparesHeadset),
            // Known by kind only: a headset whose name says nothing.
            ("", vec![dev("WH-1000XM5", Bluetooth, true), dev("Mikrofon", BuiltIn, false)], "Mikrofon", SparesHeadset),
            // Built-in beats a name, a name beats merely wired, and the first of equals wins.
            ("", vec![pods(), dev("Scarlett 2i2 USB", Usb, false), dev("iMac Microphone", Unknown, false), mac()], "MacBook Pro Microphone", SparesHeadset),
            ("", vec![pods(), dev("Scarlett 2i2 USB", Usb, false), dev("iMac Microphone", Unknown, false)], "iMac Microphone", SparesHeadset),
            ("", vec![pods(), dev("Scarlett 2i2 USB", Usb, false), dev("Yeti", Usb, false)], "Scarlett 2i2 USB", SparesHeadset),
            // Never a device that may deliver silence, wake a phone, or is itself wireless.
            ("", vec![pods(), dev("ZoomAudioDevice", Virtual, false), dev("BlackHole 2ch", Unknown, false)], "Sam's AirPods Pro", HeadsetOnly),
            ("", vec![pods(), dev("Sam's iPhone Microphone", Unknown, false), dev("Studio Rig", Aggregate, false)], "Sam's AirPods Pro", HeadsetOnly),
            ("", vec![pods(), dev("Galaxy Buds2 Pro", Unknown, false)], "Sam's AirPods Pro", HeadsetOnly),
            // No default reported: the first input, by the same rules.
            ("", vec![dev("Studio Display Microphone", Unknown, false), dev("MacBook Pro Microphone", BuiltIn, false)], "Studio Display Microphone", Default),
            ("", vec![dev("AirPods Max", Bluetooth, false), dev("MacBook Pro Microphone", BuiltIn, false)], "MacBook Pro Microphone", SparesHeadset),
        ];
        for (want, inputs, name, why) in table {
            let (i, got) = choose_mic(want, &inputs).unwrap();
            assert_eq!((inputs[i].0.as_str(), got), (name, why), "input_device = {want:?} with {inputs:?}");
        }
        assert_eq!(choose_mic("", &[]), None);
        assert_eq!(choose_mic("anything", &[]), None);
    }

    #[test]
    fn the_choice_is_told_in_words_and_call_quality_is_never_silent() {
        use InterfaceType::{Bluetooth, BuiltIn};
        let both = [dev("AirPods Pro", Bluetooth, true), dev("MacBook Pro Microphone", BuiltIn, false)];
        let (_, spared) = MicPlan::of("auto", &both).unwrap();
        assert!(!spared.call_quality && spared.instead_of.as_deref() == Some("AirPods Pro"));
        assert_eq!(spared.story(), "MacBook Pro Microphone, not the default AirPods Pro: a headset's own microphone would drop it to call quality");
        let (_, forced) = MicPlan::of("airpods", &both).unwrap();
        assert!(forced.call_quality && forced.story() == "AirPods Pro (set as input_device)");
        let (_, alone) = MicPlan::of("", &both[..1]).unwrap();
        assert!(alone.call_quality && alone.why == Why::HeadsetOnly && alone.story().contains("no other microphone"));
        let (_, plain) = MicPlan::of("", &both[1..]).unwrap();
        assert!(!plain.call_quality && plain.story() == "MacBook Pro Microphone (the system default)");
        assert_eq!(listed("AirPods Pro|bluetooth|default; MacBook Pro Microphone|builtin;;"), both);
    }

    #[test]
    fn a_device_uid_says_how_it_is_attached() {
        use InterfaceType::{Aggregate, Bluetooth, BuiltIn, Unknown, Usb};
        assert_eq!(link(Unknown, "BuiltInMicrophoneDevice"), BuiltIn);
        assert_eq!(link(Unknown, "BuiltInSpeakerDevice"), BuiltIn);
        assert_eq!(link(Unknown, "AC-90-85-01-0a-FF:input"), Bluetooth);
        assert_eq!(link(Unknown, "AC-90-85-01-0A-FF"), Bluetooth);
        assert_eq!(link(Unknown, "AppleUSBAudioEngine:Focusrite:Scarlett 2i2 USB:Y8XXXXX:1"), Usb);
        assert_eq!(link(Unknown, "1E6D5677-0000-0000-0120-0104B5522278"), Unknown, "a display's UUID is not an address");
        assert_eq!(link(Unknown, "AC-90-85-01-0A:input"), Unknown);
        assert_eq!(link(Unknown, "ZZ-90-85-01-0A-FF:input"), Unknown);
        assert_eq!(link(Unknown, ""), Unknown);
        assert_eq!(link(Aggregate, "BuiltInMicrophoneDevice"), Aggregate, "what the system does report is believed");
        // Linux: ALSA device names.
        assert_eq!(link(Unknown, "bluealsa:DEV=AC:90:85:01:0A:FF,PROFILE=sco"), Bluetooth);
        for says_nothing in ["default", "pipewire", "pulse", "sysdefault:CARD=PCH", "hw:CARD=PCH,DEV=0"] {
            assert_eq!(link(Unknown, says_nothing), Unknown, "{says_nothing}");
        }
    }

    #[test]
    fn on_windows_a_headset_of_unknown_attachment_is_a_bluetooth_one() {
        use cpal::DeviceType::{Handset, Headphones, Headset, Microphone, Speaker};
        use InterfaceType::{Bluetooth, BuiltIn, Unknown, Usb};
        // "Headset (WH-1000XM5 Hands-Free AG Audio)": the hands-free enumerator, unnamed by cpal.
        assert_eq!(by_kind(Unknown, Headset), Bluetooth);
        assert_eq!(by_kind(Unknown, Handset), Bluetooth);
        // A wired headset is reported as what it is plugged into, and stays that.
        assert_eq!(by_kind(BuiltIn, Headset), BuiltIn);
        assert_eq!(by_kind(Usb, Headset), Usb);
        for (kind, was) in [(Microphone, Unknown), (Speaker, Unknown), (Headphones, Unknown), (Microphone, Bluetooth)] {
            assert_eq!(by_kind(was, kind), was, "{kind:?}");
        }
        // And then it is spared, as on a Mac: the laptop's own microphone is used instead.
        let inputs = [
            ("Headset (WH-1000XM5 Hands-Free AG Audio)".to_string(), by_kind(Unknown, Headset), true),
            ("Microphone Array (Realtek)".to_string(), BuiltIn, false),
        ];
        assert_eq!(choose_mic("auto", &inputs), Some((1, Why::SparesHeadset)));
    }

    #[test]
    fn on_linux_a_sound_server_is_the_default_and_a_headset_is_known_by_its_name_alone() {
        use InterfaceType::{Bluetooth, Unknown};
        use Why::{Default, SparesHeadset};
        // What cpal's ALSA backend lists: the first line of each device's description.
        let server = || dev("Default ALSA Output (currently PipeWire Media Server)", Unknown, true);
        let hda = || dev("HDA Intel PCH, ALC3246 Analog", Unknown, false);
        let table: Vec<(Vec<Input>, &str, Why)> = vec![
            // The sound server decides which microphone it is: parley takes it as it is.
            (vec![server(), hda(), dev("PipeWire Sound Server", Unknown, false)], "Default ALSA Output (currently PipeWire Media Server)", Default),
            // A headset reached directly: by BlueALSA's kind, or by its name.
            (vec![dev("Bluetooth Audio, WH-1000XM5", Bluetooth, true), hda()], "HDA Intel PCH, ALC3246 Analog", SparesHeadset),
            (vec![dev("Jabra Evolve2 65, USB Audio Headset", Unknown, true), hda()], "HDA Intel PCH, ALC3246 Analog", SparesHeadset),
        ];
        for (inputs, name, why) in table {
            let (i, got) = choose_mic("auto", &inputs).unwrap();
            assert_eq!((inputs[i].0.as_str(), got), (name, why), "{inputs:?}");
        }
        assert!(!is_headphones("PipeWire Sound Server") && !is_headphones("Default ALSA Output (currently PulseAudio Sound Server)"));
        assert!(UNKNOWN_OUTPUT.contains("treated as loudspeakers") && UNKNOWN_OUTPUT.contains("headphones = on"));
    }

    #[test]
    fn talking_over_the_voice_depends_on_the_output_alone() {
        // Headphones for listening and the Mac's own microphone for talking: still on.
        assert!(barge_in("auto", true) && !barge_in("auto", false));
        assert!(barge_in("on", false) && !barge_in("off", true));
    }
}
