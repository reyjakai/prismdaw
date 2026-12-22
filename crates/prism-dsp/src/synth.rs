use prism_core::{NUM_PARTIALS, PrismSynthParams};
use std::f32::consts::TAU;
use std::sync::OnceLock;

const LUT_SIZE: usize = 4096;
const MAX_VOICES: usize = 16;
const MAX_UNISON: usize = 7;
const CONTROL_BLOCK: usize = 32;

fn sine_lut() -> &'static [f32; LUT_SIZE + 1] {
    static LUT: OnceLock<[f32; LUT_SIZE + 1]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = [0.0f32; LUT_SIZE + 1];
        for i in 0..=LUT_SIZE {
            table[i] = ((i as f32 / LUT_SIZE as f32) * TAU).sin();
        }
        table
    })
}

#[inline(always)]
fn fast_sin_u32(phase: u32, lut: &[f32; LUT_SIZE + 1]) -> f32 {
    // Top 12 bits index the 4096-entry LUT; next 8 bits interpolate smoothly (zero float casts/branches!)
    let idx = (phase >> 20) as usize;
    let frac = ((phase >> 12) & 0xFF) as f32 * (1.0 / 256.0);
    lut[idx] + (lut[idx + 1] - lut[idx]) * frac
}

#[inline]
pub fn midi_to_hz(pitch: u8) -> f32 {
    440.0 * 2.0f32.powf((pitch as f32 - 69.0) / 12.0)
}

/// Compute base harmonic magnitudes (before per-voice filter/pluck/phaser) from synth params.
fn compute_base_harmonics(params: &PrismSynthParams) -> [f32; NUM_PARTIALS] {
    let mut base = [0.0f32; NUM_PARTIALS];
    let slope = params.harmonic_slope.clamp(0.35, 2.8);

    for k in 1..=NUM_PARTIALS {
        let kf = k as f32;
        let is_even = (k % 2) == 0;

        // Saw = 1/k^slope, Square = odd harmonics only
        let saw_w = 1.0 / kf.powf(slope);
        let sq_w = if is_even { 0.0 } else { 1.35 / kf.powf(slope) };
        let mut w = saw_w * (1.0 - params.timbre_morph) + sq_w * params.timbre_morph;

        // Even/Odd spectral tilt
        if is_even {
            let even_gain = (1.0 + params.even_odd).clamp(0.0, 2.0);
            w *= even_gain;
        } else if k > 1 {
            let odd_gain = (1.0 - params.even_odd * 0.6).clamp(0.15, 1.8);
            w *= odd_gain;
        }

        // Blend with resynthesized WAV profile if loaded
        if let Some(profile) = &params.resynth_profile {
            if let Some(&rw) = profile.get(k - 1) {
                let mix = params.resynth_mix.clamp(0.0, 1.0);
                w = w * (1.0 - mix) + rw * mix;
            }
        }

        base[k - 1] = w;
    }

    // Harmonizer: copy lower spectrum upward at octave (2x) and twelfth (3x)
    if params.harmonizer > 0.001 {
        let h = params.harmonizer.clamp(0.0, 1.0);
        let orig = base;
        for k in 1..=NUM_PARTIALS {
            let mut extra = 0.0;
            if k % 2 == 0 {
                extra += orig[k / 2 - 1] * 0.55 * h;
            }
            if k % 3 == 0 {
                extra += orig[k / 3 - 1] * 0.30 * h;
            }
            base[k - 1] += extra;
        }
    }

    base
}

/// Apply spectral filter + phaser + pluck to compute live partial gains for a given fundamental Hz.
fn shape_spectrum(
    base: &[f32; NUM_PARTIALS],
    params: &PrismSynthParams,
    f0: f32,
    sample_rate: f32,
    note_age: f32,
    filter_env: f32,
    phaser_phase: f32,
    out_amps: &mut [f32; NUM_PARTIALS],
    out_ratios: &mut [f32; NUM_PARTIALS],
) {
    let nyquist = sample_rate * 0.46;
    let cutoff = (params.filter_cutoff * 2.0f32.powf(params.filter_env_amt * filter_env))
        .clamp(40.0, 20000.0);
    let res = params.filter_resonance.clamp(0.0, 1.0);
    let prism = params.prism.clamp(-1.0, 1.0);
    let pluck = params.pluck.clamp(0.0, 1.0);
    let phaser_mix = params.phaser_mix.clamp(0.0, 1.0);
    let phaser_width = params.phaser_width.clamp(0.4, 8.0);

    for k in 1..=NUM_PARTIALS {
        let kf = k as f32;
        // Harmor-style Prism: shift higher partials inharmonically while keeping fundamental locked
        let ratio = if k == 1 || prism.abs() < 0.0005 {
            kf
        } else {
            let shift = prism * 0.32 * (kf - 1.0).powf(1.22) * (kf * 0.73).sin();
            (kf + shift).max(1.05)
        };
        out_ratios[k - 1] = ratio;

        let freq = f0 * ratio;
        if freq >= nyquist {
            out_amps[k - 1] = 0.0;
            continue;
        }

        let mut amp = base[k - 1];
        if amp < 1e-5 {
            out_amps[k - 1] = 0.0;
            continue;
        }

        // Spectral low-pass filter (24 dB/oct smooth rolloff + resonant peak right at cutoff)
        let f_ratio = freq / cutoff;
        let lp = 1.0 / (1.0 + f_ratio.powi(4));
        let oct_dist = f_ratio.max(0.01).log2();
        let res_peak = res * 1.45 * (-oct_dist * oct_dist * 10.0).exp();
        amp *= (lp + res_peak).min(2.6);

        // Pluck: higher harmonics damp faster over time
        if pluck > 0.001 && k > 1 {
            let damp = (-note_age * pluck * 4.5 * ((kf - 1.0) / 8.0)).exp();
            amp *= damp;
        }

        // Spectral Phaser: moving comb notches across log-frequency axis
        if phaser_mix > 0.001 {
            let log_f = (freq.max(20.0) / 110.0).log2();
            let notch = 0.5 + 0.5 * (log_f * phaser_width * TAU + phaser_phase).sin();
            amp *= 1.0 - phaser_mix * 0.88 * notch;
        }

        out_amps[k - 1] = amp;
    }
}

/// Preview spectrum for the Harmor-style live visualizer in the UI.
pub fn compute_preview_spectrum(params: &PrismSynthParams, phaser_phase: f32) -> [f32; NUM_PARTIALS] {
    let base = compute_base_harmonics(params);
    let mut amps = [0.0f32; NUM_PARTIALS];
    let mut ratios = [0.0f32; NUM_PARTIALS];
    shape_spectrum(
        &base,
        params,
        130.81, // C3 preview fundamental
        48000.0,
        0.05,
        0.4,
        phaser_phase,
        &mut amps,
        &mut ratios,
    );
    let max_a = amps.iter().copied().fold(0.001f32, f32::max);
    for a in &mut amps {
        *a = (*a / max_a).clamp(0.0, 1.0);
    }
    amps
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EnvStage {
    Idle,
    Attack,
    Decay,
    Sustain,
    Release,
}

struct AdditiveVoice {
    active: bool,
    pitch: u8,
    velocity: f32,
    f0: f32,
    age: f32,
    env_stage: EnvStage,
    env_val: f32,
    release_start: f32,
    filter_env: f32,
    control_counter: usize,
    /// Current unison count
    unison: usize,
    /// Per-unison detune multiplier and stereo gains
    unison_mult: [f32; MAX_UNISON],
    unison_pan_l: [f32; MAX_UNISON],
    unison_pan_r: [f32; MAX_UNISON],
    /// Fixed-point phase [0..2^32) per [unison][partial] — branchless wrapping_add!
    phases: [[u32; NUM_PARTIALS]; MAX_UNISON],
    /// Compacted list of ONLY audible partials (amp > 1e-3) refreshed every CONTROL_BLOCK samples
    num_active_partials: usize,
    active_k: [u8; NUM_PARTIALS],
    active_amps: [f32; NUM_PARTIALS],
    /// Precomputed base phase increment per unison per active partial slot
    active_incs: [[u32; NUM_PARTIALS]; MAX_UNISON],
}

impl AdditiveVoice {
    fn new() -> Self {
        Self {
            active: false,
            pitch: 60,
            velocity: 1.0,
            f0: 261.63,
            age: 0.0,
            env_stage: EnvStage::Idle,
            env_val: 0.0,
            release_start: 0.0,
            filter_env: 1.0,
            control_counter: 0,
            unison: 1,
            unison_mult: [1.0; MAX_UNISON],
            unison_pan_l: [0.707; MAX_UNISON],
            unison_pan_r: [0.707; MAX_UNISON],
            phases: [[0; NUM_PARTIALS]; MAX_UNISON],
            num_active_partials: 0,
            active_k: [0; NUM_PARTIALS],
            active_amps: [0.0; NUM_PARTIALS],
            active_incs: [[0; NUM_PARTIALS]; MAX_UNISON],
        }
    }

    fn trigger(
        &mut self,
        pitch: u8,
        velocity: f32,
        params: &PrismSynthParams,
        rng_seed: &mut u32,
    ) {
        self.active = true;
        self.pitch = pitch;
        self.velocity = velocity.clamp(0.05, 1.0);
        self.f0 = midi_to_hz(pitch);
        self.age = 0.0;
        self.env_stage = EnvStage::Attack;
        self.env_val = 0.0;
        self.filter_env = 1.0;
        self.control_counter = 0;

        let u_count = (params.unison_voices as usize).clamp(1, MAX_UNISON);
        self.unison = u_count;
        let detune_cents = params.unison_detune.clamp(0.0, 80.0);
        let pan_spread = params.unison_pan.clamp(0.0, 1.0);
        let norm = 1.0 / (u_count as f32).sqrt();

        for u in 0..u_count {
            let pos = if u_count == 1 {
                0.0
            } else {
                (u as f32 / (u_count - 1) as f32) * 2.0 - 1.0
            };
            let cents = pos * detune_cents;
            self.unison_mult[u] = 2.0f32.powf(cents / 1200.0);

            let pan = (pos * pan_spread).clamp(-1.0, 1.0);
            let angle = (pan + 1.0) * 0.25 * std::f32::consts::PI;
            self.unison_pan_l[u] = angle.cos() * norm;
            self.unison_pan_r[u] = angle.sin() * norm;

            // Deterministic pseudo-random phase spread for lush unison
            for k in 0..NUM_PARTIALS {
                *rng_seed = rng_seed.wrapping_mul(1664525).wrapping_add(1013904223);
                self.phases[u][k] = if u == 0 && u_count == 1 { 0 } else { *rng_seed };
            }
        }
    }

    fn release(&mut self) {
        if self.active && self.env_stage != EnvStage::Release {
            self.env_stage = EnvStage::Release;
            self.release_start = self.env_val;
        }
    }
}

/// Simple stereo chorus delay line.
struct StereoChorus {
    buf_l: Vec<f32>,
    buf_r: Vec<f32>,
    write_idx: usize,
    lfo_phase: f32,
}

impl StereoChorus {
    fn new(sample_rate: f32) -> Self {
        let len = (sample_rate * 0.05).max(1024.0) as usize;
        Self {
            buf_l: vec![0.0; len],
            buf_r: vec![0.0; len],
            write_idx: 0,
            lfo_phase: 0.0,
        }
    }

    fn process(&mut self, l: f32, r: f32, mix: f32, sample_rate: f32) -> (f32, f32) {
        if mix < 0.001 {
            return (l, r);
        }
        let len = self.buf_l.len();
        self.buf_l[self.write_idx] = l;
        self.buf_r[self.write_idx] = r;

        self.lfo_phase = (self.lfo_phase + 0.75 / sample_rate) % 1.0;
        let mod_l = 0.5 + 0.5 * (self.lfo_phase * TAU).sin();
        let mod_r = 0.5 + 0.5 * ((self.lfo_phase + 0.25) * TAU).sin();

        let d_l = (0.007 + mod_l * 0.009) * sample_rate;
        let d_r = (0.008 + mod_r * 0.009) * sample_rate;

        let read = |buf: &[f32], delay: f32| {
            let pos = (self.write_idx as f32 + len as f32 - delay) % len as f32;
            let i0 = pos as usize % len;
            let i1 = (i0 + 1) % len;
            let frac = pos - pos.floor();
            buf[i0] + (buf[i1] - buf[i0]) * frac
        };

        let wet_l = read(&self.buf_l, d_l);
        let wet_r = read(&self.buf_r, d_r);
        self.write_idx = (self.write_idx + 1) % len;

        let dry = 1.0 - mix * 0.45;
        (l * dry + wet_l * mix * 0.65, r * dry + wet_r * mix * 0.65)
    }

    fn reset(&mut self) {
        self.buf_l.fill(0.0);
        self.buf_r.fill(0.0);
        self.write_idx = 0;
    }
}

/// Lightweight Schroeder stereo reverb (4 comb + 2 allpass per channel).
struct SimpleReverb {
    combs_l: [Vec<f32>; 4],
    combs_r: [Vec<f32>; 4],
    idx_l: [usize; 4],
    idx_r: [usize; 4],
    lp_l: [f32; 4],
    lp_r: [f32; 4],
    ap_l: [Vec<f32>; 2],
    ap_r: [Vec<f32>; 2],
    ap_idx_l: [usize; 2],
    ap_idx_r: [usize; 2],
}

impl SimpleReverb {
    fn new(sample_rate: f32) -> Self {
        let scale = sample_rate / 44100.0;
        let mk = |n: usize| vec![0.0; ((n as f32 * scale) as usize).max(32)];
        Self {
            combs_l: [mk(1116), mk(1188), mk(1277), mk(1356)],
            combs_r: [mk(1139), mk(1211), mk(1300), mk(1379)],
            idx_l: [0; 4],
            idx_r: [0; 4],
            lp_l: [0.0; 4],
            lp_r: [0.0; 4],
            ap_l: [mk(225), mk(556)],
            ap_r: [mk(248), mk(579)],
            ap_idx_l: [0; 2],
            ap_idx_r: [0; 2],
        }
    }

    fn process(&mut self, l: f32, r: f32, mix: f32) -> (f32, f32) {
        if mix < 0.001 {
            return (l, r);
        }
        let inp = (l + r) * 0.25;
        let fb = 0.80f32;
        let damp = 0.35f32;

        let mut out_l = 0.0;
        let mut out_r = 0.0;
        for i in 0..4 {
            let y_l = self.combs_l[i][self.idx_l[i]];
            self.lp_l[i] = y_l * (1.0 - damp) + self.lp_l[i] * damp;
            self.combs_l[i][self.idx_l[i]] = inp + self.lp_l[i] * fb;
            self.idx_l[i] = (self.idx_l[i] + 1) % self.combs_l[i].len();
            out_l += y_l;

            let y_r = self.combs_r[i][self.idx_r[i]];
            self.lp_r[i] = y_r * (1.0 - damp) + self.lp_r[i] * damp;
            self.combs_r[i][self.idx_r[i]] = inp + self.lp_r[i] * fb;
            self.idx_r[i] = (self.idx_r[i] + 1) % self.combs_r[i].len();
            out_r += y_r;
        }

        for i in 0..2 {
            let b_l = self.ap_l[i][self.ap_idx_l[i]];
            let v_l = out_l + b_l * 0.5;
            self.ap_l[i][self.ap_idx_l[i]] = v_l;
            out_l = b_l - v_l * 0.5;
            self.ap_idx_l[i] = (self.ap_idx_l[i] + 1) % self.ap_l[i].len();

            let b_r = self.ap_r[i][self.ap_idx_r[i]];
            let v_r = out_r + b_r * 0.5;
            self.ap_r[i][self.ap_idx_r[i]] = v_r;
            out_r = b_r - v_r * 0.5;
            self.ap_idx_r[i] = (self.ap_idx_r[i] + 1) % self.ap_r[i].len();
        }

        let m = mix.clamp(0.0, 1.0);
        (l * (1.0 - m * 0.35) + out_l * m * 0.45, r * (1.0 - m * 0.35) + out_r * m * 0.45)
    }

    fn reset(&mut self) {
        for c in &mut self.combs_l {
            c.fill(0.0);
        }
        for c in &mut self.combs_r {
            c.fill(0.0);
        }
        for a in &mut self.ap_l {
            a.fill(0.0);
        }
        for a in &mut self.ap_r {
            a.fill(0.0);
        }
        self.lp_l = [0.0; 4];
        self.lp_r = [0.0; 4];
    }
}

/// Complete polyphonic Harmor-inspired Additive Synthesizer.
pub struct PrismSynth {
    sample_rate: f32,
    voices: Vec<AdditiveVoice>,
    phaser_phase: f32,
    rng_seed: u32,
    chorus: StereoChorus,
    reverb: SimpleReverb,
}

impl PrismSynth {
    pub fn new(sample_rate: f32) -> Self {
        let mut voices = Vec::with_capacity(MAX_VOICES);
        for _ in 0..MAX_VOICES {
            voices.push(AdditiveVoice::new());
        }
        Self {
            sample_rate,
            voices,
            phaser_phase: 0.0,
            rng_seed: 0x1337_BEEF,
            chorus: StereoChorus::new(sample_rate),
            reverb: SimpleReverb::new(sample_rate),
        }
    }

    pub fn note_on(&mut self, pitch: u8, velocity: f32, params: &PrismSynthParams) {
        // Steal an idle voice, or retrigger same pitch, or steal quietest voice
        let idx = self
            .voices
            .iter()
            .position(|v| !v.active)
            .or_else(|| self.voices.iter().position(|v| v.pitch == pitch))
            .unwrap_or_else(|| {
                self.voices
                    .iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| a.env_val.total_cmp(&b.env_val))
                    .map(|(i, _)| i)
                    .unwrap_or(0)
            });

        self.voices[idx].trigger(pitch, velocity, params, &mut self.rng_seed);
    }

    pub fn note_off(&mut self, pitch: u8) {
        for v in &mut self.voices {
            if v.active && v.pitch == pitch && v.env_stage != EnvStage::Release {
                v.release();
            }
        }
    }

    pub fn all_notes_off(&mut self) {
        for v in &mut self.voices {
            v.release();
        }
    }

    pub fn panic(&mut self) {
        for v in &mut self.voices {
            v.active = false;
            v.env_stage = EnvStage::Idle;
            v.env_val = 0.0;
        }
        self.chorus.reset();
        self.reverb.reset();
    }

    /// Render a stereo block directly into `out_l` and `out_r` (additive mixing).
    pub fn render_block(
        &mut self,
        params: &PrismSynthParams,
        out_l: &mut [f32],
        out_r: &mut [f32],
        track_gain_l: f32,
        track_gain_r: f32,
    ) {
        let frames = out_l.len();
        let sr = self.sample_rate;
        let inv_sr = 1.0 / sr;
        let lut = sine_lut();
        let base_harmonics = compute_base_harmonics(params);

        let attack_step = 1.0 / (params.attack.max(0.001) * sr);
        let decay_step = 1.0 / (params.decay.max(0.005) * sr);
        let sustain = params.sustain.clamp(0.0, 1.0);
        let release_step = 1.0 / (params.release.max(0.005) * sr);
        let filter_decay_mult = (-1.0 / (params.filter_decay.max(0.01) * sr)).exp();
        let phaser_inc = (params.phaser_rate.clamp(0.02, 12.0) * TAU) * inv_sr;
        let drive_gain = 1.0 + params.drive.clamp(0.0, 1.0) * 4.5;

        for i in 0..frames {
            self.phaser_phase = (self.phaser_phase + phaser_inc) % TAU;
            let mut sum_l = 0.0f32;
            let mut sum_r = 0.0f32;

            for v in &mut self.voices {
                if !v.active {
                    continue;
                }

                // Update amp ADSR envelope
                match v.env_stage {
                    EnvStage::Idle => {
                        v.active = false;
                        continue;
                    }
                    EnvStage::Attack => {
                        v.env_val += attack_step;
                        if v.env_val >= 1.0 {
                            v.env_val = 1.0;
                            v.env_stage = EnvStage::Decay;
                        }
                    }
                    EnvStage::Decay => {
                        v.env_val -= (1.0 - sustain) * decay_step;
                        if v.env_val <= sustain {
                            v.env_val = sustain;
                            v.env_stage = EnvStage::Sustain;
                        }
                    }
                    EnvStage::Sustain => {
                        v.env_val = sustain;
                    }
                    EnvStage::Release => {
                        v.env_val -= v.release_start.max(0.05) * release_step;
                        if v.env_val <= 0.0002 {
                            v.env_val = 0.0;
                            v.active = false;
                            v.env_stage = EnvStage::Idle;
                            continue;
                        }
                    }
                }

                v.age += inv_sr;
                v.filter_env *= filter_decay_mult;

                // Refresh compacted active partial list every CONTROL_BLOCK samples
                if v.control_counter == 0 {
                    let mut tmp_amps = [0.0f32; NUM_PARTIALS];
                    let mut tmp_ratios = [1.0f32; NUM_PARTIALS];
                    shape_spectrum(
                        &base_harmonics,
                        params,
                        v.f0,
                        sr,
                        v.age,
                        v.filter_env,
                        self.phaser_phase,
                        &mut tmp_amps,
                        &mut tmp_ratios,
                    );
                    let mut count = 0usize;
                    let hz_to_u32 = (4_294_967_296.0_f64 / sr as f64) * v.f0 as f64;
                    for k in 0..NUM_PARTIALS {
                        let a = tmp_amps[k];
                        if a > 0.0015 {
                            v.active_k[count] = k as u8;
                            v.active_amps[count] = a;
                            let base_inc = hz_to_u32 * tmp_ratios[k] as f64;
                            for u in 0..v.unison {
                                v.active_incs[u][count] =
                                    (base_inc * v.unison_mult[u] as f64) as u32;
                            }
                            count += 1;
                        }
                    }
                    v.num_active_partials = count;
                    v.control_counter = CONTROL_BLOCK;
                }
                v.control_counter -= 1;

                let voice_gain = v.env_val * v.velocity * 0.24;
                let n_act = v.num_active_partials;

                for u in 0..v.unison {
                    let mut u_sample = 0.0f32;
                    let phases = &mut v.phases[u];
                    let incs = &v.active_incs[u];

                    for j in 0..n_act {
                        let k = v.active_k[j] as usize;
                        let ph = phases[k].wrapping_add(incs[j]);
                        phases[k] = ph;
                        u_sample += fast_sin_u32(ph, lut) * v.active_amps[j];
                    }

                    sum_l += u_sample * voice_gain * v.unison_pan_l[u];
                    sum_r += u_sample * voice_gain * v.unison_pan_r[u];
                }
            }

            // Warm soft-clip drive
            if params.drive > 0.01 {
                sum_l = (sum_l * drive_gain).tanh() / drive_gain.sqrt();
                sum_r = (sum_r * drive_gain).tanh() / drive_gain.sqrt();
            }

            // Built-in Chorus & Reverb
            let (ch_l, ch_r) = self.chorus.process(sum_l, sum_r, params.chorus_mix, sr);
            let (rv_l, rv_r) = self.reverb.process(ch_l, ch_r, params.reverb_mix);

            out_l[i] += rv_l * track_gain_l;
            out_r[i] += rv_r * track_gain_r;
        }
    }
}
