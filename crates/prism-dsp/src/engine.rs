use crate::sampler::{LoadedSample, SamplerInstrument, load_sample_file};
use crate::synth::PrismSynth;
use crate::track_fx::TrackFxProcessor;
use crate::vst_track::{VstBackendInstance, VstTrackProcessor, build_vst_backend};
use anyhow::{Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use prism_core::{BuiltinDrum, InstrumentKind, Project, SamplerParams};
use rtrb::{Consumer, Producer, RingBuffer};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// Lock-free commands sent from the UI thread to the real-time audio thread.
pub enum AudioCommand {
    UpdateProject(Box<Project>),
    SetPlaying(bool),
    SeekBeat(f64),
    StopAndRewind,
    PreviewNoteOn { track_id: u64, pitch: u8, velocity: f32 },
    PreviewNoteOff { track_id: u64, pitch: u8 },
    /// Instant FL-style Browser auditioning for one-shot WAV/OGG/MP3 files or built-in drum synth voices!
    PreviewOneShot { sample: Option<Arc<LoadedSample>>, drum: BuiltinDrum },
    SetLoadedSample { track_id: u64, sample: Option<Arc<LoadedSample>> },
    SetVstBackend { track_id: u64, backend: Box<VstBackendInstance> },
}

enum TrackDsp {
    Synth(PrismSynth),
    Sampler(SamplerInstrument),
    Vst(VstTrackProcessor),
}

struct TrackRuntime {
    dsp: TrackDsp,
    fx: TrackFxProcessor,
    active_seq_notes: Vec<(u8, f64)>, // (pitch, end_beat)
}

pub const MAX_METER_TRACKS: usize = 32;

/// Deterministic stereo audio renderer shared between real-time `cpal` playback and offline export.
pub struct RenderCore {
    pub sample_rate: f32,
    pub project: Project,
    pub playing: bool,
    pub playhead_beat: f64,
    runtimes: HashMap<u64, TrackRuntime>,
    sample_cache: HashMap<String, Arc<LoadedSample>>,
    preview_sampler: SamplerInstrument,
    preview_params: SamplerParams,
    pub master_peak_l: f32,
    pub master_peak_r: f32,
    pub track_peaks_l: [f32; MAX_METER_TRACKS],
    pub track_peaks_r: [f32; MAX_METER_TRACKS],
}

impl RenderCore {
    pub fn new(sample_rate: f32, project: Project) -> Self {
        let mut core = Self {
            sample_rate,
            project,
            playing: false,
            playhead_beat: 0.0,
            runtimes: HashMap::new(),
            sample_cache: HashMap::new(),
            preview_sampler: SamplerInstrument::new(sample_rate),
            preview_params: SamplerParams::drum(BuiltinDrum::Kick, None),
            master_peak_l: 0.0,
            master_peak_r: 0.0,
            track_peaks_l: [0.0; MAX_METER_TRACKS],
            track_peaks_r: [0.0; MAX_METER_TRACKS],
        };
        core.sync_track_runtimes(true);
        core
    }

    pub fn preload_samples_from_disk(&mut self) {
        let paths: Vec<String> = self
            .project
            .tracks
            .iter()
            .filter_map(|t| match &t.instrument {
                InstrumentKind::Sampler(s) => s.sample_path.clone(),
                _ => None,
            })
            .collect();
        for p in paths {
            if !self.sample_cache.contains_key(&p) {
                if let Ok(loaded) = load_sample_file(Path::new(&p)) {
                    self.sample_cache.insert(p, loaded);
                }
            }
        }
        self.sync_track_runtimes(true);
    }

    pub fn sync_track_runtimes(&mut self, allow_cache_attach: bool) {
        let valid_ids: Vec<u64> = self.project.tracks.iter().map(|t| t.id).collect();
        self.runtimes.retain(|id, _| valid_ids.contains(id));

        for track in &self.project.tracks {
            let needs_replace = match self.runtimes.get(&track.id) {
                None => true,
                Some(rt) => !matches!(
                    (&track.instrument, &rt.dsp),
                    (InstrumentKind::PrismSynth(_), TrackDsp::Synth(_))
                        | (InstrumentKind::Sampler(_), TrackDsp::Sampler(_))
                        | (InstrumentKind::VstPlugin(_), TrackDsp::Vst(_))
                ),
            };
            if needs_replace {
                let dsp = match &track.instrument {
                    InstrumentKind::PrismSynth(_) => {
                        TrackDsp::Synth(PrismSynth::new(self.sample_rate))
                    }
                    InstrumentKind::Sampler(_) => {
                        TrackDsp::Sampler(SamplerInstrument::new(self.sample_rate))
                    }
                    InstrumentKind::VstPlugin(_) => TrackDsp::Vst(VstTrackProcessor::empty()),
                };
                self.runtimes.insert(
                    track.id,
                    TrackRuntime {
                        dsp,
                        fx: TrackFxProcessor::new(self.sample_rate),
                        active_seq_notes: Vec::with_capacity(16),
                    },
                );
            }

            if allow_cache_attach {
                if let (InstrumentKind::Sampler(sp), Some(rt)) =
                    (&track.instrument, self.runtimes.get_mut(&track.id))
                {
                    if let TrackDsp::Sampler(sampler) = &mut rt.dsp {
                        if let Some(path) = &sp.sample_path {
                            if sampler.loaded_path() != Some(path.as_str()) {
                                if let Some(cached) = self.sample_cache.get(path) {
                                    sampler.set_sample(Some(Arc::clone(cached)));
                                }
                            }
                        } else if sampler.loaded_path().is_some() {
                            sampler.set_sample(None);
                        }
                    }
                }
            }
        }
    }

    pub fn set_track_sample(&mut self, track_id: u64, sample: Option<Arc<LoadedSample>>) {
        if let Some(s) = &sample {
            self.sample_cache.insert(s.path.clone(), Arc::clone(s));
        }
        if let Some(rt) = self.runtimes.get_mut(&track_id) {
            if let TrackDsp::Sampler(sampler) = &mut rt.dsp {
                sampler.set_sample(sample);
            }
        }
    }

    pub fn set_track_vst_backend(&mut self, track_id: u64, backend: VstBackendInstance) {
        if let Some(rt) = self.runtimes.get_mut(&track_id)
            && let TrackDsp::Vst(vst) = &mut rt.dsp
        {
            vst.set_backend(backend);
        }
    }

    /// Synchronously load VST backends for all `VstPlugin` tracks (used by offline export & tests).
    pub fn preload_vst_backends_blocking(&mut self) {
        let global_mode = self.project.global_vst_mode;
        let specs: Vec<(u64, prism_core::VstPluginParams)> = self
            .project
            .tracks
            .iter()
            .filter_map(|t| match &t.instrument {
                InstrumentKind::VstPlugin(v) => Some((t.id, v.clone())),
                _ => None,
            })
            .collect();

        for (tid, vp) in specs {
            let eff = global_mode.resolve(vp.mode);
            if let Ok(backend) = build_vst_backend(&vp, eff, self.sample_rate) {
                self.set_track_vst_backend(tid, backend);
            }
        }
    }

    pub fn preview_note_on(&mut self, track_id: u64, pitch: u8, velocity: f32) {
        if let (Some(track), Some(rt)) = (
            self.project.tracks.iter().find(|t| t.id == track_id),
            self.runtimes.get_mut(&track_id),
        ) {
            match (&track.instrument, &mut rt.dsp) {
                (InstrumentKind::PrismSynth(p), TrackDsp::Synth(s)) => {
                    s.note_on(pitch, velocity, p);
                }
                (InstrumentKind::Sampler(p), TrackDsp::Sampler(s)) => {
                    s.note_on(pitch, velocity, p);
                }
                (InstrumentKind::VstPlugin(_), TrackDsp::Vst(v)) => {
                    v.note_on(pitch, velocity);
                }
                _ => {}
            }
        }
    }

    pub fn preview_one_shot(&mut self, sample: Option<Arc<LoadedSample>>, drum: BuiltinDrum) {
        self.preview_sampler.panic();
        self.preview_sampler.set_sample(sample);
        self.preview_params.builtin_drum = drum;
        self.preview_params.one_shot = true;
        self.preview_params.pitch_offset = 0.0;
        self.preview_sampler.note_on(60, 0.92, &self.preview_params);
    }

    pub fn preview_note_off(&mut self, track_id: u64, pitch: u8) {
        if let (Some(track), Some(rt)) = (
            self.project.tracks.iter().find(|t| t.id == track_id),
            self.runtimes.get_mut(&track_id),
        ) {
            match (&track.instrument, &mut rt.dsp) {
                (InstrumentKind::PrismSynth(_), TrackDsp::Synth(s)) => s.note_off(pitch),
                (InstrumentKind::Sampler(p), TrackDsp::Sampler(s)) => s.note_off(pitch, p),
                (InstrumentKind::VstPlugin(_), TrackDsp::Vst(v)) => v.note_off(pitch),
                _ => {}
            }
        }
    }

    pub fn release_all_sequencer_notes(&mut self) {
        for track in &self.project.tracks {
            if let Some(rt) = self.runtimes.get_mut(&track.id) {
                for (pitch, _) in rt.active_seq_notes.drain(..) {
                    match (&track.instrument, &mut rt.dsp) {
                        (InstrumentKind::PrismSynth(_), TrackDsp::Synth(s)) => s.note_off(pitch),
                        (InstrumentKind::Sampler(p), TrackDsp::Sampler(s)) => s.note_off(pitch, p),
                        (InstrumentKind::VstPlugin(_), TrackDsp::Vst(v)) => v.note_off(pitch),
                        _ => {}
                    }
                }
            }
        }
    }

    pub fn panic(&mut self) {
        for rt in self.runtimes.values_mut() {
            rt.active_seq_notes.clear();
            rt.fx.reset();
            match &mut rt.dsp {
                TrackDsp::Synth(s) => s.panic(),
                TrackDsp::Sampler(s) => s.panic(),
                TrackDsp::Vst(v) => v.panic(),
            }
        }
    }

    /// Process `frames` stereo samples (in sub-blocks for tight MIDI timing) WITHOUT master bus
    /// scaling/limiting — used by parallel multi-track offline export to sum dry stems accurately!
    pub(crate) fn process_stereo_unmastered(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
        let total_frames = out_l.len();
        out_l.fill(0.0);
        out_r.fill(0.0);

        let has_pipelined_vst = self
            .runtimes
            .values()
            .any(|rt| matches!(&rt.dsp, TrackDsp::Vst(v) if v.is_pipelined()));
        let sub_block = if has_pipelined_vst { 256usize } else { 64usize };
        let mut offset = 0;
        let any_solo = self.project.tracks.iter().any(|t| t.solo);
        let beats_per_sample = (self.project.bpm / 60.0) / self.sample_rate as f64;

        while offset < total_frames {
            let n = (total_frames - offset).min(sub_block);
            let beat_start = self.playhead_beat;
            let mut beat_end = beat_start + n as f64 * beats_per_sample;
            let mut wrapped = false;

            if self.playing {
                if self.project.loop_enabled
                    && self.project.loop_end_beat > self.project.loop_start_beat + 0.25
                    && beat_start < self.project.loop_end_beat
                    && beat_end >= self.project.loop_end_beat
                {
                    beat_end = self.project.loop_end_beat;
                    wrapped = true;
                }

                // Trigger/release sequencer notes for [beat_start, beat_end)
                for track in &self.project.tracks {
                    let audible = if any_solo { track.solo } else { !track.mute };
                    if let Some(rt) = self.runtimes.get_mut(&track.id) {
                        // Release ended notes (with sample-accurate offset for VSTs!)
                        let mut i = 0;
                        while i < rt.active_seq_notes.len() {
                            if rt.active_seq_notes[i].1 <= beat_end {
                                let (pitch, end_beat) = rt.active_seq_notes.swap_remove(i);
                                let soff = (((end_beat - beat_start) / beats_per_sample).round()
                                    as i32)
                                    .clamp(0, (n as i32) - 1);
                                match (&track.instrument, &mut rt.dsp) {
                                    (InstrumentKind::PrismSynth(_), TrackDsp::Synth(s)) => {
                                        s.note_off(pitch)
                                    }
                                    (InstrumentKind::Sampler(p), TrackDsp::Sampler(s)) => {
                                        s.note_off(pitch, p)
                                    }
                                    (InstrumentKind::VstPlugin(_), TrackDsp::Vst(v)) => {
                                        v.note_off_at(soff, pitch)
                                    }
                                    _ => {}
                                }
                            } else {
                                i += 1;
                            }
                        }

                        if audible {
                            // Two zero-alloc passes: fire keyswitches (pitch < 36) BEFORE playable
                            // notes on the same beat so momentary articulations (e.g. Odin III KS 29/32)
                            // apply immediately to the note starting at the exact same beat!
                            for keyswitch_pass in [true, false] {
                                for clip in &track.clips {
                                    let clip_end = clip.start_beat + clip.length_beats;
                                    if clip_end <= beat_start || clip.start_beat >= beat_end {
                                        continue;
                                    }
                                    if let Some(pat) = self.project.pattern(clip.pattern_id) {
                                        let pat_len = pat.length_beats.max(0.25);
                                        let mut rep_offset = 0.0;
                                        while rep_offset < clip.length_beats - 1e-6 {
                                            for note in &pat.notes {
                                                let is_ks = note.pitch < 36;
                                                if is_ks != keyswitch_pass {
                                                    continue;
                                                }
                                                let rel_start = rep_offset + note.start_beat;
                                                if rel_start >= clip.length_beats - 1e-6 {
                                                    continue;
                                                }
                                                let abs_start = clip.start_beat + rel_start;
                                                if abs_start >= beat_start && abs_start < beat_end {
                                                    let dur = note
                                                        .duration_beats
                                                        .min(clip.length_beats - rel_start)
                                                        .max(0.02);
                                                    let abs_end = abs_start + dur;
                                                    let soff = (((abs_start - beat_start)
                                                        / beats_per_sample)
                                                        .round()
                                                        as i32)
                                                        .clamp(0, (n as i32) - 1);
                                                    match (&track.instrument, &mut rt.dsp) {
                                                        (
                                                            InstrumentKind::PrismSynth(p),
                                                            TrackDsp::Synth(s),
                                                        ) => {
                                                            s.note_on(note.pitch, note.velocity, p);
                                                        }
                                                        (
                                                            InstrumentKind::Sampler(p),
                                                            TrackDsp::Sampler(s),
                                                        ) => {
                                                            s.note_on(note.pitch, note.velocity, p);
                                                        }
                                                        (
                                                            InstrumentKind::VstPlugin(_),
                                                            TrackDsp::Vst(v),
                                                        ) => {
                                                            v.note_on_at(
                                                                soff,
                                                                note.pitch,
                                                                note.velocity,
                                                            );
                                                        }
                                                        _ => {}
                                                    }
                                                    rt.active_seq_notes.push((note.pitch, abs_end));
                                                }
                                            }
                                            rep_offset += pat_len;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                if wrapped {
                    self.release_all_sequencer_notes();
                    self.playhead_beat = self.project.loop_start_beat;
                } else {
                    self.playhead_beat = beat_end;
                }
            }

            // Decay per-track peak meters smoothly each block
            for pk in &mut self.track_peaks_l {
                *pk *= 0.96;
            }
            for pk in &mut self.track_peaks_r {
                *pk *= 0.96;
            }

            // Phase 1 (pipelined parallel Proton VST dispatch): kick off ALL Proton VST tracks
            // simultaneously so they render in parallel across CPU cores before we collect them!
            if has_pipelined_vst {
                for track in &self.project.tracks {
                    if let Some(rt) = self.runtimes.get_mut(&track.id)
                        && let TrackDsp::Vst(v) = &mut rt.dsp
                        && v.is_pipelined()
                    {
                        v.set_transport(
                            self.project.bpm,
                            self.project.time_sig_num,
                            self.project.time_sig_den,
                        );
                        v.begin_render_block(n);
                    }
                }
            }

            // Render every track into stack sub-block so we get accurate per-track L/R peak meters
            let slice_l = &mut out_l[offset..offset + n];
            let slice_r = &mut out_r[offset..offset + n];
            let mut trk_l = [0.0f32; 256];
            let mut trk_r = [0.0f32; 256];

            for (ti, track) in self.project.tracks.iter().enumerate() {
                let audible = if any_solo { track.solo } else { !track.mute };
                let vol = if audible { track.volume } else { 0.0 };
                let angle = (track.pan.clamp(-1.0, 1.0) + 1.0) * 0.25 * std::f32::consts::PI;
                let gain_l = vol * angle.cos() * std::f32::consts::SQRT_2;
                let gain_r = vol * angle.sin() * std::f32::consts::SQRT_2;

                trk_l[..n].fill(0.0);
                trk_r[..n].fill(0.0);

                if let Some(rt) = self.runtimes.get_mut(&track.id) {
                    match (&track.instrument, &mut rt.dsp) {
                        (InstrumentKind::PrismSynth(p), TrackDsp::Synth(s)) => {
                            s.render_block(p, &mut trk_l[..n], &mut trk_r[..n], gain_l, gain_r);
                        }
                        (InstrumentKind::Sampler(p), TrackDsp::Sampler(s)) => {
                            s.render_block(p, &mut trk_l[..n], &mut trk_r[..n], gain_l, gain_r);
                        }
                        (InstrumentKind::VstPlugin(_), TrackDsp::Vst(v)) => {
                            if v.is_pipelined() {
                                v.finish_render_block(
                                    &mut trk_l[..n],
                                    &mut trk_r[..n],
                                    gain_l,
                                    gain_r,
                                );
                            } else {
                                v.set_transport(
                                    self.project.bpm,
                                    self.project.time_sig_num,
                                    self.project.time_sig_den,
                                );
                                v.render_block(&mut trk_l[..n], &mut trk_r[..n], gain_l, gain_r);
                            }
                        }
                        _ => {}
                    }
                    if track.fx.is_active() {
                        rt.fx.process_in_place(&mut trk_l[..n], &mut trk_r[..n], &track.fx);
                    }
                }

                let mut tpk_l = 0.0f32;
                let mut tpk_r = 0.0f32;
                for i in 0..n {
                    slice_l[i] += trk_l[i];
                    slice_r[i] += trk_r[i];
                    tpk_l = tpk_l.max(trk_l[i].abs());
                    tpk_r = tpk_r.max(trk_r[i].abs());
                }
                if ti < MAX_METER_TRACKS {
                    self.track_peaks_l[ti] = self.track_peaks_l[ti].max(tpk_l);
                    self.track_peaks_r[ti] = self.track_peaks_r[ti].max(tpk_r);
                }
            }

            // Mix browser audition preview channel (if active)
            self.preview_sampler.render_block(
                &self.preview_params,
                slice_l,
                slice_r,
                0.88,
                0.88,
            );

            offset += n;
        }
    }

    /// Process `frames` stereo samples (in sub-blocks for tight MIDI timing) with master bus limiter.
    pub fn process_stereo(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
        let total_frames = out_l.len();
        self.process_stereo_unmastered(out_l, out_r);

        // Apply master bus headroom (-4.5 dB nominal mix bus) + master fader + true-peak ceiling limiter (-0.8 dBFS)
        let master_vol = self.project.master_volume.clamp(0.0, 1.5) * 0.60;
        let mut pk_l = 0.0f32;
        let mut pk_r = 0.0f32;
        for i in 0..total_frames {
            out_l[i] = soft_limit(out_l[i] * master_vol);
            out_r[i] = soft_limit(out_r[i] * master_vol);
            pk_l = pk_l.max(out_l[i].abs());
            pk_r = pk_r.max(out_r[i].abs());
        }
        self.master_peak_l = (self.master_peak_l * 0.85).max(pk_l);
        self.master_peak_r = (self.master_peak_r * 0.85).max(pk_r);
    }
}

/// Smooth soft-knee limiter with a hard mathematical ceiling at ~0.91 (-0.8 dBFS)
/// so inter-sample peaks and PipeWire resampling never clip to 1.0!
#[inline(always)]
pub(crate) fn soft_limit(x: f32) -> f32 {
    let ax = x.abs();
    if ax <= 0.68 {
        x
    } else {
        x.signum() * (0.68 + 0.23 * ((ax - 0.68) / 0.35).tanh())
    }
}

/// Real-time `cpal` audio engine handle owned by the UI thread.
pub struct AudioEngine {
    _stream: Option<cpal::Stream>,
    pub sample_rate: f32,
    pub device_name: String,
    cmd_tx: Producer<AudioCommand>,
    playhead_bits: Arc<AtomicU64>,
    is_playing: Arc<AtomicBool>,
    peak_l_bits: Arc<AtomicU32>,
    peak_r_bits: Arc<AtomicU32>,
    track_peaks_l: Arc<[AtomicU32; MAX_METER_TRACKS]>,
    track_peaks_r: Arc<[AtomicU32; MAX_METER_TRACKS]>,
    buffer_frames: Arc<AtomicU32>,
}

fn new_atomic_meter_array() -> Arc<[AtomicU32; MAX_METER_TRACKS]> {
    Arc::new(std::array::from_fn(|_| AtomicU32::new(0.0f32.to_bits())))
}

impl AudioEngine {
    pub fn start(initial_project: Project) -> Result<Self> {
        // On Linux PipeWire ALSA, tell PipeWire's ALSA plugin our preferred quantum (1024 frames)
        // before opening the device if the user hasn't explicitly overridden PIPEWIRE_LATENCY.
        #[cfg(target_os = "linux")]
        if std::env::var_os("PIPEWIRE_LATENCY").is_none() {
            unsafe {
                std::env::set_var("PIPEWIRE_LATENCY", "1024/44100");
            }
        }

        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| anyhow!("No audio output device found"))?;
        let device_name = device.name().unwrap_or_else(|_| "Default Audio".into());
        let default_config = device.default_output_config()?;
        let sample_rate = default_config.sample_rate().0 as f32;
        let channels = default_config.channels() as usize;
        #[allow(unused_mut)]
        let mut config: cpal::StreamConfig = default_config.clone().into();

        // On Linux (ALSA / PipeWire-ALSA), passing cpal::BufferSize::Fixed(1024) sets the *total*
        // ALSA ring buffer to 1024 frames (splitting periods to ~512-685 frames while PipeWire
        // drains 1024-frame quanta -> snd_pcm_recover underrun spam). Keep BufferSize::Default on
        // Linux so PIPEWIRE_LATENCY=1024/44100 configures multi-period 1024-frame callbacks cleanly.
        #[cfg(not(target_os = "linux"))]
        {
            let can_try_1024 = match default_config.buffer_size() {
                cpal::SupportedBufferSize::Range { min, max } => *min <= 1024 && 1024 <= *max,
                cpal::SupportedBufferSize::Unknown => false,
            };
            if can_try_1024 {
                config.buffer_size = cpal::BufferSize::Fixed(1024);
            }
        }

        let (cmd_tx, mut cmd_rx) = RingBuffer::<AudioCommand>::new(512);
        let playhead_bits = Arc::new(AtomicU64::new(0.0f64.to_bits()));
        let is_playing = Arc::new(AtomicBool::new(false));
        let peak_l_bits = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let peak_r_bits = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let track_peaks_l = new_atomic_meter_array();
        let track_peaks_r = new_atomic_meter_array();
        let buffer_frames = Arc::new(AtomicU32::new(0));

        let mut core = RenderCore::new(sample_rate, initial_project);
        core.preload_samples_from_disk();

        let ph_a = Arc::clone(&playhead_bits);
        let pl_a = Arc::clone(&is_playing);
        let pkl_a = Arc::clone(&peak_l_bits);
        let pkr_a = Arc::clone(&peak_r_bits);
        let tp_l = Arc::clone(&track_peaks_l);
        let tp_r = Arc::clone(&track_peaks_r);
        let bf_a = Arc::clone(&buffer_frames);

        // Pre-allocate scratch buffers ONCE outside the callback -> zero real-time heap allocations!
        let mut buf_l = vec![0.0f32; 8192];
        let mut buf_r = vec![0.0f32; 8192];

        let err_fn = |err| eprintln!("Audio stream error: {err}");

        let stream = match default_config.sample_format() {
            cpal::SampleFormat::F32 => device.build_output_stream(
                &config,
                move |data: &mut [f32], _| {
                    drain_commands(&mut core, &mut cmd_rx);
                    let frames = data.len() / channels.max(1);
                    bf_a.store(frames as u32, Ordering::Relaxed);
                    if frames > buf_l.len() {
                        buf_l.resize(frames, 0.0);
                        buf_r.resize(frames, 0.0);
                    }
                    core.process_stereo(&mut buf_l[..frames], &mut buf_r[..frames]);
                    for f in 0..frames {
                        for c in 0..channels {
                            data[f * channels + c] = if c == 0 { buf_l[f] } else { buf_r[f] };
                        }
                    }
                    ph_a.store(core.playhead_beat.to_bits(), Ordering::Relaxed);
                    pl_a.store(core.playing, Ordering::Relaxed);
                    pkl_a.store(core.master_peak_l.to_bits(), Ordering::Relaxed);
                    pkr_a.store(core.master_peak_r.to_bits(), Ordering::Relaxed);
                    for i in 0..MAX_METER_TRACKS {
                        tp_l[i].store(core.track_peaks_l[i].to_bits(), Ordering::Relaxed);
                        tp_r[i].store(core.track_peaks_r[i].to_bits(), Ordering::Relaxed);
                    }
                },
                err_fn,
                None,
            )?,
            cpal::SampleFormat::I16 => device.build_output_stream(
                &config,
                move |data: &mut [i16], _| {
                    drain_commands(&mut core, &mut cmd_rx);
                    let frames = data.len() / channels.max(1);
                    bf_a.store(frames as u32, Ordering::Relaxed);
                    if frames > buf_l.len() {
                        buf_l.resize(frames, 0.0);
                        buf_r.resize(frames, 0.0);
                    }
                    core.process_stereo(&mut buf_l[..frames], &mut buf_r[..frames]);
                    for f in 0..frames {
                        for c in 0..channels {
                            let v = if c == 0 { buf_l[f] } else { buf_r[f] };
                            data[f * channels + c] = (v.clamp(-1.0, 1.0) * 32767.0) as i16;
                        }
                    }
                    ph_a.store(core.playhead_beat.to_bits(), Ordering::Relaxed);
                    pl_a.store(core.playing, Ordering::Relaxed);
                    pkl_a.store(core.master_peak_l.to_bits(), Ordering::Relaxed);
                    pkr_a.store(core.master_peak_r.to_bits(), Ordering::Relaxed);
                    for i in 0..MAX_METER_TRACKS {
                        tp_l[i].store(core.track_peaks_l[i].to_bits(), Ordering::Relaxed);
                        tp_r[i].store(core.track_peaks_r[i].to_bits(), Ordering::Relaxed);
                    }
                },
                err_fn,
                None,
            )?,
            fmt => return Err(anyhow!("Unsupported audio sample format: {fmt:?}")),
        };

        stream.play()?;

        Ok(Self {
            _stream: Some(stream),
            sample_rate,
            device_name,
            cmd_tx,
            playhead_bits,
            is_playing,
            peak_l_bits,
            peak_r_bits,
            track_peaks_l,
            track_peaks_r,
            buffer_frames,
        })
    }

    /// Fallback silent engine (useful for headless CI/SSH verification when no audio device exists).
    pub fn dummy() -> Self {
        let (cmd_tx, _cmd_rx) = RingBuffer::<AudioCommand>::new(64);
        Self {
            _stream: None,
            sample_rate: 48000.0,
            device_name: "Offline / No Audio Device".into(),
            cmd_tx,
            playhead_bits: Arc::new(AtomicU64::new(0.0f64.to_bits())),
            is_playing: Arc::new(AtomicBool::new(false)),
            peak_l_bits: Arc::new(AtomicU32::new(0.0f32.to_bits())),
            peak_r_bits: Arc::new(AtomicU32::new(0.0f32.to_bits())),
            track_peaks_l: new_atomic_meter_array(),
            track_peaks_r: new_atomic_meter_array(),
            buffer_frames: Arc::new(AtomicU32::new(0)),
        }
    }

    pub fn send(&mut self, cmd: AudioCommand) {
        let _ = self.cmd_tx.push(cmd);
    }

    pub fn playhead_beat(&self) -> f64 {
        f64::from_bits(self.playhead_bits.load(Ordering::Relaxed))
    }

    pub fn is_playing(&self) -> bool {
        self.is_playing.load(Ordering::Relaxed)
    }

    pub fn master_peaks(&self) -> (f32, f32) {
        (
            f32::from_bits(self.peak_l_bits.load(Ordering::Relaxed)),
            f32::from_bits(self.peak_r_bits.load(Ordering::Relaxed)),
        )
    }

    pub fn track_peaks(&self, track_idx: usize) -> (f32, f32) {
        if track_idx < MAX_METER_TRACKS {
            (
                f32::from_bits(self.track_peaks_l[track_idx].load(Ordering::Relaxed)),
                f32::from_bits(self.track_peaks_r[track_idx].load(Ordering::Relaxed)),
            )
        } else {
            (0.0, 0.0)
        }
    }

    pub fn buffer_frames(&self) -> u32 {
        self.buffer_frames.load(Ordering::Relaxed)
    }
}

fn drain_commands(core: &mut RenderCore, rx: &mut Consumer<AudioCommand>) {
    while let Ok(cmd) = rx.pop() {
        match cmd {
            AudioCommand::UpdateProject(proj) => {
                core.project = *proj;
                core.sync_track_runtimes(true);
            }
            AudioCommand::SetPlaying(p) => {
                if !p && core.playing {
                    core.release_all_sequencer_notes();
                }
                core.playing = p;
            }
            AudioCommand::SeekBeat(b) => {
                core.release_all_sequencer_notes();
                core.playhead_beat = b.max(0.0);
            }
            AudioCommand::StopAndRewind => {
                core.playing = false;
                core.playhead_beat = 0.0;
                core.panic();
            }
            AudioCommand::PreviewNoteOn {
                track_id,
                pitch,
                velocity,
            } => core.preview_note_on(track_id, pitch, velocity),
            AudioCommand::PreviewNoteOff { track_id, pitch } => {
                core.preview_note_off(track_id, pitch)
            }
            AudioCommand::PreviewOneShot { sample, drum } => {
                core.preview_one_shot(sample, drum);
            }
            AudioCommand::SetLoadedSample { track_id, sample } => {
                core.set_track_sample(track_id, sample);
            }
            AudioCommand::SetVstBackend { track_id, backend } => {
                core.set_track_vst_backend(track_id, *backend);
            }
        }
    }
}
