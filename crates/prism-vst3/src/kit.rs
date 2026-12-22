use crate::NativeVstPlugin;
use crate::amp_model::AmpModelParams;
use crate::host::{MidiNoteEvent, Vst3Plugin};
use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use std::path::Path;

const KIT_MAGIC: &[u8; 8] = b"PRMKIT01";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KitRegion {
    pub root_note: u8,
    pub lo_note: u8,
    pub hi_note: u8,
    pub lo_vel: f32,
    pub hi_vel: f32,
    pub one_shot: bool,
    /// Optional keyswitch MIDI pitch (e.g. Odin III 13/14/15/22/26) for articulated multisamples!
    #[serde(default)]
    pub articulation: Option<u8>,
    /// Round-robin take index (0, 1, 2, 3...) captured from the plugin's own round-robin / humanize engine!
    #[serde(default)]
    pub round_robin: u8,
    pub sample_rate: u32,
    /// Offset in stereo frames inside the PCM blob
    pub frame_offset: usize,
    pub frame_count: usize,
    /// Optional seamless sustain loop points (relative to `frame_offset`) for ultra-long held notes!
    #[serde(default)]
    pub loop_start: Option<usize>,
    #[serde(default)]
    pub loop_end: Option<usize>,
    /// Optional frame offset (relative to `frame_offset`) where the plugin's REAL recorded
    /// post-note-off release/reverb/delay tail begins. When `note_off` fires, `KitPlayer`
    /// crossfades into `release_offset..frame_count` instead of using a synthetic fade-out!
    #[serde(default)]
    pub release_offset: Option<usize>,
    /// When true (e.g. naturally decaying Harmor plucks/bells), `note_off` does not cut the
    /// voice short — the full recorded pluck + reverb/ring tail rings out naturally to silence.
    #[serde(default)]
    pub free_ring: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct KitManifest {
    name: String,
    source_plugin: String,
    is_drum_kit: bool,
    /// Optional natural release time in seconds (e.g. auto-measured from Harmor note-off tails).
    #[serde(default)]
    release_secs: Option<f32>,
    /// Optional reference capture velocity (0..1) so single-layer FL-native kits avoid double
    /// velocity attenuation when played back at the same note velocity!
    #[serde(default)]
    ref_velocity: Option<f32>,
    /// Optional pure-Rust nonlinear guitar amp + 512-tap Cabinet IR model (for clean DI kits!).
    #[serde(default)]
    amp_model: Option<AmpModelParams>,
    regions: Vec<KitRegion>,
}

/// Self-contained, zero-dependency cross-platform multisample instrument (`.prismkit`).
/// Plays identically on Windows & Linux with zero Wine, zero iLok, and tiny RAM.
#[derive(Debug, Clone)]
pub struct PrismKit {
    pub name: String,
    pub source_plugin: String,
    pub is_drum_kit: bool,
    pub release_secs: Option<f32>,
    pub ref_velocity: Option<f32>,
    pub amp_model: Option<AmpModelParams>,
    pub regions: Vec<KitRegion>,
    /// Contiguous stereo 16-bit PCM samples (deinterleaved — half the RAM of f32, identical 96dB SNR!)
    pub left: Vec<i16>,
    pub right: Vec<i16>,
}

impl PrismKit {
    pub fn save(&self, path: &Path) -> Result<()> {
        let manifest = KitManifest {
            name: self.name.clone(),
            source_plugin: self.source_plugin.clone(),
            is_drum_kit: self.is_drum_kit,
            release_secs: self.release_secs,
            ref_velocity: self.ref_velocity,
            amp_model: self.amp_model.clone(),
            regions: self.regions.clone(),
        };
        let json = serde_json::to_vec(&manifest)?;
        let total_frames = self.left.len().min(self.right.len());

        let mut out = Vec::with_capacity(12 + json.len() + total_frames * 4);
        out.extend_from_slice(KIT_MAGIC);
        out.extend_from_slice(&(json.len() as u32).to_le_bytes());
        out.extend_from_slice(&json);

        for i in 0..total_frames {
            out.extend_from_slice(&self.left[i].to_le_bytes());
            out.extend_from_slice(&self.right[i].to_le_bytes());
        }

        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, out)
            .with_context(|| format!("Failed to write .prismkit {}", path.display()))?;
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path)
            .with_context(|| format!("Failed to read .prismkit {}", path.display()))?;
        if bytes.len() < 12 || &bytes[0..8] != KIT_MAGIC {
            return Err(anyhow!("Invalid .prismkit file header"));
        }
        let json_len = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
        if 12 + json_len > bytes.len() {
            return Err(anyhow!("Corrupted .prismkit manifest length"));
        }
        let manifest: KitManifest = serde_json::from_slice(&bytes[12..12 + json_len])?;
        let pcm = &bytes[12 + json_len..];
        let total_frames = pcm.len() / 4;
        let mut left = Vec::with_capacity(total_frames);
        let mut right = Vec::with_capacity(total_frames);

        for chunk in pcm.chunks_exact(4) {
            left.push(i16::from_le_bytes([chunk[0], chunk[1]]));
            right.push(i16::from_le_bytes([chunk[2], chunk[3]]));
        }

        Ok(Self {
            name: manifest.name,
            source_plugin: manifest.source_plugin,
            is_drum_kit: manifest.is_drum_kit,
            release_secs: manifest.release_secs,
            ref_velocity: manifest.ref_velocity,
            amp_model: manifest.amp_model,
            regions: manifest.regions,
            left,
            right,
        })
    }

    /// Find the best matching multisample region for a given MIDI pitch & velocity.
    pub fn find_region(&self, pitch: u8, velocity: f32) -> Option<&KitRegion> {
        // Exact zone match first
        if let Some(r) = self.regions.iter().find(|r| {
            pitch >= r.lo_note
                && pitch <= r.hi_note
                && velocity >= r.lo_vel - 0.001
                && velocity <= r.hi_vel + 0.001
        }) {
            return Some(r);
        }
        // Fallback: closest pitch & velocity
        self.regions.iter().min_by_key(|r| {
            let dp = (pitch as i32 - r.root_note as i32).abs() * 100;
            let dv = ((velocity - (r.lo_vel + r.hi_vel) * 0.5).abs() * 50.0) as i32;
            dp + dv
        })
    }
}

#[derive(Debug, Clone)]
pub struct CaptureConfig {
    pub name: String,
    pub is_drum_kit: bool,
    /// Explicit MIDI notes to sample (for drums: e.g. 36..=71; for melodic: e.g. every 2-3 semitones)
    pub notes: Vec<u8>,
    /// Velocity layers (e.g. [0.60, 0.95])
    pub velocities: Vec<f32>,
    /// Hold duration in seconds per note
    pub hold_seconds: f32,
    /// Release/tail duration in seconds per note
    pub tail_seconds: f32,
    pub sample_rate: u32,
    /// Keyswitch articulations to capture (e.g., `[None, Some(14), Some(15), Some(22)]` for Odin III!)
    pub articulations: Vec<Option<u8>>,
    /// Number of consecutive round-robin takes to capture per (articulation, note, velocity)
    /// so repeated notes cycle through the plugin's real humanize / alternating-finger / down-up samples!
    pub round_robins: u8,
    /// Optional number of initial dummy triggers to discard per note before recording
    /// (e.g. `1` for Lead Guitar #2 so it captures Odin III's uncorrelated 2nd round-robin take
    /// instead of phase-cancelling against Lead Guitar #1's Take #0!).
    pub skip_initial_rr: u8,
    /// When true on melodic instruments, also record the plugin's REAL post-note-off release /
    /// fret-noise / palm-stop / reverb tail and store it at `release_offset`!
    pub capture_release_tail: bool,
    /// Optional reference capture velocity (`0..1`) stored on `PrismKit::ref_velocity` so
    /// single-velocity-layer kits avoid double velocity attenuation on playback.
    pub ref_velocity: Option<f32>,
}

impl CaptureConfig {
    pub fn drum_kit(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            is_drum_kit: true,
            notes: (35..=72).collect(),
            velocities: vec![0.58, 0.90],
            hold_seconds: 0.12,
            tail_seconds: 1.4,
            sample_rate: 44100,
            articulations: vec![None],
            round_robins: 5,
            skip_initial_rr: 0,
            capture_release_tail: false,
            ref_velocity: None,
        }
    }

    pub fn melodic(name: impl Into<String>, lo_note: u8, hi_note: u8, step: u8) -> Self {
        let mut notes = Vec::new();
        let mut n = lo_note;
        while n <= hi_note {
            notes.push(n);
            n = n.saturating_add(step.max(1));
        }
        if *notes.last().unwrap_or(&0) < hi_note {
            notes.push(hi_note);
        }
        Self {
            name: name.into(),
            is_drum_kit: false,
            notes,
            velocities: vec![0.62, 0.79, 0.94],
            hold_seconds: 3.2,
            tail_seconds: 1.5,
            sample_rate: 44100,
            articulations: vec![None],
            round_robins: 1,
            skip_initial_rr: 0,
            capture_release_tail: true,
            ref_velocity: None,
        }
    }

    /// Specialized high-fidelity Odin III metal guitar capture: full extended range (37..98,
    /// every 2 semitones for minimal formant/vibrato pitch shift) with full 3.2s unbroken sustain,
    /// momentary held keyswitch articulations, and real post-note-off release tails!
    pub fn odin_iii(name: impl Into<String>, keyswitches: Vec<u8>) -> Self {
        let mut notes = Vec::new();
        let mut n = 37u8;
        while n <= 98 {
            notes.push(n);
            n += 2;
        }
        if *notes.last().unwrap_or(&0) < 98 {
            notes.push(98);
        }
        let mut arts = vec![None];
        for ks in keyswitches {
            if !arts.contains(&Some(ks)) {
                arts.push(Some(ks));
            }
        }
        Self {
            name: name.into(),
            is_drum_kit: false,
            notes,
            velocities: vec![0.82],
            hold_seconds: 3.2,
            tail_seconds: 1.4,
            sample_rate: 44100,
            articulations: arts,
            round_robins: 1,
            skip_initial_rr: 0,
            capture_release_tail: true,
            ref_velocity: None,
        }
    }
}

fn find_upward_zero_crossing(buf: &[f32], target: usize, radius: usize) -> usize {
    let lo = target.saturating_sub(radius).max(1);
    let hi = (target + radius).min(buf.len().saturating_sub(1));
    let mut best = target;
    let mut best_dist = usize::MAX;
    for i in lo..hi {
        if buf[i - 1] <= 0.0 && buf[i] > 0.0 {
            let d = i.abs_diff(target);
            if d < best_dist {
                best_dist = d;
                best = i;
            }
        }
    }
    best
}

pub(crate) fn detect_sustain_loop(left: &[f32], right: &[f32], sr: u32) -> (Option<usize>, Option<usize>) {
    let min_frames = (sr as usize) * 2;
    if left.len() < min_frames || right.len() < min_frames {
        return (None, None);
    }
    // Check if the note is still actively ringing near the end (not a short palm mute)
    let check_len = (sr as usize / 4).min(left.len());
    let start_chk = left.len() - check_len;
    let mut sum_sq = 0.0f64;
    for i in start_chk..left.len() {
        let l = left[i] as f64;
        let r = right[i] as f64;
        sum_sq += l * l + r * r;
    }
    let tail_rms = (sum_sq / (2.0 * check_len as f64)).sqrt() as f32;
    if tail_rms < 0.015 {
        return (None, None);
    }

    // Place sustain loop well after pick attack + 446ms vibrato attack, spanning ~1.40s (~7 vibrato cycles @ 5Hz)
    let raw_start = ((sr as f32) * 1.45) as usize;
    let raw_end = (left.len().saturating_sub((sr as usize) / 16))
        .min(raw_start + ((sr as f32) * 1.40) as usize);
    if raw_end <= raw_start + (sr as usize / 2) {
        return (None, None);
    }
    let ls = find_upward_zero_crossing(left, raw_start, 1024);
    let le = find_upward_zero_crossing(left, raw_end, 1024);
    if le > ls + 8192 && le < left.len() {
        (Some(ls), Some(le))
    } else {
        (None, None)
    }
}

/// Offline Auto-Sampler for any native plugin (VST3 `.vst3` OR VST2 `.dll`/`.so`) -> `.prismkit`!
pub fn capture_native_plugin_to_prismkit(
    plugin: &mut NativeVstPlugin,
    cfg: &CaptureConfig,
) -> Result<PrismKit> {
    let pname = plugin.name().to_string();
    capture_with_fn(&pname, cfg, |evs, l, r| plugin.process(evs, l, r))
}

/// Offline Auto-Sampler: drives a live VST3 plugin across articulations × pitches × velocities,
/// holding keyswitches momentarily during capture, keeping full unbroken sustain for melodic notes,
/// trimming silence on muted articulations, and packing a cross-platform `.prismkit`!
pub fn capture_vst3_to_prismkit(plugin: &mut Vst3Plugin, cfg: &CaptureConfig) -> Result<PrismKit> {
    let pname = plugin.name().to_string();
    capture_with_fn(&pname, cfg, |evs, l, r| plugin.process(evs, l, r))
}

fn capture_with_fn<F>(plugin_name: &str, cfg: &CaptureConfig, mut process_fn: F) -> Result<PrismKit>
where
    F: FnMut(&[MidiNoteEvent], &mut [f32], &mut [f32]),
{
    let sr = cfg.sample_rate;
    let block_size = 512usize;
    let hold_frames = (cfg.hold_seconds * sr as f32) as usize;
    let tail_frames = if cfg.is_drum_kit {
        (cfg.tail_seconds * sr as f32) as usize
    } else {
        // For melodic instruments, NEVER bake note_off into the stored sample — KitPlayer handles
        // real-time note_off release so long notes keep 100% of their amp/vibrato effects!
        0
    };
    let total_note_frames = hold_frames + tail_frames;
    let _ = total_note_frames;

    let mut kit = PrismKit {
        name: cfg.name.clone(),
        source_plugin: plugin_name.to_string(),
        is_drum_kit: cfg.is_drum_kit,
        release_secs: None,
        ref_velocity: cfg.ref_velocity,
        amp_model: None,
        regions: Vec::new(),
        left: Vec::new(),
        right: Vec::new(),
    };

    let mut blk_l = vec![0.0f32; block_size];
    let mut blk_r = vec![0.0f32; block_size];

    // Warm up plugin for a few blocks
    for _ in 0..8 {
        blk_l.fill(0.0);
        blk_r.fill(0.0);
        process_fn(&[], &mut blk_l, &mut blk_r);
    }

    let articulations = if cfg.articulations.is_empty() {
        vec![None]
    } else {
        cfg.articulations.clone()
    };

    let vel_count = cfg.velocities.len().max(1);
    let min_early_stop_frames = (sr as f32 * 0.40) as usize;

    for art in articulations {
        // Smart hold duration per articulation: keep full 3.2s unbroken sustain for default/lead
        // sustains & harmonics, and trim short sweep/legato articulations (KS 13/14) to 1.4s so
        // every-semitone kits stay compact and fast to capture!
        let art_hold_frames = if cfg.is_drum_kit {
            hold_frames
        } else {
            match art {
                Some(13) | Some(14) => ((sr as f32 * 1.4) as usize).min(hold_frames),
                Some(22) | Some(26) => ((sr as f32 * 2.4) as usize).min(hold_frames),
                _ => hold_frames,
            }
        };
        let art_total_frames = art_hold_frames + tail_frames;

        let mut active_notes_sampled: Vec<u8> = Vec::new();
        struct RawVstCapture {
            note: u8,
            vi: usize,
            rr: u8,
            left: Vec<f32>,
            right: Vec<f32>,
            loop_start: Option<usize>,
            loop_end: Option<usize>,
            release_offset: Option<usize>,
            free_ring: bool,
        }
        let mut raw_captures: Vec<RawVstCapture> = Vec::new();
        let rr_count = cfg.round_robins.max(1);
        let max_rel_tail_frames = ((cfg.tail_seconds.clamp(0.4, 3.0)) * sr as f32) as usize;

        for &note in &cfg.notes {
            let mut note_produced_audio = false;
            for (vi, &vel) in cfg.velocities.iter().enumerate() {
                // Advance the plugin's internal round-robin counter when requested (e.g., Lead #2
                // skips Take #0 so it captures a genuinely uncorrelated guitar take vs. Lead #1!)
                for _ in 0..cfg.skip_initial_rr {
                    let mut dummy_on = Vec::new();
                    if let Some(ks) = art {
                        dummy_on.push(MidiNoteEvent::note_on(0, ks, 1.0));
                    }
                    dummy_on.push(MidiNoteEvent::note_on(0, note, vel));
                    blk_l.fill(0.0);
                    blk_r.fill(0.0);
                    process_fn(&dummy_on, &mut blk_l, &mut blk_r);
                    let mut dummy_off = vec![MidiNoteEvent::note_off(0, note)];
                    if let Some(ks) = art {
                        dummy_off.push(MidiNoteEvent::note_off(0, ks));
                    }
                    process_fn(&dummy_off, &mut blk_l, &mut blk_r);
                    for _ in 0..10 {
                        blk_l.fill(0.0);
                        blk_r.fill(0.0);
                        process_fn(&[], &mut blk_l, &mut blk_r);
                    }
                }
                for rr in 0..rr_count {
                    let mut cap_l = Vec::with_capacity(art_total_frames);
                    let mut cap_r = Vec::with_capacity(art_total_frames);

                    let mut frame = 0usize;
                    let mut sent_on = false;
                    let mut sent_off = false;
                    let mut silent_blocks = 0u32;

                    while frame < art_total_frames {
                        let n = (art_total_frames - frame).min(block_size);
                        let mut evs = Vec::new();
                        if !sent_on {
                            // Hold momentary keyswitch right before/with note_on (critical for Odin III!)
                            if let Some(ks) = art {
                                evs.push(MidiNoteEvent::note_on(0, ks, 1.0));
                            }
                            evs.push(MidiNoteEvent::note_on(0, note, vel));
                            sent_on = true;
                        }
                        if cfg.is_drum_kit && !sent_off && frame + n >= hold_frames {
                            let off_pos = hold_frames.saturating_sub(frame) as i32;
                            evs.push(MidiNoteEvent::note_off(off_pos, note));
                            sent_off = true;
                        }

                        blk_l[..n].fill(0.0);
                        blk_r[..n].fill(0.0);
                        process_fn(&evs, &mut blk_l[..n], &mut blk_r[..n]);
                        cap_l.extend_from_slice(&blk_l[..n]);
                        cap_r.extend_from_slice(&blk_r[..n]);
                        frame += n;

                        // Early-stop for fast-decaying palm-mute/chug articulations once fully silent
                        if !cfg.is_drum_kit && frame >= min_early_stop_frames {
                            let blk_peak = blk_l[..n]
                                .iter()
                                .chain(blk_r[..n].iter())
                                .fold(0.0f32, |m, &s| m.max(s.abs()));
                            if blk_peak < 0.0008 {
                                silent_blocks += 1;
                                if silent_blocks >= 8 {
                                    break;
                                }
                            } else {
                                silent_blocks = 0;
                            }
                        }
                    }

                    // Release note + momentary keyswitch AFTER body capture
                    let mut rel_evs = Vec::new();
                    if !sent_off {
                        rel_evs.push(MidiNoteEvent::note_off(0, note));
                    }
                    if let Some(ks) = art {
                        rel_evs.push(MidiNoteEvent::note_off(0, ks));
                    }

                    let peak = cap_l
                        .iter()
                        .chain(cap_r.iter())
                        .fold(0.0f32, |m, &s| m.max(s.abs()));

                    // Record REAL post-note-off release / fret-noise / palm-stop / reverb tail
                    // for melodic VST3/VST2 plugins (matching our Harmor two-stage tail engine!)
                    let mut tail_l = Vec::new();
                    let mut tail_r = Vec::new();
                    if !cfg.is_drum_kit && cfg.capture_release_tail && peak >= 0.002 {
                        let mut rel_sent = false;
                        let mut rel_frames = 0usize;
                        let mut rel_silent = 0u32;
                        while rel_frames < max_rel_tail_frames {
                            blk_l.fill(0.0);
                            blk_r.fill(0.0);
                            if !rel_sent {
                                process_fn(&rel_evs, &mut blk_l, &mut blk_r);
                                rel_sent = true;
                            } else {
                                process_fn(&[], &mut blk_l, &mut blk_r);
                            }
                            tail_l.extend_from_slice(&blk_l);
                            tail_r.extend_from_slice(&blk_r);
                            rel_frames += block_size;
                            let bpk = blk_l
                                .iter()
                                .chain(blk_r.iter())
                                .fold(0.0f32, |m, &s| m.max(s.abs()));
                            if bpk < 0.0006 {
                                rel_silent += 1;
                                if rel_silent >= 6 {
                                    break;
                                }
                            } else {
                                rel_silent = 0;
                            }
                        }
                        for _ in 0..4 {
                            blk_l.fill(0.0);
                            blk_r.fill(0.0);
                            process_fn(&[], &mut blk_l, &mut blk_r);
                        }
                    } else {
                        blk_l.fill(0.0);
                        blk_r.fill(0.0);
                        process_fn(&rel_evs, &mut blk_l, &mut blk_r);
                        for _ in 0..10 {
                            blk_l.fill(0.0);
                            blk_r.fill(0.0);
                            process_fn(&[], &mut blk_l, &mut blk_r);
                        }
                    }

                    if peak < 0.002 {
                        if rr == 0 {
                            break;
                        }
                        continue;
                    }
                    note_produced_audio = true;

                    let (loop_start, loop_end, release_offset, free_ring) = if cfg.is_drum_kit {
                        let mut end_idx = cap_l.len();
                        while end_idx > 256
                            && cap_l[end_idx - 1].abs() < 0.0008
                            && cap_r[end_idx - 1].abs() < 0.0008
                        {
                            end_idx -= 1;
                        }
                        cap_l.truncate(end_idx);
                        cap_r.truncate(end_idx);
                        (None, None, None, false)
                    } else {
                        let (ls, le) = detect_sustain_loop(&cap_l, &cap_r, sr);
                        let tail_chk = (sr as usize / 6).min(cap_l.len());
                        let mut end_sq = 0.0f64;
                        for k in cap_l.len().saturating_sub(tail_chk)..cap_l.len() {
                            end_sq += (cap_l[k] as f64).powi(2) + (cap_r[k] as f64).powi(2);
                        }
                        let hold_end_rms = (end_sq / (2.0 * tail_chk.max(1) as f64)).sqrt() as f32;
                        let is_free_ring = cfg.articulations.len() <= 1
                            && ls.is_none()
                            && hold_end_rms < (peak * 0.08).max(0.010);

                        if is_free_ring {
                            let mut end_idx = cap_l.len();
                            while end_idx > 256
                                && cap_l[end_idx - 1].abs() < 0.0006
                                && cap_r[end_idx - 1].abs() < 0.0006
                            {
                                end_idx -= 1;
                            }
                            cap_l.truncate(end_idx);
                            cap_r.truncate(end_idx);
                            (None, None, None, true)
                        } else if !tail_l.is_empty() {
                            let thr = (peak * 0.0008).max(0.0004);
                            let mut t_len = tail_l.len();
                            let min_t = (sr as usize / 8).min(t_len);
                            while t_len > min_t
                                && tail_l[t_len - 1].abs() < thr
                                && tail_r[t_len - 1].abs() < thr
                            {
                                t_len -= 1;
                            }
                            t_len = (t_len + (sr as usize / 25)).min(tail_l.len());
                            let rel_off = if t_len > 256 {
                                let off = cap_l.len();
                                cap_l.extend_from_slice(&tail_l[..t_len]);
                                cap_r.extend_from_slice(&tail_r[..t_len]);
                                let fade_n = (sr as usize / 80).min(t_len);
                                let tot = cap_l.len();
                                for k in 0..fade_n {
                                    let g = 1.0 - (k as f32 / fade_n as f32);
                                    cap_l[tot - fade_n + k] *= g;
                                    cap_r[tot - fade_n + k] *= g;
                                }
                                Some(off)
                            } else {
                                None
                            };
                            (ls, le, rel_off, false)
                        } else {
                            let mut end_idx = cap_l.len();
                            while end_idx > 256
                                && cap_l[end_idx - 1].abs() < 0.0008
                                && cap_r[end_idx - 1].abs() < 0.0008
                            {
                                end_idx -= 1;
                            }
                            cap_l.truncate(end_idx);
                            cap_r.truncate(end_idx);
                            (ls, le, None, false)
                        }
                    };

                    raw_captures.push(RawVstCapture {
                        note,
                        vi,
                        rr,
                        left: cap_l,
                        right: cap_r,
                        loop_start,
                        loop_end,
                        release_offset,
                        free_ring,
                    });
                }
            }
            if note_produced_audio {
                active_notes_sampled.push(note);
            }
        }

        for rc in raw_captures {
            let note = rc.note;
            let vi = rc.vi;
            let rr = rc.rr;
            let cap_l = rc.left;
            let cap_r = rc.right;
            let (lo_note, hi_note) = if cfg.is_drum_kit {
                (note, note)
            } else {
                let pos = active_notes_sampled
                    .iter()
                    .position(|&x| x == note)
                    .unwrap_or(0);
                let lo = if pos == 0 {
                    note
                } else {
                    let prev = active_notes_sampled[pos - 1];
                    prev + (note - prev) / 2 + 1
                };
                let hi = if pos + 1 >= active_notes_sampled.len() {
                    note.saturating_add(2).min(127)
                } else {
                    let next = active_notes_sampled[pos + 1];
                    note + (next - note) / 2
                };
                (lo, hi)
            };

            let lo_vel = if vi == 0 {
                0.0
            } else {
                (cfg.velocities[vi - 1] + cfg.velocities[vi]) * 0.5
            };
            let hi_vel = if vi + 1 >= vel_count {
                1.0
            } else {
                (cfg.velocities[vi] + cfg.velocities[vi + 1]) * 0.5
            };

            let frame_offset = kit.left.len();
            let frame_count = cap_l.len();
            kit.left
                .extend(cap_l.iter().map(|&s| (s.clamp(-1.0, 1.0) * 32767.0) as i16));
            kit.right
                .extend(cap_r.iter().map(|&s| (s.clamp(-1.0, 1.0) * 32767.0) as i16));

            kit.regions.push(KitRegion {
                root_note: note,
                lo_note,
                hi_note,
                lo_vel,
                hi_vel,
                one_shot: cfg.is_drum_kit,
                articulation: art,
                round_robin: rr,
                sample_rate: sr,
                frame_offset,
                frame_count,
                loop_start: rc.loop_start,
                loop_end: rc.loop_end,
                release_offset: rc.release_offset,
                free_ring: rc.free_ring,
            });
        }
    }

    Ok(kit)
}
