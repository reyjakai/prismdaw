use serde::{Deserialize, Serialize};
use std::path::Path;

/// Number of harmonic partials synthesized per voice in PrismSynth (Harmor-inspired).
pub const NUM_PARTIALS: usize = 64;

/// A single MIDI note inside a Pattern (measured in quarter-note beats).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Note {
    pub id: u64,
    /// MIDI pitch 0..=127 (60 = C4, FL Studio displays C5 = 60 optionally)
    pub pitch: u8,
    /// Start position in beats (1 beat = 1 quarter note)
    pub start_beat: f64,
    /// Duration in beats
    pub duration_beats: f64,
    /// Velocity 0.0..=1.0
    pub velocity: f32,
}

/// Reusable MIDI pattern (just like an FL Studio Pattern).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pattern {
    pub id: u64,
    pub name: String,
    pub length_beats: f64,
    pub notes: Vec<Note>,
}

impl Pattern {
    pub fn new(id: u64, name: impl Into<String>, length_beats: f64) -> Self {
        Self {
            id,
            name: name.into(),
            length_beats,
            notes: Vec::new(),
        }
    }
}

/// An instance of a Pattern placed on a Track in the Playlist timeline.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistClip {
    pub id: u64,
    pub pattern_id: u64,
    pub start_beat: f64,
    pub length_beats: f64,
}

/// Harmor-inspired Additive + Spectral Resynthesis Synthesizer parameters.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrismSynthParams {
    pub preset_name: String,

    // --- Timbre & Harmonic Shape ---
    /// 0.0 = Saw (1/n), 0.5 = Warm Brass/Organ, 1.0 = Square (odd harmonics)
    pub timbre_morph: f32,
    /// Odd vs Even harmonic balance (-1.0 = odd/square only, 0.0 = balanced, +1.0 = even emphasis)
    pub even_odd: f32,
    /// High-frequency harmonic rolloff slope (0.5 = bright, 2.0 = dark/mellow)
    pub harmonic_slope: f32,
    /// Custom resynthesized harmonic magnitudes from a WAV file (if Some, blends with base timbre)
    pub resynth_profile: Option<Vec<f32>>,
    /// Blend amount 0..1 between analytic timbre and resynthesized WAV spectrum
    pub resynth_mix: f32,
    /// Display name of loaded resynthesis WAV (if any)
    pub resynth_source: Option<String>,

    // --- Harmor Signature Spectral Shapers ---
    /// Prism: inharmonic partial frequency shift (-1.0..=1.0) — glassy bells & metallic shimmer
    pub prism: f32,
    /// Harmonizer: mixes upward octave/fifth harmonic clones across spectrum (0.0..=1.0)
    pub harmonizer: f32,
    /// Pluck: higher harmonics decay faster than fundamental (0.0 = off, 1.0 = snappy pluck)
    pub pluck: f32,

    // --- Spectral Filter (operates directly on partial amplitudes!) ---
    /// Filter cutoff in Hz (80.0..=18000.0)
    pub filter_cutoff: f32,
    /// Spectral resonance peak at cutoff (0.0..=1.0)
    pub filter_resonance: f32,
    /// Filter envelope amount in octaves (-4.0..=6.0)
    pub filter_env_amt: f32,
    /// Filter envelope decay in seconds
    pub filter_decay: f32,

    // --- Spectral Phaser ---
    /// Phaser mix depth (0.0..=1.0)
    pub phaser_mix: f32,
    /// Phaser LFO speed in Hz (0.05..=8.0)
    pub phaser_rate: f32,
    /// Phaser notch width / harmonic spacing (0.5..=6.0)
    pub phaser_width: f32,

    // --- Unison ---
    /// Number of unison voices (1..=7)
    pub unison_voices: u8,
    /// Unison detune spread in cents (0.0..=60.0)
    pub unison_detune: f32,
    /// Stereo pan spread (0.0..=1.0)
    pub unison_pan: f32,

    // --- Amp ADSR Envelope ---
    pub attack: f32,
    pub decay: f32,
    pub sustain: f32,
    pub release: f32,

    // --- Built-in FX ---
    /// Soft-clip / warm tube distortion drive (0.0..=1.0)
    pub drive: f32,
    /// Stereo chorus wet mix (0.0..=1.0)
    pub chorus_mix: f32,
    /// Reverb wet mix (0.0..=1.0)
    pub reverb_mix: f32,
}

impl Default for PrismSynthParams {
    fn default() -> Self {
        Self::preset_truckin_lead()
    }
}

impl PrismSynthParams {
    pub fn presets() -> Vec<Self> {
        vec![
            Self::preset_truckin_lead(),
            Self::preset_cyber_lead(),
            Self::preset_cyber_bass(),
            Self::preset_truckin_bass(),
            Self::preset_moonlight_ep(),
            Self::preset_pumpkin_pad(),
            Self::preset_chiptune_square(),
            Self::preset_prism_bell(),
        ]
    }

    /// Razor-sharp wide-unison Harmor-inspired cyberpunk supersaw lead (modeled on DP3Softworks' Cyberspace lead).
    pub fn preset_cyber_lead() -> Self {
        Self {
            preset_name: "Cyber Lead".into(),
            timbre_morph: 0.08,
            even_odd: 0.05,
            harmonic_slope: 0.64,
            resynth_profile: Some(vec![
                0.78, 0.88, 0.78, 0.72, 0.82, 0.64, 0.56, 0.52,
                0.58, 0.52, 0.46, 0.42, 0.44, 0.42, 0.38, 0.36,
                0.34, 0.32, 0.30, 0.28, 0.26, 0.25, 0.24, 0.22,
                0.20, 0.18, 0.16, 0.15, 0.14, 0.15, 0.16, 0.15,
                0.14, 0.13, 0.12, 0.12, 0.13, 0.14, 0.15, 0.16,
                0.17, 0.18, 0.18, 0.17, 0.16, 0.15, 0.14, 0.13,
                0.12, 0.12, 0.11, 0.11, 0.10, 0.10, 0.09, 0.09,
                0.08, 0.08, 0.07, 0.07, 0.06, 0.06, 0.05, 0.05,
            ]),
            resynth_mix: 0.65,
            resynth_source: Some("Cyber Lead Harmonics".into()),
            prism: 0.02,
            harmonizer: 0.26,
            pluck: 0.10,
            filter_cutoff: 11000.0,
            filter_resonance: 0.24,
            filter_env_amt: 0.8,
            filter_decay: 0.16,
            phaser_mix: 0.22,
            phaser_rate: 0.35,
            phaser_width: 2.2,
            unison_voices: 7,
            unison_detune: 19.0,
            unison_pan: 0.92,
            attack: 0.002,
            decay: 0.10,
            sustain: 0.92,
            release: 0.045,
            drive: 0.30,
            chorus_mix: 0.10,
            reverb_mix: 0.06,
        }
    }

    /// Fat wide-unison Harmor-inspired synth bass with gritty upper harmonics & phaser motion.
    pub fn preset_cyber_bass() -> Self {
        Self {
            preset_name: "Cyber Bass".into(),
            timbre_morph: 0.12,
            even_odd: -0.05,
            harmonic_slope: 0.78,
            resynth_profile: Some(vec![
                0.95, 1.00, 0.88, 0.38, 0.28, 0.44, 0.28, 0.38,
                0.36, 0.28, 0.24, 0.26, 0.28, 0.24, 0.24, 0.24,
                0.24, 0.21, 0.22, 0.20, 0.19, 0.19, 0.18, 0.18,
                0.16, 0.16, 0.16, 0.15, 0.15, 0.15, 0.14, 0.14,
                0.13, 0.13, 0.13, 0.12, 0.12, 0.12, 0.11, 0.11,
                0.11, 0.10, 0.10, 0.10, 0.09, 0.09, 0.09, 0.09,
                0.08, 0.08, 0.08, 0.08, 0.07, 0.07, 0.07, 0.07,
                0.06, 0.06, 0.06, 0.06, 0.05, 0.05, 0.05, 0.05,
            ]),
            resynth_mix: 0.70,
            resynth_source: Some("Cyber Bass Harmonics".into()),
            prism: 0.0,
            harmonizer: 0.12,
            pluck: 0.16,
            filter_cutoff: 2200.0,
            filter_resonance: 0.34,
            filter_env_amt: 1.8,
            filter_decay: 0.16,
            phaser_mix: 0.32,
            phaser_rate: 0.28,
            phaser_width: 2.5,
            unison_voices: 5,
            unison_detune: 16.0,
            unison_pan: 0.70,
            attack: 0.002,
            decay: 0.12,
            sustain: 0.88,
            release: 0.04,
            drive: 0.38,
            chorus_mix: 0.06,
            reverb_mix: 0.0,
        }
    }

    /// Bright unison additive synth lead.
    pub fn preset_truckin_lead() -> Self {
        Self {
            preset_name: "Prism Lead".into(),
            timbre_morph: 0.15,
            even_odd: -0.1,
            harmonic_slope: 0.92,
            resynth_profile: None,
            resynth_mix: 0.0,
            resynth_source: None,
            prism: 0.06,
            harmonizer: 0.22,
            pluck: 0.25,
            filter_cutoff: 3200.0,
            filter_resonance: 0.35,
            filter_env_amt: 2.2,
            filter_decay: 0.28,
            phaser_mix: 0.18,
            phaser_rate: 0.45,
            phaser_width: 2.4,
            unison_voices: 5,
            unison_detune: 18.0,
            unison_pan: 0.72,
            attack: 0.008,
            decay: 0.22,
            sustain: 0.78,
            release: 0.16,
            drive: 0.22,
            chorus_mix: 0.20,
            reverb_mix: 0.16,
        }
    }

    /// Punchy sub-anchored additive bass.
    pub fn preset_truckin_bass() -> Self {
        Self {
            preset_name: "Punch Bass".into(),
            timbre_morph: 0.28,
            even_odd: -0.25,
            harmonic_slope: 1.05,
            resynth_profile: None,
            resynth_mix: 0.0,
            resynth_source: None,
            prism: 0.0,
            harmonizer: 0.10,
            pluck: 0.35,
            filter_cutoff: 650.0,
            filter_resonance: 0.40,
            filter_env_amt: 3.0,
            filter_decay: 0.18,
            phaser_mix: 0.0,
            phaser_rate: 0.3,
            phaser_width: 2.0,
            unison_voices: 3,
            unison_detune: 10.0,
            unison_pan: 0.25,
            attack: 0.004,
            decay: 0.20,
            sustain: 0.72,
            release: 0.10,
            drive: 0.35,
            chorus_mix: 0.05,
            reverb_mix: 0.04,
        }
    }

    /// Warm glassy electric piano using gentle Prism shimmer.
    pub fn preset_moonlight_ep() -> Self {
        Self {
            preset_name: "Electric Piano".into(),
            timbre_morph: 0.55,
            even_odd: 0.15,
            harmonic_slope: 1.75,
            resynth_profile: None,
            resynth_mix: 0.0,
            resynth_source: None,
            prism: 0.14,
            harmonizer: 0.05,
            pluck: 0.62,
            filter_cutoff: 2400.0,
            filter_resonance: 0.15,
            filter_env_amt: 1.4,
            filter_decay: 0.45,
            phaser_mix: 0.12,
            phaser_rate: 0.65,
            phaser_width: 3.2,
            unison_voices: 3,
            unison_detune: 7.5,
            unison_pan: 0.55,
            attack: 0.005,
            decay: 0.65,
            sustain: 0.35,
            release: 0.42,
            drive: 0.08,
            chorus_mix: 0.30,
            reverb_mix: 0.28,
        }
    }

    /// Lush sweeping spectral pad.
    pub fn preset_pumpkin_pad() -> Self {
        Self {
            preset_name: "Warm Pad".into(),
            timbre_morph: 0.35,
            even_odd: 0.0,
            harmonic_slope: 1.15,
            resynth_profile: None,
            resynth_mix: 0.0,
            resynth_source: None,
            prism: 0.10,
            harmonizer: 0.38,
            pluck: 0.08,
            filter_cutoff: 1400.0,
            filter_resonance: 0.45,
            filter_env_amt: 2.0,
            filter_decay: 1.4,
            phaser_mix: 0.48,
            phaser_rate: 0.28,
            phaser_width: 2.0,
            unison_voices: 7,
            unison_detune: 26.0,
            unison_pan: 0.90,
            attack: 0.32,
            decay: 0.80,
            sustain: 0.82,
            release: 0.75,
            drive: 0.10,
            chorus_mix: 0.40,
            reverb_mix: 0.42,
        }
    }

    /// Retro odd-harmonic chiptune lead.
    pub fn preset_chiptune_square() -> Self {
        Self {
            preset_name: "Chiptune Square".into(),
            timbre_morph: 1.0,
            even_odd: -1.0,
            harmonic_slope: 0.95,
            resynth_profile: None,
            resynth_mix: 0.0,
            resynth_source: None,
            prism: 0.0,
            harmonizer: 0.0,
            pluck: 0.10,
            filter_cutoff: 12000.0,
            filter_resonance: 0.10,
            filter_env_amt: 0.0,
            filter_decay: 0.2,
            phaser_mix: 0.0,
            phaser_rate: 0.5,
            phaser_width: 2.0,
            unison_voices: 1,
            unison_detune: 0.0,
            unison_pan: 0.0,
            attack: 0.002,
            decay: 0.10,
            sustain: 0.85,
            release: 0.04,
            drive: 0.15,
            chorus_mix: 0.0,
            reverb_mix: 0.08,
        }
    }

    /// Crystalline inharmonic bell powered by Harmor-style Prism shifting.
    pub fn preset_prism_bell() -> Self {
        Self {
            preset_name: "Prism Bell".into(),
            timbre_morph: 0.45,
            even_odd: 0.2,
            harmonic_slope: 1.35,
            resynth_profile: None,
            resynth_mix: 0.0,
            resynth_source: None,
            prism: 0.42,
            harmonizer: 0.25,
            pluck: 0.78,
            filter_cutoff: 5500.0,
            filter_resonance: 0.25,
            filter_env_amt: 1.2,
            filter_decay: 0.60,
            phaser_mix: 0.15,
            phaser_rate: 0.55,
            phaser_width: 3.0,
            unison_voices: 3,
            unison_detune: 9.0,
            unison_pan: 0.65,
            attack: 0.002,
            decay: 1.10,
            sustain: 0.05,
            release: 0.90,
            drive: 0.05,
            chorus_mix: 0.20,
            reverb_mix: 0.45,
        }
    }
}

/// Built-in Drum Synth fallback (so drum tracks always play punchy drums even before loading WAVs).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum BuiltinDrum {
    Kick,
    Snare,
    ClapSnare,
    ClosedHat,
}

/// FL Studio-style Sampler / One-Shot Drum channel.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SamplerParams {
    /// Path to a WAV or OGG sample file (if None, uses builtin_drum synth fallback)
    pub sample_path: Option<String>,
    pub builtin_drum: BuiltinDrum,
    /// When true, every MIDI note triggers the sample at its original pitch (ideal for drum tracks)
    pub one_shot: bool,
    /// Root MIDI note for pitched playback (60 = C4)
    pub root_note: u8,
    /// Semitone pitch offset (-24..=+24)
    pub pitch_offset: f32,
    /// Decay/tail multiplier
    pub release: f32,
}

impl SamplerParams {
    pub fn drum(kind: BuiltinDrum, default_fl_path: Option<&str>) -> Self {
        let sample_path = default_fl_path
            .filter(|p| Path::new(p).exists())
            .map(|p| p.to_string());
        Self {
            sample_path,
            builtin_drum: kind,
            one_shot: true,
            root_note: 60,
            pitch_offset: 0.0,
            release: 0.25,
        }
    }
}

/// Execution backend for a VST3 Track (toggleable live per-track or globally!).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum VstBackendMode {
    /// Load and run the native local .vst3 binary in-process (Windows .vst3 on Windows, Linux .vst3 on Linux).
    NativeVst3,
    /// Play a zero-dependency auto-sampled multisample `.prismkit` natively on BOTH Windows & Linux!
    PortableKit,
}

impl VstBackendMode {
    pub fn label(self) -> &'static str {
        match self {
            VstBackendMode::NativeVst3 => "Native VST3",
            VstBackendMode::PortableKit => "Portable .prismkit",
        }
    }
}

/// Global mode override so you can A/B compare Native VST3 vs Portable `.prismkit` across every track with one click!
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum GlobalVstOverride {
    #[default]
    PerTrack,
    ForceNativeVst3,
    ForcePortableKit,
}

impl GlobalVstOverride {
    pub fn label(self) -> &'static str {
        match self {
            GlobalVstOverride::PerTrack => "Per-Track",
            GlobalVstOverride::ForceNativeVst3 => "All: Native VST3",
            GlobalVstOverride::ForcePortableKit => "All: .prismkit",
        }
    }

    pub fn resolve(self, track_mode: VstBackendMode) -> VstBackendMode {
        match self {
            GlobalVstOverride::PerTrack => track_mode,
            GlobalVstOverride::ForceNativeVst3 => VstBackendMode::NativeVst3,
            GlobalVstOverride::ForcePortableKit => VstBackendMode::PortableKit,
        }
    }
}

/// Configuration for a VST3 / Portable `.prismkit` track.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VstPluginParams {
    pub plugin_name: String,
    /// Path to local `.vst3` file/bundle (e.g. `C:\Program Files\Common Files\VST3\Odin III.vst3`)
    pub vst3_path: String,
    /// Path to portable `.prismkit` multisample archive (zero-dependency cross-platform!)
    pub kit_path: Option<String>,
    /// Whether this instrument behaves as a drum kit (one-shot regions, no pitch shifting)
    pub is_drum_kit: bool,
    /// Active backend mode for this track
    pub mode: VstBackendMode,
    /// Optional hex-encoded VST3 Component State blob (extracted from .flp or saved from plugin!)
    #[serde(default)]
    pub vst3_state_hex: Option<String>,
}

impl VstPluginParams {
    pub fn decode_state_bytes(&self) -> Option<Vec<u8>> {
        let hex = self.vst3_state_hex.as_deref()?;
        if hex.len() % 2 != 0 {
            return None;
        }
        let mut out = Vec::with_capacity(hex.len() / 2);
        for pair in hex.as_bytes().chunks_exact(2) {
            let s = std::str::from_utf8(pair).ok()?;
            out.push(u8::from_str_radix(s, 16).ok()?);
        }
        Some(out)
    }

    pub fn encode_state_hex(bytes: &[u8]) -> String {
        let mut s = String::with_capacity(bytes.len() * 2);
        for &b in bytes {
            use std::fmt::Write;
            let _ = write!(&mut s, "{b:02x}");
        }
        s
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum InstrumentKind {
    PrismSynth(PrismSynthParams),
    Sampler(SamplerParams),
    VstPlugin(VstPluginParams),
}

/// A single Track (1 Track = 1 Instrument + Mixer Channel + Playlist Clips).
/// Lightweight zero-dependency per-track channel strip FX (Soundgoodizer / Maximus / Reeverb 2 inspired).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TrackFxParams {
    /// 3-band multiband punch / upward-downward compression (0.0 = off, 1.0 = heavy Soundgoodizer/Maximus)
    pub multiband_punch: f32,
    /// Low-band (<175 Hz) sub punch lift in dB
    pub low_punch_db: f32,
    /// High-band (>3.4 kHz + >6.8 kHz air) brilliance / cymbal shimmer lift in dB
    pub high_air_db: f32,
    /// Stereo hall reverb wet mix (0.0..=0.75)
    pub reverb_mix: f32,
}

impl TrackFxParams {
    pub fn is_active(&self) -> bool {
        self.multiband_punch > 0.001
            || self.low_punch_db.abs() > 0.05
            || self.high_air_db.abs() > 0.05
            || self.reverb_mix > 0.001
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub id: u64,
    pub name: String,
    pub color: [u8; 3],
    pub instrument: InstrumentKind,
    /// Volume 0.0..=1.5 (1.0 = 0 dB)
    pub volume: f32,
    /// Pan -1.0 (L) ..= +1.0 (R)
    pub pan: f32,
    pub mute: bool,
    pub solo: bool,
    #[serde(default)]
    pub fx: TrackFxParams,
    pub clips: Vec<PlaylistClip>,
}

fn default_master_volume() -> f32 {
    1.0
}

/// Full DAW Project saved as human-readable JSON (`.prism.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub name: String,
    pub bpm: f64,
    pub time_sig_num: u8,
    pub time_sig_den: u8,
    pub loop_enabled: bool,
    pub loop_start_beat: f64,
    pub loop_end_beat: f64,
    #[serde(default = "default_master_volume")]
    pub master_volume: f32,
    #[serde(default)]
    pub global_vst_mode: GlobalVstOverride,
    pub next_id: u64,
    pub tracks: Vec<Track>,
    pub patterns: Vec<Pattern>,
}

impl Project {
    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn pattern(&self, id: u64) -> Option<&Pattern> {
        self.patterns.iter().find(|p| p.id == id)
    }

    pub fn pattern_mut(&mut self, id: u64) -> Option<&mut Pattern> {
        self.patterns.iter_mut().find(|p| p.id == id)
    }

    /// Total song length in beats (at least 16 beats).
    pub fn total_beats(&self) -> f64 {
        let mut max_end = 16.0_f64;
        for t in &self.tracks {
            for c in &t.clips {
                max_end = max_end.max(c.start_beat + c.length_beats);
            }
        }
        max_end
    }

    /// Create an empty template ready to compose.
    pub fn new_empty() -> Self {
        let mut p = Self {
            name: "Untitled".into(),
            bpm: 140.0,
            time_sig_num: 4,
            time_sig_den: 4,
            loop_enabled: true,
            loop_start_beat: 0.0,
            loop_end_beat: 16.0,
            master_volume: 1.0,
            global_vst_mode: GlobalVstOverride::PerTrack,
            next_id: 1,
            tracks: Vec::new(),
            patterns: Vec::new(),
        };

        let pat_id = p.alloc_id();
        p.patterns.push(Pattern::new(pat_id, "Lead Pattern", 16.0));
        let clip_id = p.alloc_id();
        let track_id = p.alloc_id();
        p.tracks.push(Track {
            id: track_id,
            name: "Prism Lead".into(),
            color: [235, 112, 64],
            instrument: InstrumentKind::PrismSynth(PrismSynthParams::preset_truckin_lead()),
            volume: 0.85,
            pan: 0.0,
            mute: false,
            solo: false,
            fx: TrackFxParams::default(),
            clips: vec![PlaylistClip {
                id: clip_id,
                pattern_id: pat_id,
                start_beat: 0.0,
                length_beats: 16.0,
            }],
        });

        p
    }

    /// Clean, royalty-free built-in 124 BPM synthwave/electronic demo groove (A Minor, 16 beats).
    /// Zero external sample dependencies — plays identically out of the box on Windows & Linux!
    pub fn demo_project() -> Self {
        let mut p = Self {
            name: "Prism Demo".into(),
            bpm: 124.0,
            time_sig_num: 4,
            time_sig_den: 4,
            loop_enabled: true,
            loop_start_beat: 0.0,
            loop_end_beat: 16.0,
            master_volume: 0.92,
            global_vst_mode: GlobalVstOverride::PerTrack,
            next_id: 1,
            tracks: Vec::new(),
            patterns: Vec::new(),
        };

        let mut add_track_with_notes = |name: &str,
                                        color: [u8; 3],
                                        inst: InstrumentKind,
                                        volume: f32,
                                        pan: f32,
                                        notes: &[(f64, f64, u8, f32)]| {
            let pat_id = p.alloc_id();
            let mut pat = Pattern::new(pat_id, format!("{name} Pat"), 16.0);
            for &(s, d, pitch, vel) in notes {
                let nid = p.alloc_id();
                pat.notes.push(Note {
                    id: nid,
                    pitch,
                    start_beat: s,
                    duration_beats: d,
                    velocity: vel,
                });
            }
            p.patterns.push(pat);
            let clip_id = p.alloc_id();
            let track_id = p.alloc_id();
            p.tracks.push(Track {
                id: track_id,
                name: name.into(),
                color,
                instrument: inst,
                volume,
                pan,
                mute: false,
                solo: false,
                fx: TrackFxParams::default(),
                clips: vec![PlaylistClip {
                    id: clip_id,
                    pattern_id: pat_id,
                    start_beat: 0.0,
                    length_beats: 16.0,
                }],
            });
        };

        // 1. Prism Lead (uplifting A minor -> F -> C -> G melody)
        add_track_with_notes(
            "Prism Lead",
            [245, 118, 66],
            InstrumentKind::PrismSynth(PrismSynthParams::preset_truckin_lead()),
            0.66,
            0.06,
            &[
                (0.0, 0.75, 69, 0.85), (1.0, 0.50, 72, 0.80), (1.5, 0.50, 76, 0.88), (2.0, 1.00, 74, 0.82), (3.0, 0.75, 72, 0.78),
                (4.0, 0.75, 69, 0.84), (5.0, 0.50, 72, 0.80), (5.5, 0.50, 77, 0.88), (6.0, 1.25, 76, 0.84), (7.5, 0.50, 74, 0.76),
                (8.0, 0.75, 72, 0.86), (9.0, 0.50, 76, 0.84), (9.5, 0.50, 79, 0.90), (10.0, 1.00, 76, 0.84), (11.0, 0.75, 74, 0.80),
                (12.0, 0.75, 71, 0.84), (13.0, 0.50, 74, 0.82), (13.5, 0.50, 76, 0.86), (14.0, 1.50, 72, 0.84),
            ],
        );

        // 2. Punch Bass (driving 8th-note Am - F - C - G bassline)
        let mut bass_notes = Vec::new();
        for (bar, root) in [(0, 45u8), (1, 41), (2, 48), (3, 43)] {
            for step in 0..8 {
                let t = bar as f64 * 4.0 + step as f64 * 0.5;
                let pitch = if step == 6 { root + 12 } else { root };
                let vel = if step % 2 == 0 { 0.88 } else { 0.70 };
                bass_notes.push((t, 0.38, pitch, vel));
            }
        }
        add_track_with_notes(
            "Punch Bass",
            [74, 165, 245],
            InstrumentKind::PrismSynth(PrismSynthParams::preset_truckin_bass()),
            0.78,
            0.0,
            &bass_notes,
        );

        // 3. Electric Piano (warm Am7 - Fmaj7 - Cmaj7 - G6 chords)
        let chords: &[(f64, &[u8])] = &[
            (0.0, &[57, 60, 64, 67]),
            (4.0, &[53, 57, 60, 64]),
            (8.0, &[48, 55, 60, 64]),
            (12.0, &[55, 59, 62, 64]),
        ];
        let mut ep_notes = Vec::new();
        for &(start, tones) in chords {
            for &n in tones {
                ep_notes.push((start, 3.75, n, 0.62));
            }
        }
        add_track_with_notes(
            "Electric Piano",
            [175, 118, 240],
            InstrumentKind::PrismSynth(PrismSynthParams::preset_moonlight_ep()),
            0.52,
            -0.14,
            &ep_notes,
        );

        // 4. Kick (four-on-the-floor)
        let kicks: Vec<(f64, f64, u8, f32)> = (0..16).map(|b| (b as f64, 0.25, 60, 0.92)).collect();
        add_track_with_notes(
            "Kick",
            [232, 76, 88],
            InstrumentKind::Sampler(SamplerParams::drum(BuiltinDrum::Kick, None)),
            0.82,
            0.0,
            &kicks,
        );

        // 5. Snare (beats 2 & 4)
        let snares: Vec<(f64, f64, u8, f32)> = [1, 3, 5, 7, 9, 11, 13, 15]
            .into_iter()
            .map(|b| (b as f64, 0.25, 60, 0.82))
            .collect();
        add_track_with_notes(
            "Snare",
            [242, 196, 72],
            InstrumentKind::Sampler(SamplerParams::drum(BuiltinDrum::Snare, None)),
            0.64,
            0.04,
            &snares,
        );

        // 6. Hi-Hat (offbeat 8ths)
        let hats: Vec<(f64, f64, u8, f32)> = (0..32)
            .map(|s| (s as f64 * 0.5, 0.18, 60, if s % 2 == 1 { 0.72 } else { 0.42 }))
            .collect();
        add_track_with_notes(
            "Hi-Hat",
            [86, 214, 158],
            InstrumentKind::Sampler(SamplerParams::drum(BuiltinDrum::ClosedHat, None)),
            0.48,
            -0.10,
            &hats,
        );

        p
    }

    /// Built-in example song: "Cyberspace" (DP3Softworks, 140 BPM) powered 100% by pure-Rust
    /// PrismSynth (`Cyber Lead` & `Cyber Bass`) + built-in drum synthesis — zero external dependencies!
    pub fn demo_cyberspace() -> Self {
        const EMBEDDED_CYBER: &str = include_str!("../assets/cyberspace.prism.json");
        serde_json::from_str(EMBEDDED_CYBER).unwrap_or_else(|_| Self::demo_project())
    }

    /// Backwards-compatible alias for `demo_project()`.
    pub fn demo_truckin() -> Self {
        Self::demo_project()
    }
}
