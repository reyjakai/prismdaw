use crate::kit_player::KitPlayer;
use anyhow::{Result, anyhow};
use prism_core::{VstBackendMode, VstPluginParams};
use prism_vst3::{MidiNoteEvent, NativeVstPlugin, PrismKit};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

fn resolve_kit_path(raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.exists() {
        return p.to_path_buf();
    }
    if let Some(fname) = p.file_name() {
        // Check persistent cross-platform user kits folder (%APPDATA%\PrismDAW\kits or ~/.config/prismdaw/kits)
        #[cfg(target_os = "windows")]
        if let Ok(appdata) = std::env::var("APPDATA") {
            let cand = PathBuf::from(appdata).join("PrismDAW").join("kits").join(fname);
            if cand.exists() {
                return cand;
            }
        }
        #[cfg(target_os = "macos")]
        if let Ok(home) = std::env::var("HOME") {
            let cand = PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("PrismDAW")
                .join("kits")
                .join(fname);
            if cand.exists() {
                return cand;
            }
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
                && !xdg.trim().is_empty()
            {
                let cand = PathBuf::from(xdg).join("prismdaw").join("kits").join(fname);
                if cand.exists() {
                    return cand;
                }
            }
            if let Ok(home) = std::env::var("HOME") {
                let cand = PathBuf::from(home)
                    .join(".config")
                    .join("prismdaw")
                    .join("kits")
                    .join(fname);
                if cand.exists() {
                    return cand;
                }
            }
        }
        // Fallback: local ./kits/<fname>
        let local = PathBuf::from("kits").join(fname);
        if local.exists() {
            return local;
        }
    }
    p.to_path_buf()
}

fn load_kit_cached(path: &Path) -> Result<Arc<PrismKit>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<PrismKit>>>> = OnceLock::new();
    let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let map = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = map.lock()
        && let Some(existing) = guard.get(&key)
    {
        return Ok(Arc::clone(existing));
    }
    let loaded = Arc::new(PrismKit::load(path)?);
    if let Ok(mut guard) = map.lock() {
        guard.insert(key, Arc::clone(&loaded));
    }
    Ok(loaded)
}

/// Active backend loaded for a VST track (can be swapped live on the UI thread and pushed lock-free!).
pub enum VstBackendInstance {
    Native(Box<NativeVstPlugin>),
    Kit(KitPlayer),
    Empty,
}

impl VstBackendInstance {
    pub fn editor_handle(&self) -> Option<prism_vst3::VstEditorHandle> {
        match self {
            Self::Native(p) => p.editor_handle(),
            _ => None,
        }
    }
}

/// Build the requested VST backend instance OFF the audio thread (safe to call from UI or offline export!).
pub fn build_vst_backend(
    params: &VstPluginParams,
    effective_mode: VstBackendMode,
    sample_rate: f32,
) -> Result<VstBackendInstance> {
    match effective_mode {
        VstBackendMode::NativeVst3 => {
            let p = Path::new(&params.vst3_path);
            if params.vst3_path.is_empty() || !p.exists() {
                if let Some(kit_path) = params.kit_path.as_deref() {
                    // FL-native instruments (e.g. Harmor) or VSTs not installed locally fall back
                    // cleanly to their Portable .prismkit even when global override is ForceNativeVst3!
                    let resolved = resolve_kit_path(kit_path);
                    let kit = load_kit_cached(&resolved)?;
                    return Ok(VstBackendInstance::Kit(KitPlayer::new(sample_rate, kit)));
                }
                return Err(anyhow!("Local VST not found at '{}'", params.vst3_path));
            }
            let mut plugin = NativeVstPlugin::load(p, sample_rate as f64, 1024)?;
            if let Some(state_bytes) = params.decode_state_bytes() {
                let _ = plugin.set_state(&state_bytes);
            }
            Ok(VstBackendInstance::Native(Box::new(plugin)))
        }
        VstBackendMode::PortableKit => {
            let kit_path = params
                .kit_path
                .as_deref()
                .ok_or_else(|| anyhow!("No .prismkit captured or assigned for '{}'", params.plugin_name))?;
            let resolved = resolve_kit_path(kit_path);
            let kit = load_kit_cached(&resolved)?;
            Ok(VstBackendInstance::Kit(KitPlayer::new(sample_rate, kit)))
        }
    }
}

/// Track-level wrapper that buffers MIDI events for the current sub-block and dispatches them
/// cleanly to whichever backend (`NativeVst3` or `PortableKit`) is currently active.
pub struct VstTrackProcessor {
    backend: VstBackendInstance,
    pending_events: Vec<MidiNoteEvent>,
    scratch_l: Vec<f32>,
    scratch_r: Vec<f32>,
}

impl VstTrackProcessor {
    pub fn empty() -> Self {
        Self {
            backend: VstBackendInstance::Empty,
            pending_events: Vec::with_capacity(64),
            scratch_l: vec![0.0; 1024],
            scratch_r: vec![0.0; 1024],
        }
    }

    pub fn set_backend(&mut self, backend: VstBackendInstance) {
        self.pending_events.clear();
        self.backend = backend;
    }

    pub fn is_loaded(&self) -> bool {
        !matches!(self.backend, VstBackendInstance::Empty)
    }

    pub fn is_pipelined(&self) -> bool {
        matches!(&self.backend, VstBackendInstance::Native(p) if p.is_pipelined())
    }

    pub fn set_transport(&mut self, bpm: f64, ts_num: u8, ts_den: u8) {
        if let VstBackendInstance::Native(p) = &mut self.backend {
            p.set_bpm(bpm);
            p.set_time_sig(ts_num, ts_den);
        }
    }

    pub fn note_on(&mut self, pitch: u8, velocity: f32) {
        self.note_on_at(0, pitch, velocity);
    }

    pub fn note_on_at(&mut self, sample_offset: i32, pitch: u8, velocity: f32) {
        match &mut self.backend {
            VstBackendInstance::Kit(kp) => kp.note_on(pitch, velocity),
            VstBackendInstance::Native(_) => {
                self.pending_events
                    .push(MidiNoteEvent::note_on(sample_offset, pitch, velocity));
            }
            VstBackendInstance::Empty => {}
        }
    }

    pub fn note_off(&mut self, pitch: u8) {
        self.note_off_at(0, pitch);
    }

    pub fn note_off_at(&mut self, sample_offset: i32, pitch: u8) {
        match &mut self.backend {
            VstBackendInstance::Kit(kp) => kp.note_off(pitch),
            VstBackendInstance::Native(_) => {
                self.pending_events
                    .push(MidiNoteEvent::note_off(sample_offset, pitch));
            }
            VstBackendInstance::Empty => {}
        }
    }

    pub fn panic(&mut self) {
        self.pending_events.clear();
        match &mut self.backend {
            VstBackendInstance::Kit(kp) => kp.panic(),
            VstBackendInstance::Native(_) => {
                for p in 0..128u8 {
                    self.pending_events.push(MidiNoteEvent::note_off(0, p));
                }
            }
            VstBackendInstance::Empty => {}
        }
    }

    /// Phase 1 of pipelined parallel real-time audio: dispatch pending MIDI events + block length
    /// to the Proton worker thread so all VST tracks render simultaneously across CPU cores!
    pub fn begin_render_block(&mut self, frames: usize) {
        if frames == 0 {
            return;
        }
        if let VstBackendInstance::Native(plugin) = &mut self.backend
            && plugin.is_pipelined()
        {
            plugin.begin_process(&self.pending_events, frames);
            self.pending_events.clear();
        }
    }

    /// Phase 2 of pipelined parallel real-time audio: collect the rendered block and mix it in.
    pub fn finish_render_block(
        &mut self,
        out_l: &mut [f32],
        out_r: &mut [f32],
        gain_l: f32,
        gain_r: f32,
    ) {
        let n = out_l.len().min(out_r.len());
        if n == 0 {
            return;
        }
        if let VstBackendInstance::Native(plugin) = &mut self.backend
            && plugin.is_pipelined()
        {
            if n > self.scratch_l.len() {
                self.scratch_l.resize(n, 0.0);
                self.scratch_r.resize(n, 0.0);
            }
            plugin.finish_process(&mut self.scratch_l[..n], &mut self.scratch_r[..n]);
            for i in 0..n {
                out_l[i] += self.scratch_l[i] * gain_l;
                out_r[i] += self.scratch_r[i] * gain_r;
            }
            return;
        }
        self.render_block(out_l, out_r, gain_l, gain_r);
    }

    pub fn render_block(
        &mut self,
        out_l: &mut [f32],
        out_r: &mut [f32],
        gain_l: f32,
        gain_r: f32,
    ) {
        let n = out_l.len().min(out_r.len());
        if n == 0 {
            return;
        }
        match &mut self.backend {
            VstBackendInstance::Empty => {
                self.pending_events.clear();
            }
            VstBackendInstance::Kit(kp) => {
                kp.render_block(out_l, out_r, gain_l, gain_r);
            }
            VstBackendInstance::Native(plugin) => {
                if n > self.scratch_l.len() {
                    self.scratch_l.resize(n, 0.0);
                    self.scratch_r.resize(n, 0.0);
                }
                self.scratch_l[..n].fill(0.0);
                self.scratch_r[..n].fill(0.0);
                plugin.process(&self.pending_events, &mut self.scratch_l[..n], &mut self.scratch_r[..n]);
                self.pending_events.clear();
                for i in 0..n {
                    out_l[i] += self.scratch_l[i] * gain_l;
                    out_r[i] += self.scratch_r[i] * gain_r;
                }
            }
        }
    }
}
