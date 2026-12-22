use prism_vst3::{NeuralAmpProcessor, PrismKit};
use std::sync::Arc;

const MAX_KIT_VOICES: usize = 64;

struct KitVoice {
    active: bool,
    pitch: u8,
    region_idx: usize,
    pos: f64,
    rate: f64,
    velocity: f32,
    human_gain: f32,
    /// Subtle micro-onset delay in samples (0..4ms) for organic humanize groove
    delay_samples: u16,
    /// Smooth attack ramp (prevents mechanical clicks/thumps on fast bass retriggers)
    attack_env: f32,
    releasing: bool,
    fast_choke: bool,
    /// True when crossfading/playing through a region's REAL recorded post-note-off release/reverb tail
    in_release_tail: bool,
    tail_pos: f64,
    tail_xfade: f32,
    /// Scales the recorded release/reverb tail proportionally to how long the note was actually held
    /// (a 107ms stab feeds less energy into Harmor's reverb tank than a 2.6s sustained hold!)
    tail_gain: f32,
    env: f32,
}

impl KitVoice {
    fn new() -> Self {
        Self {
            active: false,
            pitch: 60,
            region_idx: 0,
            pos: 0.0,
            rate: 1.0,
            velocity: 1.0,
            human_gain: 1.0,
            delay_samples: 0,
            attack_env: 1.0,
            releasing: false,
            fast_choke: false,
            in_release_tail: false,
            tail_pos: 0.0,
            tail_xfade: 0.0,
            tail_gain: 1.0,
            env: 1.0,
        }
    }
}

/// Zero-dependency, 32-voice polyphonic velocity-layered, round-robin & momentary keyswitch-articulated
/// multisample player for `.prismkit` archives. Plays captured Odin III, ML Drums, and Ample Bass P
/// kits identically on Windows & Linux with unbroken sustain, crossfade looping, and organic humanize!
pub struct KitPlayer {
    sample_rate: f32,
    kit: Arc<PrismKit>,
    voices: Vec<KitVoice>,
    /// Momentary held keyswitch stack (e.g. Odin III KS 13/14/15/22/26/29/32 held during chugs/leads)
    held_keyswitches: Vec<u8>,
    /// Per-pitch round-robin counter for cycling through captured alternating finger/pick takes
    rr_counter: [u8; 128],
    /// Deterministic fast PRNG for subtle humanize (velocity, micro-pitch, micro-timing)
    rng_state: u32,
    is_synth: bool,
    is_mono_bass: bool,
    is_acoustic_bass: bool,
    has_articulations: bool,
    min_lo_note: u8,
    amp_chord_gain: f32,
    /// Optional pure-Rust nonlinear guitar amp + 512-tap Cabinet IR (active for clean DI guitar kits!)
    amp: Option<NeuralAmpProcessor>,
    amp_scratch_l: Vec<f32>,
    amp_scratch_r: Vec<f32>,
}

impl KitPlayer {
    pub fn new(sample_rate: f32, kit: Arc<PrismKit>) -> Self {
        let mut voices = Vec::with_capacity(MAX_KIT_VOICES);
        for _ in 0..MAX_KIT_VOICES {
            voices.push(KitVoice::new());
        }
        let is_synth = {
            let sp = kit.source_plugin.to_ascii_lowercase();
            sp.contains("harmor")
                || sp.contains("sytrus")
                || sp.contains("harmless")
                || sp.contains("flex")
                || sp.contains("sawer")
                || sp.contains("serum")
                || sp.contains("vital")
        };
        let is_mono_bass = !kit.is_drum_kit && kit.name.to_lowercase().contains("bass");
        let is_acoustic_bass = is_mono_bass && !is_synth;
        let has_articulations = kit.regions.iter().any(|r| r.articulation.is_some());
        let min_lo_note = kit.regions.iter().map(|r| r.lo_note).min().unwrap_or(0);
        // Seed PRNG uniquely from kit name so Lead 1 vs Lead 2 / Chug / Bass humanize independently!
        let mut seed = 0x9E37_79B9u32;
        for b in kit.name.bytes() {
            seed = seed.wrapping_mul(31).wrapping_add(b as u32);
        }
        let amp = kit
            .amp_model
            .as_ref()
            .map(|p| NeuralAmpProcessor::new(sample_rate, p));
        Self {
            sample_rate,
            kit,
            voices,
            held_keyswitches: Vec::with_capacity(8),
            rr_counter: [0; 128],
            rng_state: seed | 1,
            is_synth,
            is_mono_bass,
            is_acoustic_bass,
            has_articulations,
            min_lo_note,
            amp_chord_gain: 1.0,
            amp,
            amp_scratch_l: Vec::new(),
            amp_scratch_r: Vec::new(),
        }
    }

    #[inline]
    fn next_rand_bipolar(&mut self) -> f32 {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng_state = x;
        // Returns -1.0 ..= +1.0
        ((x as f32) / (u32::MAX as f32)) * 2.0 - 1.0
    }

    pub fn kit_name(&self) -> &str {
        &self.kit.name
    }

    pub fn note_on(&mut self, pitch: u8, velocity: f32) {
        // Handle momentary keyswitch notes (pitch < 36) ONLY for articulated kits (e.g. Odin III)
        // so low synth bass kits (e.g. E1=28..C2=36) play cleanly!
        if !self.kit.is_drum_kit && self.has_articulations && pitch < 36 {
            let has_art = self
                .kit
                .regions
                .iter()
                .any(|r| r.articulation == Some(pitch));
            if has_art {
                self.held_keyswitches.retain(|&k| k != pitch);
                self.held_keyswitches.push(pitch);
            }
            return;
        }

        let vel = velocity.clamp(0.05, 1.0);
        let cur_art = self.held_keyswitches.last().copied();
        let is_mono_bass = self.is_mono_bass;

        // Respect actual playable note bounds (e.g. ABPL2 starts at E1=40 so silent/KS 37..39
        // never trigger phantom pitched-down notes in Portable mode!)
        if !self.kit.is_drum_kit && pitch < self.min_lo_note {
            return;
        }

        // Retrigger choke:
        // - Acoustic/electric bass & articulated guitars (Odin III): choke previous note cleanly.
        // - Pure synths (Harmor, Sytrus, etc.): NEVER 16ms-choke ringing reverb/delay carryover
        //   tails! Let previous notes ring out polyphonically just like Harmor's post-voice FX!
        let is_legato_shred = matches!(cur_art, Some(13) | Some(14));
        if !self.kit.is_drum_kit && !self.is_synth {
            for v in &mut self.voices {
                if v.active && (is_mono_bass || is_legato_shred || v.pitch == pitch) {
                    v.releasing = true;
                    v.fast_choke = true;
                }
            }
        }

        let last_rr = self.rr_counter[(pitch as usize) & 127];
        // Pick a non-repeating pseudo-random RR index for drums (destroys cyclic patterns on
        // 280 BPM double-kick & snare rolls!), sequential cycling for bass & guitar.
        let r_pick = ((self.next_rand_bipolar() + 1.0) * 127.0) as u8;

        let mut picked_rr = last_rr.wrapping_add(1);
        let find_for_art = |art: Option<u8>, picked_out: &mut u8| -> Option<usize> {
            // Count all exact matching round-robin takes for (art, pitch, vel) without allocating!
            let mut match_count = 0usize;
            for r in &self.kit.regions {
                if r.articulation == art
                    && pitch >= r.lo_note
                    && pitch <= r.hi_note
                    && vel >= r.lo_vel - 0.001
                    && vel <= r.hi_vel + 0.001
                {
                    match_count += 1;
                }
            }
            if match_count > 0 {
                let target_idx = if self.kit.is_drum_kit && match_count > 1 {
                    let last_i = (last_rr as usize) % match_count;
                    let step = 1 + ((r_pick as usize) % (match_count - 1));
                    (last_i + step) % match_count
                } else {
                    (last_rr as usize + 1) % match_count
                };
                *picked_out = target_idx as u8;
                let mut seen = 0usize;
                for (i, r) in self.kit.regions.iter().enumerate() {
                    if r.articulation == art
                        && pitch >= r.lo_note
                        && pitch <= r.hi_note
                        && vel >= r.lo_vel - 0.001
                        && vel <= r.hi_vel + 0.001
                    {
                        if seen == target_idx {
                            return Some(i);
                        }
                        seen += 1;
                    }
                }
            }
            // Fallback: closest pitch (and cycle any round-robins sharing that root)
            if self.kit.is_drum_kit {
                self.kit
                    .regions
                    .iter()
                    .position(|r| r.articulation == art && r.root_note == pitch)
            } else {
                self.kit
                    .regions
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.articulation == art)
                    .min_by_key(|(_, r)| (pitch as i32 - r.root_note as i32).abs())
                    .map(|(i, _)| i)
            }
        };

        let Some(region_idx) = find_for_art(cur_art, &mut picked_rr)
            .or_else(|| find_for_art(None, &mut picked_rr))
        else {
            return;
        };
        self.rr_counter[(pitch as usize) & 127] = picked_rr;

        let (reg_one_shot, reg_root_note, reg_sample_rate) = {
            let r = &self.kit.regions[region_idx];
            (r.one_shot, r.root_note, r.sample_rate)
        };
        let v_idx = self
            .voices
            .iter()
            .position(|v| !v.active)
            .or_else(|| {
                // Steal the oldest releasing/tail voice first so fresh note attacks & active ring stay intact
                self.voices
                    .iter()
                    .enumerate()
                    .filter(|(_, v)| v.releasing || v.in_release_tail)
                    .max_by(|(_, a), (_, b)| {
                        (a.pos + a.tail_pos).total_cmp(&(b.pos + b.tail_pos))
                    })
                    .map(|(i, _)| i)
            })
            .or_else(|| {
                self.voices
                    .iter()
                    .enumerate()
                    .max_by(|(_, a), (_, b)| a.pos.total_cmp(&b.pos))
                    .map(|(i, _)| i)
            })
            .unwrap_or(0);

        // Organic humanization tuned per instrument class:
        // - Drums: strong drummer humanization (±11% vel, non-repeating 5-RR, 0-3ms kick/snare &
        //   0-6ms hat/cymbal groove, ±14 cents snare/cymbal strike variation, rock-solid kick pitch)
        // - Bass: warm fingered groove (±8.5% vel, ±4 cents, 0-4.5ms, 3.5ms soft attack)
        // - Guitars: NO comb-filter micro-delay/detune (prevents 180-deg phase cancellation between
        //   double-tracked Lead 1 & Lead 2 — Odin III's real humanize/vibrato is baked into takes!)
        let r_vel = self.next_rand_bipolar();
        let r_det = self.next_rand_bipolar();
        let r_time = (self.next_rand_bipolar() + 1.0) * 0.5; // 0..1

        let (vel_jitter, detune_cents, max_delay_ms) = if self.is_acoustic_bass {
            (0.085, 4.0, 4.5)
        } else if self.kit.is_drum_kit {
            if pitch == 36 {
                // Kick: solid pitch, natural foot dynamics + tight pocket
                (0.10, 0.0, 2.8)
            } else if pitch <= 40 {
                // Snare: natural left/right stick dynamics + slight head strike overtone shift
                (0.12, 8.0, 3.2)
            } else {
                // Hi-hats & Crashes: natural cymbal stick strike pitch/velocity/timing feel
                (0.13, 15.0, 5.8)
            }
        } else if self.has_articulations {
            (0.03, 0.0, 0.0)
        } else {
            // Pure synths (e.g. Harmor): zero artificial jitter/delay — keep exact phase & punch!
            (0.0, 0.0, 0.0)
        };

        let semitones = if reg_one_shot {
            r_det as f64 * detune_cents / 100.0
        } else {
            (pitch as f64) - (reg_root_note as f64) + (r_det as f64 * detune_cents / 100.0)
        };
        let pitch_ratio = 2.0f64.powf(semitones / 12.0);
        let sr_ratio = reg_sample_rate as f64 / self.sample_rate as f64;
        let delay_samples = ((r_time * max_delay_ms * 0.001) * self.sample_rate) as u16;

        let v = &mut self.voices[v_idx];
        v.active = true;
        v.pitch = pitch;
        v.region_idx = region_idx;
        v.pos = 0.0;
        v.rate = pitch_ratio * sr_ratio;
        v.velocity = vel;
        v.human_gain = (1.0 + r_vel * vel_jitter).clamp(0.78, 1.15);
        v.delay_samples = delay_samples;
        // Smooth 3.5ms finger-attack ramp on acoustic/electric bass softens mechanical retrigger thump
        v.attack_env = if self.is_acoustic_bass { 0.0 } else { 1.0 };
        v.releasing = false;
        v.fast_choke = false;
        v.in_release_tail = false;
        v.tail_pos = 0.0;
        v.tail_xfade = 0.0;
        v.tail_gain = 1.0;
        v.env = 1.0;
    }

    pub fn note_off(&mut self, pitch: u8) {
        if !self.kit.is_drum_kit && self.has_articulations && pitch < 36 {
            self.held_keyswitches.retain(|&k| k != pitch);
            return;
        }
        let sr = self.sample_rate.max(1.0);
        for v in &mut self.voices {
            if v.active && !v.releasing && !v.in_release_tail && v.pitch == pitch {
                if let Some(r) = self.kit.regions.get(v.region_idx) {
                    if r.one_shot || (r.free_ring && !self.has_articulations && self.amp.is_none()) {
                        // One-shot drums & naturally decaying non-articulated synth plucks ring out completely!
                        // Articulated & DI-amped guitars (e.g. Odin III) always honor note_off!
                        continue;
                    }
                    if let Some(rel_off) = r.release_offset
                        && rel_off + 64 < r.frame_count
                    {
                        // Transition seamlessly into the plugin's REAL recorded post-note-off
                        // release + Reverb + Delay carryover tail.
                        let held_secs = (v.pos as f32) / sr;
                        let rms_win = 512usize;
                        let calc_rms = |start: usize, end: usize| -> f32 {
                            let s = start.min(r.frame_count);
                            let e = end.min(r.frame_count);
                            let n = e.saturating_sub(s).max(1);
                            let mut sq = 0.0f64;
                            for k in s..e {
                                let l = self.kit.left[r.frame_offset + k] as f64 * (1.0 / 32768.0);
                                let ri = self.kit.right[r.frame_offset + k] as f64 * (1.0 / 32768.0);
                                sq += l * l + ri * ri;
                            }
                            (sq / (2.0 * n as f64)).sqrt() as f32
                        };
                        let cur_end = (v.pos as usize).max(64).min(rel_off);
                        let cur_rms = calc_rms(cur_end.saturating_sub(rms_win), cur_end);
                        let cap_end_rms = calc_rms(rel_off.saturating_sub(rms_win), rel_off);
                        let tail_start_rms = calc_rms(rel_off, (rel_off + 1024).min(r.frame_count));

                        // Detect impulsive mechanical release transients (e.g. guitar fret/palm-stop
                        // thumps whose release sample is ALREADY louder than the decayed hold end!)
                        // vs continuous reverb/delay decay tails (e.g. synth bass or pad).
                        let is_impulsive_release =
                            self.has_articulations || tail_start_rms > cap_end_rms * 1.25;
                        let env_ratio = if is_impulsive_release {
                            let denom = tail_start_rms.max(cap_end_rms);
                            if denom > 0.005 {
                                (cur_rms / denom).clamp(0.45, 1.15)
                            } else {
                                1.0
                            }
                        } else if cap_end_rms > 0.005 {
                            (cur_rms / cap_end_rms).clamp(0.55, 3.8)
                        } else {
                            1.0
                        };
                        let cap_hold_secs = (rel_off as f32 / sr).max(0.25);
                        let reverb_buildup = if is_impulsive_release || env_ratio > 1.35 {
                            1.0
                        } else {
                            0.55 + 0.45 * (held_secs / cap_hold_secs).clamp(0.0, 1.0)
                        };
                        v.in_release_tail = true;
                        v.tail_pos = rel_off as f64;
                        v.tail_xfade = 0.0;
                        v.tail_gain = (env_ratio * reverb_buildup).clamp(0.45, 3.8);
                    } else {
                        v.releasing = true;
                    }
                }
            }
        }
    }

    pub fn panic(&mut self) {
        self.held_keyswitches.clear();
        for v in &mut self.voices {
            v.active = false;
        }
        if let Some(amp) = &mut self.amp {
            amp.reset();
        }
    }

    pub fn render_block(
        &mut self,
        out_l: &mut [f32],
        out_r: &mut [f32],
        gain_l: f32,
        gain_r: f32,
    ) {
        let frames = out_l.len().min(out_r.len());
        let sr = self.sample_rate.max(1.0);
        // Natural release: honor kit-measured release_secs (e.g. real Harmor note-off tails),
        // defaulting to 115ms for Odin III soaring guitars while 16ms fast_choke keeps bass/arps tight!
        let rel_secs = self.kit.release_secs.unwrap_or(0.115).clamp(0.025, 1.5);
        let rel_step = 1.0 / (rel_secs * sr);
        let choke_step = 1.0 / (0.016 * sr);
        let bass_att_step = 1.0 / (0.0035 * sr);
        let tail_xfade_step = 1.0 / (0.022 * sr); // 22ms smooth crossfade into real Harmor release tail
        let left_pcm = &self.kit.left;
        let right_pcm = &self.kit.right;
        let use_neural_amp = self.amp.is_some();
        if use_neural_amp {
            if self.amp_scratch_l.len() < frames {
                self.amp_scratch_l.resize(frames, 0.0);
                self.amp_scratch_r.resize(frames, 0.0);
            }
            self.amp_scratch_l[..frames].fill(0.0);
            self.amp_scratch_r[..frames].fill(0.0);
        }

        #[inline]
        fn read_interp(buf: &[i16], offset: usize, count: usize, pos: f64) -> f32 {
            let i = (pos as usize).min(count.saturating_sub(2));
            let frac = (pos - i as f64) as f32;
            let a = buf[offset + i] as f32 * (1.0 / 32768.0);
            let b = buf[offset + i + 1] as f32 * (1.0 / 32768.0);
            a + (b - a) * frac
        }

        for i in 0..frames {
            let mut sum_l = 0.0f32;
            let mut sum_r = 0.0f32;
            let mut tail_count = 0u32;
            let mut active_body_voices = 0u32;

            for v in &mut self.voices {
                if !v.active {
                    continue;
                }
                if v.in_release_tail {
                    tail_count += 1;
                } else if !v.releasing {
                    active_body_voices += 1;
                }
                if v.delay_samples > 0 {
                    v.delay_samples -= 1;
                    continue;
                }
                if v.attack_env < 1.0 {
                    v.attack_env = (v.attack_env + bass_att_step).min(1.0);
                }
                if v.releasing && (!v.in_release_tail || v.fast_choke) {
                    v.env -= if v.fast_choke { choke_step } else { rel_step };
                    if v.env <= 0.001 {
                        v.active = false;
                        continue;
                    }
                }
                let Some(reg) = self.kit.regions.get(v.region_idx) else {
                    v.active = false;
                    continue;
                };
                if reg.frame_count < 2 {
                    v.active = false;
                    continue;
                }

                let (l, r) = if v.in_release_tail {
                    if (v.tail_pos as usize) + 1 >= reg.frame_count {
                        v.active = false;
                        continue;
                    }
                    let tl = read_interp(left_pcm, reg.frame_offset, reg.frame_count, v.tail_pos)
                        * v.tail_gain;
                    let tr = read_interp(right_pcm, reg.frame_offset, reg.frame_count, v.tail_pos)
                        * v.tail_gain;
                    v.tail_pos += v.rate;

                    if v.tail_xfade < 1.0 {
                        let body_limit = reg.release_offset.unwrap_or(reg.frame_count);
                        let (bl, br) = if (v.pos as usize) + 1 < body_limit {
                            let bl = read_interp(left_pcm, reg.frame_offset, body_limit, v.pos);
                            let br = read_interp(right_pcm, reg.frame_offset, body_limit, v.pos);
                            v.pos += v.rate;
                            (bl, br)
                        } else {
                            (0.0, 0.0)
                        };
                        let t = v.tail_xfade;
                        v.tail_xfade = (v.tail_xfade + tail_xfade_step).min(1.0);
                        (bl * (1.0 - t) + tl * t, br * (1.0 - t) + tr * t)
                    } else {
                        (tl, tr)
                    }
                } else {
                    let body_limit = reg.release_offset.unwrap_or(reg.frame_count);
                    // Seamless equal-power crossfaded sustain loop for ultra-long held notes
                    let sample = if !v.releasing
                        && let (Some(ls), Some(le)) = (reg.loop_start, reg.loop_end)
                        && le > ls + 4096
                        && le <= body_limit
                    {
                        let xf = ((le - ls) / 6).min(2205) as f64;
                        let le_f = le as f64;
                        let ls_f = ls as f64;
                        if v.pos >= le_f {
                            let loop_period = le_f - (ls_f + xf);
                            if loop_period > 1.0 {
                                v.pos = ls_f + xf + ((v.pos - le_f) % loop_period);
                            }
                        }
                        let xfade_start = le_f - xf;
                        if v.pos >= xfade_start && xf > 1.0 {
                            let t = ((v.pos - xfade_start) / xf).clamp(0.0, 1.0) as f32;
                            let pos_b = ls_f + (v.pos - xfade_start);
                            let l1 = read_interp(left_pcm, reg.frame_offset, body_limit, v.pos);
                            let r1 = read_interp(right_pcm, reg.frame_offset, body_limit, v.pos);
                            let l2 = read_interp(left_pcm, reg.frame_offset, body_limit, pos_b);
                            let r2 = read_interp(right_pcm, reg.frame_offset, body_limit, pos_b);
                            (l1 * (1.0 - t) + l2 * t, r1 * (1.0 - t) + r2 * t)
                        } else {
                            (
                                read_interp(left_pcm, reg.frame_offset, body_limit, v.pos),
                                read_interp(right_pcm, reg.frame_offset, body_limit, v.pos),
                            )
                        }
                    } else {
                        if (v.pos as usize) + 1 >= body_limit {
                            v.active = false;
                            continue;
                        }
                        (
                            read_interp(left_pcm, reg.frame_offset, body_limit, v.pos),
                            read_interp(right_pcm, reg.frame_offset, body_limit, v.pos),
                        )
                    };
                    v.pos += v.rate;
                    sample
                };

                // Multi-velocity kits (Ample Bass P, ML Drums) keep expressive velocity response;
                // FL-native kits (Harmor, etc.) normalize against their exact capture velocity so
                // there is zero double-attenuation; single-velocity metal guitars stay saturated.
                let single_vel_layer = reg.lo_vel <= 0.01 && reg.hi_vel >= 0.99;
                let vel_scale = if let Some(rv) = self.kit.ref_velocity {
                    (v.velocity / rv.max(0.05)).clamp(0.05, 1.5)
                } else if self.is_mono_bass && !single_vel_layer {
                    // Multi-velocity bass layers already bake their captured velocity loudness into
                    // the PCM — apply only gentle micro-dynamics around each layer's center velocity
                    // so there is zero double-attenuation!
                    let layer_ref = (0.5 * (reg.lo_vel + reg.hi_vel)).clamp(0.35, 0.92);
                    (1.0 + 0.35 * (v.velocity - layer_ref)).clamp(0.70, 1.25)
                } else if self.is_mono_bass {
                    0.55 + 0.45 * v.velocity
                } else if single_vel_layer && !reg.one_shot {
                    0.88 + 0.12 * v.velocity
                } else {
                    0.45 + 0.55 * v.velocity
                };
                let dyn_gain = vel_scale * v.human_gain * v.attack_env * v.env;
                sum_l += l * dyn_gain;
                sum_r += r * dyn_gain;
            }

            if use_neural_amp {
                // Clean linear DI string sum -> fed directly into our real nonlinear pure-Rust
                // NeuralAmpProcessor below (authentic power-chord intermodulation & sag!)
                self.amp_scratch_l[i] = sum_l;
                self.amp_scratch_r[i] = sum_r;
                continue;
            }

            // Equal-power single-amp bus compression for legacy pre-amped articulated guitar kits
            if self.has_articulations && !self.kit.is_drum_kit && !self.is_mono_bass {
                let amp_target = if active_body_voices > 1 {
                    1.0 / (active_body_voices as f32).sqrt()
                } else {
                    1.0
                };
                self.amp_chord_gain += (amp_target - self.amp_chord_gain) * 0.0045;
                sum_l *= self.amp_chord_gain;
                sum_r *= self.amp_chord_gain;
                let lim = |x: f32| {
                    let ax = x.abs();
                    if ax <= 0.34 {
                        x
                    } else {
                        x.signum() * (0.34 + 0.24 * ((ax - 0.34) / 0.30).tanh())
                    }
                };
                sum_l = lim(sum_l);
                sum_r = lim(sum_r);
            } else if self.is_synth && tail_count > 20 {
                // Emulate Harmor's shared post-voice FX bus leveling when dense 16th-note arpeggios
                // stack 20+ long multi-second reverb tails simultaneously (e.g. Moonlight EP).
                let density_atten = 1.0 / (1.0 + 0.055 * (tail_count - 20) as f32).sqrt();
                sum_l *= density_atten;
                sum_r *= density_atten;
            }

            out_l[i] += sum_l * gain_l;
            out_r[i] += sum_r * gain_r;
        }

        if let Some(amp) = &mut self.amp {
            amp.process_stereo_in_place(
                &mut self.amp_scratch_l[..frames],
                &mut self.amp_scratch_r[..frames],
            );
            for i in 0..frames {
                out_l[i] += self.amp_scratch_l[i] * gain_l;
                out_r[i] += self.amp_scratch_r[i] * gain_r;
            }
        }
    }
}
