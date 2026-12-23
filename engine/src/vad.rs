//! Turn detection: when did the user start talking, and when did they finish?
//!
//! Energy against a noise floor that follows the room, with a pre-roll so the first word is
//! never clipped, a short-burst filter so key clicks and coughs are ignored, and hysteresis
//! so a mid-sentence pause does not end the turn. 16 kHz mono in, one finished utterance out.
//!
//! The floor is the 10th percentile of the last three seconds of frame levels. Speech always
//! contains gaps, so the estimate stays at room level while someone talks; a fan or music
//! has none, so the estimate rises to it within three seconds instead of hearing it as
//! endless speech. A percentile, not a minimum, so a few dropped frames cannot fool it.

use std::collections::VecDeque;

pub const RATE: u32 = 16_000;
/// 20 ms.
pub const FRAME: usize = 320;

const PRE_ROLL: usize = 15; // 300 ms kept from before the onset
const WINDOW: usize = 8; // onset needs 6 voiced frames out of the last 8 (120 of 160 ms)
const NEED: usize = 6;
const MIN_VOICED: usize = 12; // shorter than 240 ms of voice is a click, not a turn
const KEEP_TAIL: usize = 10; // 200 ms of trailing silence is sent along
const MAX_FRAMES: usize = 120 * 50; // hard stop at two minutes
const SUSTAIN_DB: f32 = 6.0; // once talking, quieter syllables still count
const GATE_DB: f32 = -52.0; // nothing below this is ever speech
/// Over parley's own voice, a turn starts at this level at the least. A noise-suppressed
/// microphone reports a room of -70 dBFS, and any margin above that is still a breath.
const OVER_GATE_DB: f32 = -45.0;
const CLICK_QUIET: usize = 20; // 400 ms of quiet after a sound too short for a word: it was a click
const HISTORY: usize = 150; // three seconds of levels for the floor estimate
const QUIET_ROOM_DB: f32 = -55.0; // assumed floor until the room has been heard

#[derive(Debug, PartialEq)]
pub enum Ev {
    None,
    /// Speech just began.
    Start,
    /// A finished utterance, 16 kHz mono.
    End(Vec<i16>),
}

pub struct Vad {
    /// How far above the noise floor speech must rise to start a turn. Raised while
    /// parley itself is talking so only a deliberate interruption triggers.
    pub onset_db: f32,
    /// No sound quieter than this starts a turn, however quiet the room is.
    pub onset_gate_db: f32,
    end_frames: usize,
    /// The pause that ends a turn when nothing knows better: `end_silence_ms` and the
    /// extra silence after it.
    base_end: usize,
    /// The extra silence every rule that ends a turn waits out (`end_extra_ms`).
    extra: usize,
    prior: f32,
    floor: f32,
    levels: VecDeque<f32>,
    sorted: Vec<f32>,
    hp: (f32, f32),
    recent: VecDeque<bool>,
    pre: VecDeque<Vec<i16>>,
    take: Vec<i16>,
    frames: usize,
    voiced: usize,
    quiet: usize,
    talking: bool,
    pub level_db: f32,
}

impl Vad {
    /// `prior_floor`: the room level a previous listener measured, if recent.
    pub fn new(end_silence_ms: u32, prior_floor: Option<f32>) -> Vad {
        let prior = prior_floor.filter(|f| f.is_finite()).unwrap_or(QUIET_ROOM_DB).clamp(-80.0, -30.0);
        Vad {
            onset_db: 10.0,
            onset_gate_db: GATE_DB,
            end_frames: (end_silence_ms as usize / 20).max(10),
            base_end: (end_silence_ms as usize / 20).max(10),
            extra: 0,
            prior,
            floor: prior,
            levels: VecDeque::with_capacity(HISTORY),
            sorted: Vec::with_capacity(HISTORY),
            hp: (0.0, 0.0),
            recent: VecDeque::with_capacity(WINDOW),
            pre: VecDeque::with_capacity(PRE_ROLL),
            take: Vec::new(),
            frames: 0,
            voiced: 0,
            quiet: 0,
            talking: false,
            level_db: -90.0,
        }
    }

    /// The detector a listener uses: the pause and the extra silence of the settings.
    pub fn from_cfg(cfg: &crate::cfg::Cfg, prior_floor: Option<f32>) -> Vad {
        Vad::new(cfg.num("end_silence_ms", 300.0, 5000.0) as u32, prior_floor).with_extra(cfg.num("end_extra_ms", 0.0, 3000.0) as u32)
    }

    /// Wait this much longer before any pause ends a turn. It is added here, once, to the
    /// pause that ends a turn by itself and to every longer wait asked for with
    /// `wait_up_to`; what ends a turn sooner (stream.rs) adds `extra_ms` to its own pauses.
    pub fn with_extra(mut self, ms: u32) -> Vad {
        self.base_end = self.base_end - self.extra + ms as usize / 20;
        (self.extra, self.end_frames) = (ms as usize / 20, self.base_end);
        self
    }

    /// The extra silence, in milliseconds.
    pub fn extra_ms(&self) -> u32 {
        self.extra as u32 * 20
    }

    pub fn floor_db(&self) -> f32 {
        self.floor
    }

    /// True once the floor comes from three full seconds of this room.
    pub fn settled(&self) -> bool {
        self.levels.len() == HISTORY
    }

    pub fn talking(&self) -> bool {
        self.talking
    }

    /// Forget any half-heard audio (used after parley's own voice or a chime).
    pub fn reset(&mut self) {
        self.recent.clear();
        self.pre.clear();
        self.take.clear();
        (self.frames, self.voiced, self.quiet, self.talking) = (0, 0, 0, false);
        self.end_frames = self.base_end;
    }

    /// The pause that ends a turn by itself, in milliseconds, the extra silence included.
    pub fn end_ms(&self) -> u32 {
        self.base_end as u32 * 20
    }

    /// For the utterance being heard, let a pause last this long, and the extra silence
    /// after it, before it ends the turn: something that follows the words (stream.rs) will
    /// end it sooner when they are complete.
    pub fn wait_up_to(&mut self, ms: u32) {
        self.end_frames = (ms as usize / 20 + self.extra).max(self.base_end);
    }

    /// While parley's own voice plays, only a deliberate sound starts a turn.
    pub fn over_voice(&mut self, on: bool) {
        (self.onset_db, self.onset_gate_db) = if on { (18.0, OVER_GATE_DB) } else { (10.0, GATE_DB) };
    }

    /// The sound being heard was too short for a word, and quiet has followed: a click, a
    /// cough or a breath. Known long before the pause that would end a turn.
    pub fn only_a_click(&self) -> bool {
        self.talking && self.voiced < MIN_VOICED && self.quiet >= CLICK_QUIET
    }

    /// How long the speaker has been silent in the utterance being heard.
    pub fn quiet_ms(&self) -> u32 {
        if self.talking {
            self.quiet as u32 * 20
        } else {
            0
        }
    }

    /// The utterance so far, from its pre-roll on. Empty when nobody is talking.
    pub fn so_far(&self) -> &[i16] {
        &self.take
    }

    /// End the utterance being heard now, as the pause would have.
    pub fn end_now(&mut self) -> Ev {
        if !self.talking {
            return Ev::None;
        }
        self.finish()
    }

    fn finish(&mut self) -> Ev {
        let real = self.voiced >= MIN_VOICED;
        let drop = self.quiet.saturating_sub(KEEP_TAIL) * FRAME;
        let mut pcm = std::mem::take(&mut self.take);
        pcm.truncate(pcm.len().saturating_sub(drop));
        self.reset();
        if real {
            Ev::End(pcm)
        } else {
            Ev::None
        }
    }

    /// Feed one frame of FRAME samples in -1.0..1.0.
    pub fn push(&mut self, frame: &[f32]) -> Ev {
        // One-pole high-pass (~75 Hz) removes DC offset and desk rumble before measuring.
        let mut sum = 0.0f32;
        for &x in frame {
            let y = x - self.hp.0 + 0.97 * self.hp.1;
            self.hp = (x, y);
            sum += y * y;
        }
        let db = 10.0 * (sum / frame.len().max(1) as f32 + 1e-12).log10();
        self.level_db = db;
        #[cfg(not(test))]
        crate::cfg::meter('i', db);
        if self.levels.len() == HISTORY {
            self.levels.pop_front();
        }
        self.levels.push_back(db);
        self.sorted.clear();
        self.sorted.extend(self.levels.iter());
        let tenth = self.sorted.len() / 10;
        let pct = *self.sorted.select_nth_unstable_by(tenth, f32::total_cmp).1;
        // Until the room has been heard for three seconds, never assume it is louder than
        // the prior: people often start talking the instant the listener opens.
        let floor = if self.settled() { pct } else { pct.min(self.prior) }.clamp(-80.0, -30.0);
        self.floor = floor;
        let (gate, margin) = if self.talking { (GATE_DB, SUSTAIN_DB) } else { (self.onset_gate_db, self.onset_db) };
        let voiced = db > gate && db > floor + margin;
        let pcm: Vec<i16> = frame.iter().map(|x| (x.clamp(-1.0, 1.0) * 32767.0) as i16).collect();

        if !self.talking {
            if self.recent.len() == WINDOW {
                self.recent.pop_front();
            }
            self.recent.push_back(voiced);
            if self.pre.len() == PRE_ROLL {
                self.pre.pop_front();
            }
            self.pre.push_back(pcm);
            if self.recent.iter().filter(|v| **v).count() < NEED {
                return Ev::None;
            }
            self.talking = true;
            self.take = self.pre.drain(..).flatten().collect();
            self.frames = self.take.len() / FRAME;
            self.voiced = NEED;
            self.quiet = 0;
            self.recent.clear();
            return Ev::Start;
        }

        self.take.extend_from_slice(&pcm);
        self.frames += 1;
        if voiced {
            self.voiced += 1;
            self.quiet = 0;
        } else {
            self.quiet += 1;
        }
        if self.quiet < self.end_frames && self.frames < MAX_FRAMES {
            return Ev::None;
        }
        self.finish()
    }
}

/// Detects a microphone that delivers nothing at all. macOS hands a process without
/// microphone permission pure digital zeros instead of an error; a real room never does.
#[derive(Default)]
pub struct Deaf {
    zeros: u32,
    alive: bool,
}

impl Deaf {
    /// True exactly once: when the first three seconds were all zeros.
    pub fn push(&mut self, frame: &[f32]) -> bool {
        if self.alive {
            return false;
        }
        if frame.iter().any(|x| *x != 0.0) {
            self.alive = true;
            return false;
        }
        self.zeros += 1;
        self.zeros == 150
    }
}

#[cfg(test)]
pub mod sim {
    //! Deterministic test audio: room noise and speech-like bursts.
    use super::FRAME;

    pub struct Gen(u32);

    impl Gen {
        pub fn new() -> Gen {
            Gen(0x2545_F491)
        }
        fn rand(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (self.0 >> 8) as f32 / 8_388_608.0 - 1.0
        }
        /// `ms` of white noise at `db` dBFS (RMS), as frames.
        pub fn noise(&mut self, ms: usize, db: f32) -> Vec<Vec<f32>> {
            let amp = 10f32.powf(db / 20.0) * 1.732;
            (0..ms / 20).map(|_| (0..FRAME).map(|_| self.rand() * amp).collect()).collect()
        }
        /// Syllable-rate modulated tone over room noise: enough like speech for an energy VAD.
        pub fn speech(&mut self, ms: usize, db: f32) -> Vec<Vec<f32>> {
            let amp = 10f32.powf(db / 20.0) * 1.414;
            let mut n = 0usize;
            (0..ms / 20)
                .map(|_| {
                    (0..FRAME)
                        .map(|_| {
                            n += 1;
                            let t = n as f32 / 16_000.0;
                            let syllable = 0.55 + 0.45 * (2.0 * std::f32::consts::PI * 4.0 * t).sin();
                            (2.0 * std::f32::consts::PI * 220.0 * t).sin() * amp * syllable + self.rand() * 0.001
                        })
                        .collect()
                })
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::sim::Gen;
    use super::*;

    fn run(vad: &mut Vad, frames: &[Vec<f32>]) -> Vec<Ev> {
        frames.iter().map(|f| vad.push(f)).filter(|e| *e != Ev::None).collect()
    }

    #[test]
    fn hears_one_utterance_with_pre_roll_and_trimmed_tail() {
        let (mut g, mut vad) = (Gen::new(), Vad::new(900, None));
        let mut audio = g.noise(1000, -60.0);
        audio.extend(g.speech(1500, -25.0));
        audio.extend(g.noise(1500, -60.0));
        let ev = run(&mut vad, &audio);
        assert_eq!(ev.len(), 2, "{ev:?}");
        assert_eq!(ev[0], Ev::Start);
        let Ev::End(pcm) = &ev[1] else { panic!("no end") };
        let ms = pcm.len() / 16;
        // 1500 ms of speech + up to 300 ms pre-roll + 200 ms kept tail.
        assert!((1650..=2050).contains(&ms), "utterance was {ms} ms");
        assert!(!vad.talking());
    }

    #[test]
    fn a_click_is_told_from_a_word_long_before_the_turn_would_end() {
        let (mut g, mut vad) = (Gen::new(), Vad::new(1700, None));
        run(&mut vad, &g.noise(1000, -60.0));
        run(&mut vad, &g.speech(180, -25.0));
        assert!(vad.talking() && !vad.only_a_click(), "not known yet");
        run(&mut vad, &g.noise(460, -60.0));
        assert!(vad.only_a_click());
        // A word is never a click, however long the quiet after it.
        vad.reset();
        run(&mut vad, &g.speech(500, -25.0));
        run(&mut vad, &g.noise(1000, -60.0));
        assert!(vad.talking() && !vad.only_a_click());
    }

    #[test]
    fn over_the_voice_a_very_quiet_room_does_not_make_a_breath_an_interruption() {
        // A noise-suppressed microphone: the room at -70 dBFS, a breath at -48.
        let breath = |over: bool| {
            let (mut g, mut vad) = (Gen::new(), Vad::new(900, Some(-70.0)));
            vad.over_voice(over);
            run(&mut vad, &g.noise(1000, -70.0));
            run(&mut vad, &g.noise(300, -48.0)).contains(&Ev::Start)
        };
        assert!(breath(false) && !breath(true));
        let (mut g, mut vad) = (Gen::new(), Vad::new(900, Some(-70.0)));
        vad.over_voice(true);
        assert_eq!(run(&mut vad, &g.speech(600, -30.0)), [Ev::Start], "speech still is one");
    }

    #[test]
    fn a_pause_inside_a_sentence_does_not_end_the_turn() {
        let (mut g, mut vad) = (Gen::new(), Vad::new(900, None));
        let mut audio = g.noise(600, -60.0);
        audio.extend(g.speech(800, -25.0));
        audio.extend(g.noise(600, -60.0)); // thinking pause, shorter than end_silence
        audio.extend(g.speech(800, -25.0));
        audio.extend(g.noise(1200, -60.0));
        let ev = run(&mut vad, &audio);
        assert_eq!(ev.iter().filter(|e| matches!(e, Ev::End(_))).count(), 1);
        let Some(Ev::End(pcm)) = ev.last() else { panic!() };
        assert!(pcm.len() / 16 >= 2200, "both halves belong to one utterance");
    }

    #[test]
    fn the_extra_silence_is_added_to_the_pause_and_to_a_longer_wait() {
        // What ended the turn before no longer does: a full second of silence inside a sentence.
        let sentence = |g: &mut Gen| {
            let mut audio = g.noise(600, -60.0);
            audio.extend(g.speech(800, -25.0));
            audio.extend(g.noise(1000, -60.0));
            audio.extend(g.speech(800, -25.0));
            audio.extend(g.noise(2000, -60.0));
            audio
        };
        let ends = |ev: &[Ev]| ev.iter().filter(|e| matches!(e, Ev::End(_))).count();
        let mut g = Gen::new();
        assert_eq!(ends(&run(&mut Vad::new(900, None), &sentence(&mut g))), 2, "900 ms alone cuts it in two");
        assert_eq!(ends(&run(&mut Vad::new(900, None).with_extra(0), &sentence(&mut g))), 2, "no extra is exactly that");
        let mut vad = Vad::new(900, None).with_extra(800);
        assert_eq!((vad.end_ms(), vad.extra_ms()), (1700, 800));
        assert_eq!(ends(&run(&mut vad, &sentence(&mut g))), 1, "with 800 ms more it is one utterance");

        // The turn ends when the whole pause has passed, and not a frame sooner.
        let ended_after = |vad: &mut Vad, wait: Option<u32>| {
            let mut g = Gen::new();
            run(vad, &g.noise(600, -60.0));
            assert_eq!(run(vad, &g.speech(800, -25.0)), vec![Ev::Start]);
            if let Some(ms) = wait {
                vad.wait_up_to(ms);
            }
            let quiet = g.noise(4000, -60.0);
            let at = quiet.iter().position(|f| matches!(vad.push(f), Ev::End(_))).expect("never ended");
            (at as u32 + 1) * 20
        };
        let plain = ended_after(&mut Vad::new(900, None), None);
        assert!((900..=1000).contains(&plain), "{plain}");
        assert_eq!(ended_after(&mut Vad::new(900, None).with_extra(800), None), plain + 800);
        // The long wait for an unfinished sentence (stream.rs) gets it too, and loses it with the utterance.
        let patient = ended_after(&mut Vad::new(900, None), Some(2000));
        let mut vad = Vad::new(900, None).with_extra(800);
        assert_eq!((patient, ended_after(&mut vad, Some(2000))), (plain + 1100, plain + 1900));
        assert_eq!(ended_after(&mut vad, None), plain + 800, "the next utterance starts from the pause again");
        assert_eq!(ended_after(&mut vad, Some(0)), plain + 800, "and never waits less than it");
        // Set twice, it is not added twice.
        assert_eq!(Vad::new(900, None).with_extra(800).with_extra(1000).end_ms(), 1900);
    }

    #[test]
    fn two_separate_utterances_come_out_separately() {
        let (mut g, mut vad) = (Gen::new(), Vad::new(900, None));
        let mut audio = g.noise(500, -60.0);
        for _ in 0..2 {
            audio.extend(g.speech(700, -25.0));
            audio.extend(g.noise(1400, -60.0));
        }
        assert_eq!(run(&mut vad, &audio).iter().filter(|e| matches!(e, Ev::End(_))).count(), 2);
    }

    #[test]
    fn clicks_coughs_and_silence_are_ignored() {
        let (mut g, mut vad) = (Gen::new(), Vad::new(900, None));
        let mut audio = g.noise(800, -60.0);
        for _ in 0..5 {
            audio.extend(g.speech(60, -15.0)); // a key click: loud but 60 ms
            audio.extend(g.noise(700, -60.0));
        }
        audio.extend(g.speech(180, -20.0)); // a cough: starts a take, too short to keep
        audio.extend(g.noise(1500, -60.0));
        let ev = run(&mut vad, &audio);
        assert!(ev.iter().all(|e| !matches!(e, Ev::End(_))), "{ev:?}");
        assert!(run(&mut Vad::new(900, None), &vec![vec![0.0; FRAME]; 200]).is_empty(), "digital silence");
    }

    #[test]
    fn adapts_to_a_noisy_room_and_still_hears_speech() {
        let (mut g, mut vad) = (Gen::new(), Vad::new(900, None));
        // A fan starts: the floor must rise instead of treating it as endless speech.
        let quiet = g.noise(500, -65.0);
        let fan = g.noise(30_000, -42.0);
        let ev = run(&mut vad, &[quiet, fan].concat());
        assert!(ev.iter().filter(|e| matches!(e, Ev::End(_))).count() <= 1, "at most one false take while adapting");
        assert!(vad.floor_db() > -46.0 && vad.settled(), "floor followed the fan: {}", vad.floor_db());
        let mut audio = g.speech(1000, -22.0);
        audio.extend(g.noise(1500, -42.0));
        assert_eq!(run(&mut vad, &audio).iter().filter(|e| matches!(e, Ev::End(_))).count(), 1);
    }

    #[test]
    fn quiet_voice_is_heard_and_strict_onset_needs_a_loud_one() {
        let (mut g, mut vad) = (Gen::new(), Vad::new(900, None));
        let mut audio = g.noise(1000, -62.0);
        audio.extend(g.speech(1000, -42.0)); // soft-spoken, 20 dB over the room
        audio.extend(g.noise(1500, -62.0));
        assert_eq!(run(&mut vad, &audio).iter().filter(|e| matches!(e, Ev::End(_))).count(), 1);

        let mut strict = Vad::new(900, None);
        strict.onset_db = 30.0; // while parley is talking
        assert!(run(&mut strict, &audio).is_empty(), "leakage-level sound must not interrupt");
    }

    #[test]
    fn speaking_the_instant_the_listener_opens_is_heard() {
        // No lead-in at all: the floor estimate has only speech to look at.
        let (mut g, mut vad) = (Gen::new(), Vad::new(900, None));
        let mut audio = g.speech(1200, -25.0);
        audio.extend(g.noise(1500, -60.0));
        let ev = run(&mut vad, &audio);
        assert_eq!(ev.first(), Some(&Ev::Start));
        let Some(Ev::End(pcm)) = ev.last() else { panic!("no end") };
        assert!(pcm.len() / 16 >= 1100, "the first word was kept");
    }

    #[test]
    fn a_remembered_floor_prevents_a_false_start_in_a_loud_room() {
        let mut g = Gen::new();
        let room = g.noise(4000, -40.0);
        assert!(!run(&mut Vad::new(900, None), &room).is_empty(), "without a prior, a loud room looks like speech at first");
        assert!(run(&mut Vad::new(900, Some(-40.5)), &room).is_empty(), "with the remembered floor it does not");
        assert!(Vad::new(900, Some(f32::NAN)).floor_db() == QUIET_ROOM_DB);
    }

    #[test]
    fn dropped_frames_do_not_fake_speech() {
        let (mut g, mut vad) = (Gen::new(), Vad::new(900, None));
        let mut audio = g.noise(4000, -50.0);
        audio.extend(vec![vec![0.0; FRAME]; 8]); // a 160 ms device glitch of pure zeros
        audio.extend(g.noise(4000, -50.0));
        assert!(run(&mut vad, &audio).is_empty());
    }

    #[test]
    fn a_microphone_without_permission_is_noticed_once() {
        let mut deaf = Deaf::default();
        let fired: Vec<bool> = (0..400).map(|_| deaf.push(&[0.0; FRAME])).collect();
        assert_eq!(fired.iter().filter(|f| **f).count(), 1);
        assert!(fired[149], "after exactly three seconds");

        let (mut g, mut deaf) = (Gen::new(), Deaf::default());
        assert!(!deaf.push(&g.noise(20, -70.0)[0]), "the faintest real signal proves the microphone works");
        assert!((0..400).all(|_| !deaf.push(&[0.0; FRAME])), "later silence (a muted call) is not a fault");
    }

    #[test]
    fn endless_speech_is_cut_at_two_minutes_and_reset_discards() {
        let (mut g, mut vad) = (Gen::new(), Vad::new(900, None));
        let ev = run(&mut vad, &g.speech(125_000, -25.0));
        let Some(Ev::End(pcm)) = ev.iter().find(|e| matches!(e, Ev::End(_))) else { panic!("never cut") };
        assert!(pcm.len() / 16_000 <= 121);

        let mut vad = Vad::new(900, None);
        run(&mut vad, &g.noise(500, -60.0));
        assert_eq!(run(&mut vad, &g.speech(400, -25.0)), vec![Ev::Start]);
        vad.reset();
        assert!(run(&mut vad, &g.noise(2000, -60.0)).is_empty(), "nothing left over after reset");
    }
}
