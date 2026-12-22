use anyhow::{Context, Result, anyhow};
use lewton::inside_ogg::OggStreamReader;
use prism_core::{BuiltinDrum, NUM_PARTIALS, SamplerParams};
use rustfft::{FftPlanner, num_complex::Complex};
use std::f32::consts::TAU;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct LoadedSample {
    pub path: String,
    pub sample_rate: f32,
    pub left: Vec<f32>,
    pub right: Vec<f32>,
}

/// Load a `.wav` or `.ogg` audio file into normalized stereo `f32` buffers.
pub fn load_sample_file(path: &Path) -> Result<Arc<LoadedSample>> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();

    match ext.as_str() {
        "wav" => load_wav(path),
        "ogg" => load_ogg(path),
        _ => Err(anyhow!("Unsupported sample format '.{ext}' (use .wav or .ogg)")),
    }
}

fn decode_ogg_reader<R: std::io::Read + std::io::Seek>(
    path: &Path,
    src: R,
) -> Result<Arc<LoadedSample>> {
    let mut reader = OggStreamReader::new(src)
        .map_err(|e| anyhow!("Invalid OGG Vorbis stream in {}: {e}", path.display()))?;
    let channels = reader.ident_hdr.audio_channels.max(1) as usize;
    let sr = reader.ident_hdr.audio_sample_rate as f32;

    let mut left = Vec::new();
    let mut right = Vec::new();
    while let Some(pck) = reader
        .read_dec_packet_itl()
        .map_err(|e| anyhow!("OGG decode error: {e}"))?
    {
        let frames = pck.len() / channels;
        for f in 0..frames {
            let l = pck[f * channels] as f32 / 32768.0;
            let r = if channels > 1 {
                pck[f * channels + 1] as f32 / 32768.0
            } else {
                l
            };
            left.push(l);
            right.push(r);
        }
    }

    Ok(Arc::new(LoadedSample {
        path: path.to_string_lossy().to_string(),
        sample_rate: sr,
        left,
        right,
    }))
}

/// Extract an embedded OGG Vorbis stream from FL Studio factory `.wav` files (format tag `0x674f`
/// / `0x6771`, whose `data` chunk starts with `OggS`).
fn extract_ogg_in_wav(path: &Path) -> Option<Vec<u8>> {
    let raw = std::fs::read(path).ok()?;
    if raw.len() < 44 || &raw[0..4] != b"RIFF" || &raw[8..12] != b"WAVE" {
        return None;
    }
    let mut pos = 12usize;
    while pos + 8 <= raw.len() {
        let cid = &raw[pos..pos + 4];
        let csz = u32::from_le_bytes([raw[pos + 4], raw[pos + 5], raw[pos + 6], raw[pos + 7]])
            as usize;
        let body_start = pos + 8;
        let body_end = (body_start + csz).min(raw.len());
        if cid == b"data" && body_end >= body_start + 4 && &raw[body_start..body_start + 4] == b"OggS"
        {
            return Some(raw[body_start..body_end].to_vec());
        }
        pos = body_start + csz + (csz & 1);
    }
    None
}

fn load_wav(path: &Path) -> Result<Arc<LoadedSample>> {
    // Support FL Studio's OGG-Vorbis-in-WAV factory drum samples (tag 0x674f) natively!
    if let Some(ogg_bytes) = extract_ogg_in_wav(path) {
        return decode_ogg_reader(path, std::io::Cursor::new(ogg_bytes));
    }

    let mut reader = hound::WavReader::open(path)
        .with_context(|| format!("Failed to open WAV {}", path.display()))?;
    let spec = reader.spec();
    let channels = spec.channels.max(1) as usize;

    let interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .map(|s| s.unwrap_or(0.0))
            .collect(),
        hound::SampleFormat::Int => {
            let max_val = ((1i64 << (spec.bits_per_sample.saturating_sub(1))) - 1).max(1) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.unwrap_or(0) as f32 / max_val)
                .collect()
        }
    };

    let frames = interleaved.len() / channels;
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);
    for f in 0..frames {
        let l = interleaved[f * channels];
        let r = if channels > 1 {
            interleaved[f * channels + 1]
        } else {
            l
        };
        left.push(l);
        right.push(r);
    }

    Ok(Arc::new(LoadedSample {
        path: path.to_string_lossy().to_string(),
        sample_rate: spec.sample_rate as f32,
        left,
        right,
    }))
}

fn load_ogg(path: &Path) -> Result<Arc<LoadedSample>> {
    let file = File::open(path).with_context(|| format!("Failed to open OGG {}", path.display()))?;
    decode_ogg_reader(path, file)
}

/// Harmor-style WAV Spectral Resynthesis:
/// Runs an FFT on a loaded WAV/OGG file, detects its dominant fundamental, and extracts
/// 64 harmonic partial amplitudes so `PrismSynth` can play/morph/prism the sound!
pub fn analyze_wav_for_resynthesis(path: &Path) -> Result<Vec<f32>> {
    let sample = load_sample_file(path)?;
    if sample.left.is_empty() {
        return Err(anyhow!("Sample file is empty"));
    }

    let fft_len = 8192usize;
    let start = if sample.left.len() > fft_len * 2 {
        sample.left.len() / 5 // skip initial click transient
    } else {
        0
    };

    let mut buf: Vec<Complex<f32>> = vec![Complex::new(0.0, 0.0); fft_len];
    for i in 0..fft_len {
        let s = sample
            .left
            .get(start + i)
            .copied()
            .unwrap_or(0.0)
            + sample.right.get(start + i).copied().unwrap_or(0.0);
        // Hann window
        let win = 0.5 * (1.0 - (TAU * i as f32 / fft_len as f32).cos());
        buf[i] = Complex::new(s * 0.5 * win, 0.0);
    }

    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(fft_len);
    fft.process(&mut buf);

    let bin_hz = sample.sample_rate / fft_len as f32;
    let half = fft_len / 2;

    // Find strongest spectral peak in 60 Hz .. 1200 Hz as fundamental estimate
    let min_bin = (60.0 / bin_hz).ceil() as usize;
    let max_bin = ((1200.0 / bin_hz).floor() as usize).min(half - 1);
    let mut f0_bin = min_bin.max(1);
    let mut max_mag = 0.0f32;
    for b in min_bin..=max_bin {
        let mag = buf[b].norm();
        if mag > max_mag {
            max_mag = mag;
            f0_bin = b;
        }
    }
    let f0_hz = (f0_bin as f32 * bin_hz).max(55.0);

    // Sample magnitude around each harmonic multiple k * f0_hz
    let mut profile = vec![0.0f32; NUM_PARTIALS];
    let mut peak = 0.0001f32;
    for k in 1..=NUM_PARTIALS {
        let center = (k as f32 * f0_hz / bin_hz).round() as usize;
        if center >= half {
            break;
        }
        let lo = center.saturating_sub(2);
        let hi = (center + 2).min(half - 1);
        let mut local_max = 0.0f32;
        for b in lo..=hi {
            local_max = local_max.max(buf[b].norm());
        }
        profile[k - 1] = local_max;
        peak = peak.max(local_max);
    }

    for v in &mut profile {
        *v = (*v / peak).clamp(0.0, 1.0);
    }
    Ok(profile)
}

struct SamplerVoice {
    active: bool,
    pitch: u8,
    velocity: f32,
    pos: f64,
    rate: f64,
    age: f32,
    releasing: bool,
    env: f32,
    noise_state: u32,
    noise_prev: f32,
    drum_phase: f32,
}

impl SamplerVoice {
    fn new() -> Self {
        Self {
            active: false,
            pitch: 60,
            velocity: 1.0,
            pos: 0.0,
            rate: 1.0,
            age: 0.0,
            releasing: false,
            env: 1.0,
            noise_state: 0xDEAD_BEEF,
            noise_prev: 0.0,
            drum_phase: 0.0,
        }
    }

    #[inline(always)]
    fn next_noise(&mut self) -> f32 {
        self.noise_state = self
            .noise_state
            .wrapping_mul(1664525)
            .wrapping_add(1013904223);
        ((self.noise_state >> 8) as f32 / 8_388_608.0) - 1.0
    }

    /// 1-pole high-passed crisp noise (removes muddy low-end rumble from hats/snares/claps).
    #[inline(always)]
    fn next_crisp_noise(&mut self) -> f32 {
        let n = self.next_noise();
        let hp = (n - self.noise_prev) * 0.65;
        self.noise_prev = n;
        hp
    }
}

/// Polyphonic WAV/OGG Sampler with built-in synthesized drums as instant fallback.
pub struct SamplerInstrument {
    sample_rate: f32,
    loaded: Option<Arc<LoadedSample>>,
    voices: Vec<SamplerVoice>,
}

impl SamplerInstrument {
    pub fn new(sample_rate: f32) -> Self {
        let mut voices = Vec::with_capacity(12);
        for _ in 0..12 {
            voices.push(SamplerVoice::new());
        }
        Self {
            sample_rate,
            loaded: None,
            voices,
        }
    }

    pub fn set_sample(&mut self, sample: Option<Arc<LoadedSample>>) {
        self.loaded = sample;
    }

    pub fn loaded_path(&self) -> Option<&str> {
        self.loaded.as_deref().map(|s| s.path.as_str())
    }

    pub fn note_on(&mut self, pitch: u8, velocity: f32, params: &SamplerParams) {
        let idx = self
            .voices
            .iter()
            .position(|v| !v.active)
            .unwrap_or(0);
        let v = &mut self.voices[idx];
        v.active = true;
        v.pitch = pitch;
        v.velocity = velocity.clamp(0.05, 1.0);
        v.pos = 0.0;
        v.age = 0.0;
        v.releasing = false;
        v.env = 1.0;
        v.drum_phase = 0.0;

        // Match FL Studio Sampler behavior: loaded WAV/OGG samples always pitch relative to
        // root_note (60 = C5) even when one_shot is enabled (one_shot only skips note_off!),
        // while built-in synthesized drums stay locked to their tuned percussion pitch.
        let semitones = if params.one_shot && self.loaded.is_none() {
            params.pitch_offset
        } else {
            (pitch as f32 - params.root_note as f32) + params.pitch_offset
        };
        let pitch_mult = 2.0f64.powf(semitones as f64 / 12.0);
        let sr_ratio = self
            .loaded
            .as_ref()
            .map(|s| s.sample_rate as f64 / self.sample_rate as f64)
            .unwrap_or(1.0);
        v.rate = pitch_mult * sr_ratio;
    }

    pub fn note_off(&mut self, pitch: u8, params: &SamplerParams) {
        if params.one_shot {
            return; // FL Studio one-shot drums ring out naturally!
        }
        for v in &mut self.voices {
            if v.active && v.pitch == pitch {
                v.releasing = true;
            }
        }
    }

    pub fn panic(&mut self) {
        for v in &mut self.voices {
            v.active = false;
        }
    }

    pub fn render_block(
        &mut self,
        params: &SamplerParams,
        out_l: &mut [f32],
        out_r: &mut [f32],
        track_gain_l: f32,
        track_gain_r: f32,
    ) {
        let frames = out_l.len();
        let sr = self.sample_rate;
        let inv_sr = 1.0 / sr;
        let rel_step = 1.0 / (params.release.max(0.01) * sr);

        for i in 0..frames {
            let mut sum_l = 0.0f32;
            let mut sum_r = 0.0f32;

            for v in &mut self.voices {
                if !v.active {
                    continue;
                }

                if v.releasing {
                    v.env -= rel_step;
                    if v.env <= 0.001 {
                        v.active = false;
                        continue;
                    }
                }

                if let Some(sample) = &self.loaded {
                    let len = sample.left.len();
                    let i0 = v.pos as usize;
                    if i0 + 1 >= len {
                        v.active = false;
                        continue;
                    }
                    // 4-point Catmull-Rom cubic interpolation eliminates linear-interp aliasing
                    // when FL drum samples are pitched up sharply (e.g. Grv CH 11 at +11 st)!
                    let frac = (v.pos - i0 as f64) as f32;
                    let im1 = i0.saturating_sub(1);
                    let ip1 = (i0 + 1).min(len - 1);
                    let ip2 = (i0 + 2).min(len - 1);
                    #[inline(always)]
                    fn catmull(ym1: f32, y0: f32, y1: f32, y2: f32, t: f32) -> f32 {
                        let a0 = -0.5 * ym1 + 1.5 * y0 - 1.5 * y1 + 0.5 * y2;
                        let a1 = ym1 - 2.5 * y0 + 2.0 * y1 - 0.5 * y2;
                        let a2 = -0.5 * ym1 + 0.5 * y1;
                        ((a0 * t + a1) * t + a2) * t + y0
                    }
                    let l = catmull(
                        sample.left[im1],
                        sample.left[i0],
                        sample.left[ip1],
                        sample.left[ip2],
                        frac,
                    );
                    let r = catmull(
                        sample.right[im1],
                        sample.right[i0],
                        sample.right[ip1],
                        sample.right[ip2],
                        frac,
                    );
                    v.pos += v.rate;

                    let g = v.velocity * v.env * 0.9;
                    sum_l += l * g;
                    sum_r += r * g;
                } else {
                    // Punchy built-in drum synthesis voices (works out-of-the-box on Windows & Linux!)
                    let t = v.age;
                    v.age += inv_sr;
                    let s = match params.builtin_drum {
                        BuiltinDrum::Kick => {
                            if t > 0.36 {
                                v.active = false;
                                0.0
                            } else {
                                let freq = 50.0 + 160.0 * (-t * 42.0).exp();
                                v.drum_phase = (v.drum_phase + freq * inv_sr) % 1.0;
                                let click = (t * 2800.0 * TAU).sin() * (-t * 260.0).exp() * 0.32;
                                let body = (v.drum_phase * TAU).sin() * (-t * 9.5).exp();
                                ((body + click) * 1.45).tanh() * 0.96
                            }
                        }
                        BuiltinDrum::Kick808 => {
                            if t > 0.72 {
                                v.active = false;
                                0.0
                            } else {
                                let freq = 40.0 + 95.0 * (-t * 28.0).exp();
                                v.drum_phase = (v.drum_phase + freq * inv_sr) % 1.0;
                                let click = (-t * 320.0).exp() * 0.22;
                                let body = (v.drum_phase * TAU).sin() * (-t * 3.8).exp();
                                ((body + click) * 1.55).tanh() * 0.96
                            }
                        }
                        BuiltinDrum::KickAcoustic => {
                            if t > 0.28 {
                                v.active = false;
                                0.0
                            } else {
                                let freq = 62.0 + 115.0 * (-t * 48.0).exp();
                                v.drum_phase = (v.drum_phase + freq * inv_sr) % 1.0;
                                let beater = v.next_noise() * (-t * 160.0).exp() * 0.28;
                                let body = (v.drum_phase * TAU).sin() * (-t * 13.5).exp();
                                ((body + beater) * 1.30).tanh() * 0.92
                            }
                        }
                        BuiltinDrum::Snare => {
                            if t > 0.24 {
                                v.active = false;
                                0.0
                            } else {
                                let freq = 185.0 + 75.0 * (-t * 46.0).exp();
                                v.drum_phase = (v.drum_phase + freq * inv_sr) % 1.0;
                                let tone = (v.drum_phase * TAU).sin() * (-t * 24.0).exp() * 0.56;
                                let wires = v.next_crisp_noise() * (-t * 16.0).exp() * 0.85;
                                ((tone + wires) * 1.15).tanh() * 0.88
                            }
                        }
                        BuiltinDrum::TightSnare => {
                            if t > 0.16 {
                                v.active = false;
                                0.0
                            } else {
                                let freq = 215.0 + 90.0 * (-t * 60.0).exp();
                                v.drum_phase = (v.drum_phase + freq * inv_sr) % 1.0;
                                let tone = (v.drum_phase * TAU).sin() * (-t * 34.0).exp() * 0.52;
                                let snap = v.next_crisp_noise() * (-t * 26.0).exp() * 0.92;
                                ((tone + snap) * 1.2).tanh() * 0.86
                            }
                        }
                        BuiltinDrum::ClapSnare => {
                            if t > 0.26 {
                                v.active = false;
                                0.0
                            } else {
                                let burst = if t < 0.036 {
                                    (((t * 280.0).sin().abs()).powf(0.6)).max(0.15)
                                } else {
                                    0.85
                                };
                                let noise = v.next_crisp_noise() * burst * (-t * 15.0).exp() * 0.95;
                                let body = (t * 210.0 * TAU).sin() * (-t * 32.0).exp() * 0.28;
                                ((noise + body) * 1.15).tanh() * 0.84
                            }
                        }
                        BuiltinDrum::ClosedHat => {
                            if t > 0.068 {
                                v.active = false;
                                0.0
                            } else {
                                let n = v.next_crisp_noise();
                                let metallic = (t * 6800.0 * TAU).sin() * 0.18
                                    + (t * 9450.0 * TAU).sin() * 0.16
                                    + (t * 11200.0 * TAU).sin() * 0.12;
                                (n * 0.78 + metallic) * (-t * 64.0).exp() * 0.62
                            }
                        }
                        BuiltinDrum::OpenHat => {
                            if t > 0.34 {
                                v.active = false;
                                0.0
                            } else {
                                let n = v.next_crisp_noise();
                                let metallic = (t * 6800.0 * TAU).sin() * 0.18
                                    + (t * 9450.0 * TAU).sin() * 0.16
                                    + (t * 11200.0 * TAU).sin() * 0.12;
                                (n * 0.75 + metallic) * (-t * 10.5).exp() * 0.58
                            }
                        }
                    };
                    let g = v.velocity * 0.9;
                    sum_l += s * g;
                    sum_r += s * g;
                }
            }

            out_l[i] += sum_l * track_gain_l;
            out_r[i] += sum_r * track_gain_r;
        }
    }
}
