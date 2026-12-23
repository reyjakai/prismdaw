pub mod amp_model;
pub mod editor;
pub mod fl_autosample;
pub mod host;
pub mod kit;
pub mod proton_bridge;
pub mod scanner;
pub mod vst2;

pub use amp_model::{
    AmpModelParams, NeuralAmpProcessor, OdinAmpPresetInfo, parse_odin_amp_info,
    patch_vc2_xml_param, train_amp_model_from_pair,
};
pub use editor::{NativeVstEditorWindow, VstEditorHandle, pump_win32_messages};
pub use fl_autosample::{
    FlNativeChannelInfo, FlpNativeScan, capture_flp_all_kits,
    capture_flp_native_channels_to_prismkits, find_fl64_exe, fl_native_kit_slug,
    inspect_flp_native_channels, is_fl_native_generator,
};
pub use host::{MidiNoteEvent, Vst3Plugin};
pub use kit::{KitRegion, PrismKit, capture_native_plugin_to_prismkit, capture_vst3_to_prismkit};
#[cfg(target_os = "linux")]
pub use proton_bridge::ProtonVstPlugin;
pub use proton_bridge::is_windows_plugin_path;
pub use scanner::{ScannedPlugin, resolve_vst3_binary, scan_system_vst3};
pub use vst2::Vst2Plugin;

use anyhow::Result;
use std::path::Path;

/// Unified native plugin wrapper supporting VST3 (`.vst3`), 64-bit VST2 (`.dll`/`.so`),
/// and on Linux: direct Windows VST3/VST2 plugins hosted inside PrismDAW's built-in Proton bridge!
pub enum NativeVstPlugin {
    Vst3(Box<Vst3Plugin>),
    Vst2(Box<Vst2Plugin>),
    #[cfg(target_os = "linux")]
    Proton(Box<ProtonVstPlugin>),
}

impl NativeVstPlugin {
    pub fn load(path: &Path, sample_rate: f64, max_block: usize) -> Result<Self> {
        Self::load_with_mode(path, sample_rate, max_block, false)
    }

    pub fn load_with_mode(
        path: &Path,
        sample_rate: f64,
        max_block: usize,
        offline: bool,
    ) -> Result<Self> {
        #[cfg(target_os = "linux")]
        if is_windows_plugin_path(path) {
            return Ok(Self::Proton(Box::new(ProtonVstPlugin::load_with_mode(
                path,
                sample_rate,
                max_block,
                offline,
            )?)));
        }

        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext == "dll" || ext == "so" {
            Ok(Self::Vst2(Box::new(Vst2Plugin::load_with_mode(
                path,
                sample_rate,
                max_block,
                offline,
            )?)))
        } else {
            Ok(Self::Vst3(Box::new(Vst3Plugin::load_with_mode(
                path,
                sample_rate,
                max_block,
                offline,
            )?)))
        }
    }

    pub fn is_pipelined(&self) -> bool {
        #[cfg(target_os = "linux")]
        if matches!(self, Self::Proton(_)) {
            return true;
        }
        false
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Vst3(p) => p.name(),
            Self::Vst2(p) => p.name(),
            #[cfg(target_os = "linux")]
            Self::Proton(p) => p.name(),
        }
    }

    pub fn set_bpm(&mut self, bpm: f64) {
        match self {
            Self::Vst3(p) => p.set_bpm(bpm),
            Self::Vst2(p) => p.set_bpm(bpm),
            #[cfg(target_os = "linux")]
            Self::Proton(p) => p.set_bpm(bpm),
        }
    }

    pub fn set_time_sig(&mut self, num: u8, den: u8) {
        match self {
            Self::Vst3(p) => p.set_time_sig(num, den),
            Self::Vst2(p) => p.set_time_sig(num, den),
            #[cfg(target_os = "linux")]
            Self::Proton(p) => p.set_time_sig(num, den),
        }
    }

    pub fn set_state(&mut self, state_bytes: &[u8]) -> Result<()> {
        match self {
            Self::Vst3(p) => p.set_state(state_bytes),
            Self::Vst2(p) => p.set_state(state_bytes),
            #[cfg(target_os = "linux")]
            Self::Proton(p) => p.set_state(state_bytes),
        }
    }

    pub fn get_state(&self) -> Result<Vec<u8>> {
        match self {
            Self::Vst3(p) => p.get_state(),
            Self::Vst2(p) => p.get_state(),
            #[cfg(target_os = "linux")]
            Self::Proton(p) => p.get_state(),
        }
    }

    pub fn editor_handle(&self) -> Option<VstEditorHandle> {
        match self {
            Self::Vst3(p) => p.editor_handle(),
            Self::Vst2(p) => p.editor_handle(),
            #[cfg(target_os = "linux")]
            Self::Proton(p) => p.editor_handle(),
        }
    }

    pub fn begin_process(&mut self, events: &[MidiNoteEvent], frames: usize) {
        #[cfg(target_os = "linux")]
        if let Self::Proton(p) = self {
            p.begin_process(events, frames);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (events, frames);
    }

    pub fn finish_process(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
        #[cfg(target_os = "linux")]
        if let Self::Proton(p) = self {
            p.finish_process(out_l, out_r);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (out_l, out_r);
    }

    pub fn process(&mut self, events: &[MidiNoteEvent], out_l: &mut [f32], out_r: &mut [f32]) {
        match self {
            Self::Vst3(p) => p.process(events, out_l, out_r),
            Self::Vst2(p) => p.process(events, out_l, out_r),
            #[cfg(target_os = "linux")]
            Self::Proton(p) => p.process(events, out_l, out_r),
        }
    }
}
