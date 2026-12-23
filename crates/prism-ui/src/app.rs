use crate::browser::{BrowserAction, BrowserDragPayload, BrowserState};
use crate::mixer::{MixerEvent, show_mixer_panel};
use crate::piano_roll::{PianoRollEvent, PianoRollState};
use crate::playlist::{PlaylistEvent, PlaylistState};
use crate::synth_popup::{SynthPopupEvent, show_prism_synth_popup};
use crate::synth_ui::{SynthUiAction, show_instrument_panel};
use crate::theme::{
    self, AMBER, BG_BASE, BG_ELEVATED, BG_PANEL, BG_SURFACE, BG_WELL, BORDER_HAIRLINE,
    BORDER_SUBTLE, CYAN, EMERALD, GOLD, ROSE, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};
use crate::user_data::{
    AppConfig, delete_user_preset, load_user_presets, save_user_preset, user_kits_dir,
};
use egui::{self, Color32, Rect, Vec2};
use prism_core::{
    BuiltinDrum, GlobalVstOverride, InstrumentKind, Pattern, PlaylistClip, PrismSynthParams,
    Project, SamplerParams, Track, VstBackendMode, VstPluginParams, flp, midi,
};
use prism_dsp::{
    AudioCommand, AudioEngine, ExportFormat, ExportOptions, VstBackendInstance, build_vst_backend,
    export_project_audio, load_sample_file,
};
use prism_vst3::{
    NativeVstEditorWindow, NativeVstPlugin, ScannedPlugin, VstEditorHandle, capture_flp_all_kits,
    kit::{CaptureConfig, capture_native_plugin_to_prismkit},
    pump_win32_messages, scan_system_vst3,
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;

/// Cross-platform resident RAM usage (MB) for the current PrismDAW process.
fn current_process_ram_mb() -> Option<f32> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                let kb: f32 = rest.split_whitespace().next()?.parse().ok()?;
                return Some(kb / 1024.0);
            }
        }
        None
    }
    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        #[allow(non_snake_case)]
        struct ProcessMemoryCounters {
            cb: u32,
            PageFaultCount: u32,
            PeakWorkingSetSize: usize,
            WorkingSetSize: usize,
            QuotaPeakPagedPoolUsage: usize,
            QuotaPagedPoolUsage: usize,
            QuotaPeakNonPagedPoolUsage: usize,
            QuotaNonPagedPoolUsage: usize,
            PagefileUsage: usize,
            PeakPagefileUsage: usize,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentProcess() -> *mut std::ffi::c_void;
            fn K32GetProcessMemoryInfo(
                process: *mut std::ffi::c_void,
                ppsmem_counters: *mut ProcessMemoryCounters,
                cb: u32,
            ) -> i32;
        }
        let mut counters = ProcessMemoryCounters {
            cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
            PageFaultCount: 0,
            PeakWorkingSetSize: 0,
            WorkingSetSize: 0,
            QuotaPeakPagedPoolUsage: 0,
            QuotaPagedPoolUsage: 0,
            QuotaPeakNonPagedPoolUsage: 0,
            QuotaNonPagedPoolUsage: 0,
            PagefileUsage: 0,
            PeakPagefileUsage: 0,
        };
        let ok = unsafe {
            K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb)
        };
        if ok != 0 {
            Some(counters.WorkingSetSize as f32 / (1024.0 * 1024.0))
        } else {
            None
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        None
    }
}

const NEW_TRACK_COLORS: [[u8; 3]; 6] = [
    [245, 118, 66],
    [74, 165, 245],
    [175, 118, 240],
    [86, 214, 158],
    [242, 196, 72],
    [232, 76, 88],
];

struct VstLoadJob {
    generation: u64,
    track_id: u64,
    label: String,
    vp: VstPluginParams,
    eff: VstBackendMode,
    sample_rate: f32,
    ordinal: usize,
    total: usize,
}

enum VstHostCmd {
    Load(VstLoadJob),
    OpenEditor {
        track_id: u64,
        handle: VstEditorHandle,
        title: String,
    },
    BringEditorToFront {
        track_id: u64,
    },
    CloseEditor {
        track_id: u64,
    },
    CloseAllEditors,
}

enum BgResult {
    VstLoaded {
        generation: u64,
        track_id: u64,
        label: String,
        ordinal: usize,
        total: usize,
        backend: Result<VstBackendInstance, String>,
    },
    EditorOpened {
        track_id: u64,
        title: String,
        result: Result<(), String>,
    },
    EditorClosed {
        track_id: u64,
        state_bytes: Option<Vec<u8>>,
    },
    KitCaptured {
        track_id: u64,
        kit_path: Result<String, String>,
    },
    FlKitsCaptured {
        flp_path: PathBuf,
        result: Result<usize, String>,
    },
}

/// Dedicated COM STA thread that BOTH loads VST3/VST2 plugins AND owns/pumps all native floating
/// plugin GUI windows (`NativeVstEditorWindow`) on a real Win32 message loop!
/// This keeps PrismDAW's main UI thread 100% non-blocking (never `(Not Responding)` when opening
/// heavy JUCE/EastWest Opus or Kontakt 7 GUIs!) and guarantees perfect COM STA thread affinity.
fn spawn_vst_loader_worker(
    bg_tx: Sender<BgResult>,
    load_gen: Arc<AtomicU64>,
) -> Sender<VstHostCmd> {
    let (cmd_tx, cmd_rx) = mpsc::channel::<VstHostCmd>();
    std::thread::spawn(move || {
        #[cfg(target_os = "windows")]
        {
            #[link(name = "ole32")]
            unsafe extern "system" {
                fn CoInitializeEx(pv_reserved: *mut std::ffi::c_void, dw_co_init: u32) -> i32;
            }
            const COINIT_APARTMENTTHREADED: u32 = 0x2;
            unsafe {
                let _ = CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED);
            }
        }

        let mut open_editors: HashMap<u64, NativeVstEditorWindow> = HashMap::new();
        let mut last_idle_poll = Instant::now();

        loop {
            pump_win32_messages();

            // Drain commands non-blockingly when editors are open; wait briefly otherwise
            let first_cmd = if open_editors.is_empty() {
                match cmd_rx.recv_timeout(std::time::Duration::from_millis(25)) {
                    Ok(c) => Some(c),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            } else {
                match cmd_rx.try_recv() {
                    Ok(c) => Some(c),
                    Err(mpsc::TryRecvError::Empty) => None,
                    Err(mpsc::TryRecvError::Disconnected) => break,
                }
            };

            let mut batch = Vec::new();
            if let Some(c) = first_cmd {
                batch.push(c);
                while let Ok(more) = cmd_rx.try_recv() {
                    batch.push(more);
                }
            }

            for cmd in batch {
                match cmd {
                    VstHostCmd::Load(job) => {
                        if job.generation != load_gen.load(Ordering::Relaxed) {
                            continue;
                        }
                        let res = build_vst_backend(&job.vp, job.eff, job.sample_rate)
                            .map_err(|e| e.to_string());
                        pump_win32_messages();
                        let _ = bg_tx.send(BgResult::VstLoaded {
                            generation: job.generation,
                            track_id: job.track_id,
                            label: job.label,
                            ordinal: job.ordinal,
                            total: job.total,
                            backend: res,
                        });
                    }
                    VstHostCmd::OpenEditor {
                        track_id,
                        handle,
                        title,
                    } => {
                        if let Some(existing) = open_editors.get(&track_id) {
                            existing.bring_to_front();
                            let _ = bg_tx.send(BgResult::EditorOpened {
                                track_id,
                                title,
                                result: Ok(()),
                            });
                        } else {
                            match NativeVstEditorWindow::open(handle, &title) {
                                Ok(win) => {
                                    open_editors.insert(track_id, win);
                                    pump_win32_messages();
                                    let _ = bg_tx.send(BgResult::EditorOpened {
                                        track_id,
                                        title,
                                        result: Ok(()),
                                    });
                                }
                                Err(e) => {
                                    let _ = bg_tx.send(BgResult::EditorOpened {
                                        track_id,
                                        title,
                                        result: Err(e.to_string()),
                                    });
                                }
                            }
                        }
                    }
                    VstHostCmd::BringEditorToFront { track_id } => {
                        if let Some(win) = open_editors.get(&track_id) {
                            win.bring_to_front();
                        }
                    }
                    VstHostCmd::CloseEditor { track_id } => {
                        open_editors.remove(&track_id);
                    }
                    VstHostCmd::CloseAllEditors => {
                        open_editors.clear();
                    }
                }
            }

            // Poll open plugin editors at ~15 Hz (never spamming EFF_EDIT_IDLE at 60 Hz!)
            if !open_editors.is_empty() && last_idle_poll.elapsed().as_millis() >= 65 {
                last_idle_poll = Instant::now();
                let closed_ids: Vec<u64> = open_editors
                    .iter_mut()
                    .filter_map(|(&tid, win)| if win.poll() { None } else { Some(tid) })
                    .collect();
                for tid in closed_ids {
                    if let Some(win) = open_editors.remove(&tid) {
                        let state_bytes = win.capture_state();
                        drop(win);
                        let _ = bg_tx.send(BgResult::EditorClosed {
                            track_id: tid,
                            state_bytes,
                        });
                    }
                }
            }

            if !open_editors.is_empty() {
                std::thread::sleep(std::time::Duration::from_millis(12));
            }
        }
    });
    cmd_tx
}

pub struct PrismApp {
    project: Project,
    engine: AudioEngine,
    active_track_idx: usize,
    active_pattern_id: u64,
    piano_roll: PianoRollState,
    playlist: PlaylistState,
    show_playlist: bool,
    show_mixer: bool,
    follow_playhead: bool,
    status_text: String,
    start_instant: Instant,
    last_ram_poll: Instant,
    cached_ram_mb: Option<f32>,
    current_project_path: Option<PathBuf>,
    scanned_vst3s: Vec<ScannedPlugin>,
    bg_tx: Sender<BgResult>,
    bg_rx: Receiver<BgResult>,
    vst_load_tx: Sender<VstHostCmd>,
    vst_load_gen: Arc<AtomicU64>,
    vst_editor_handles: HashMap<u64, VstEditorHandle>,
    open_vst_editors: HashSet<u64>,
    renaming_track_id: Option<u64>,
    rename_buf: String,
    synth_popup_track_id: Option<u64>,
    synth_popup_preview_key: Option<u8>,
    config: AppConfig,
    show_browser: bool,
    browser: BrowserState,
    user_presets: Vec<PrismSynthParams>,
    save_preset_open: bool,
    save_preset_buf: String,
    dragging_browser: Option<BrowserDragPayload>,
    pub exit_requested: bool,
}

impl PrismApp {
    pub fn new(ctx: &egui::Context) -> Self {
        // Apply unified Prism Obsidian Studio design system
        theme::apply_studio_theme(ctx);

        let config = AppConfig::load();
        let browser = BrowserState::new(&config.browser_folders);
        let user_presets = load_user_presets();

        let project = Project::demo_cyberspace();
        let active_pattern_id = project
            .tracks
            .first()
            .and_then(|t| t.clips.first().map(|c| c.pattern_id))
            .unwrap_or(1);

        let (engine, status) = match AudioEngine::start(project.clone()) {
            Ok(eng) => {
                let msg = format!(
                    "{} ({:.0} BPM) ready on {}  |  Press Space to play!",
                    project.name, project.bpm, eng.device_name
                );
                (eng, msg)
            }
            Err(e) => (
                AudioEngine::dummy(),
                format!("No live audio output ({e}); offline WAV/OGG/MP3 export still works."),
            ),
        };

        let (bg_tx, bg_rx) = mpsc::channel();
        let vst_load_gen = Arc::new(AtomicU64::new(1));
        let vst_load_tx = spawn_vst_loader_worker(bg_tx.clone(), Arc::clone(&vst_load_gen));
        let scanned_vst3s = scan_system_vst3();

        let show_browser = config.show_browser;
        let show_playlist = config.show_playlist;
        let show_mixer = config.show_mixer;

        let mut app = Self {
            project,
            engine,
            active_track_idx: 0,
            active_pattern_id,
            piano_roll: PianoRollState::default(),
            playlist: PlaylistState::default(),
            show_playlist,
            show_mixer,
            follow_playhead: true,
            status_text: status,
            start_instant: Instant::now(),
            last_ram_poll: Instant::now(),
            cached_ram_mb: current_process_ram_mb(),
            current_project_path: None,
            scanned_vst3s,
            bg_tx,
            bg_rx,
            vst_load_tx,
            vst_load_gen,
            vst_editor_handles: HashMap::new(),
            open_vst_editors: HashSet::new(),
            renaming_track_id: None,
            rename_buf: String::new(),
            synth_popup_track_id: None,
            synth_popup_preview_key: None,
            config,
            show_browser,
            browser,
            user_presets,
            save_preset_open: false,
            save_preset_buf: String::new(),
            dragging_browser: None,
            exit_requested: false,
        };

        // Optional CLI argument: `prismdaw path/to/song.flp` or `prismdaw path/to/song.prism.json`
        if let Some(arg) = std::env::args().nth(1) {
            let p = PathBuf::from(arg);
            if p.exists() {
                let ext = p
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if ext == "flp" {
                    app.import_flp_path(&p);
                } else if ext == "json" {
                    app.open_project_path(&p);
                }
            }
        }

        app
    }

    fn close_vst_editor(&mut self, track_id: u64) {
        self.open_vst_editors.remove(&track_id);
        let _ = self.vst_load_tx.send(VstHostCmd::CloseEditor { track_id });
    }

    fn close_all_vst_editors(&mut self) {
        self.open_vst_editors.clear();
        let _ = self.vst_load_tx.send(VstHostCmd::CloseAllEditors);
    }

    fn reload_vst_track_async(&mut self, track_id: u64, vp: VstPluginParams) {
        self.close_vst_editor(track_id);
        self.vst_editor_handles.remove(&track_id);
        let eff = self.project.global_vst_mode.resolve(vp.mode);
        let generation = self.vst_load_gen.load(Ordering::Relaxed);
        let label = format!("{} [{}]", vp.plugin_name, eff.label());
        self.status_text = format!("Loading {label}...");
        let _ = self.vst_load_tx.send(VstHostCmd::Load(VstLoadJob {
            generation,
            track_id,
            label,
            vp,
            eff,
            sample_rate: self.engine.sample_rate,
            ordinal: 1,
            total: 1,
        }));
    }

    fn reload_all_vst_tracks(&mut self) {
        self.close_all_vst_editors();
        self.vst_editor_handles.clear();
        let generation = self.vst_load_gen.fetch_add(1, Ordering::Relaxed) + 1;
        let targets: Vec<(u64, String, VstPluginParams)> = self
            .project
            .tracks
            .iter()
            .filter_map(|t| match &t.instrument {
                InstrumentKind::VstPlugin(v) => Some((t.id, t.name.clone(), v.clone())),
                _ => None,
            })
            .collect();
        let total = targets.len();
        if total == 0 {
            return;
        }
        self.status_text = format!("Loading {total} VST track(s) sequentially...");
        for (i, (tid, tname, vp)) in targets.into_iter().enumerate() {
            let eff = self.project.global_vst_mode.resolve(vp.mode);
            let label = format!("{tname} ({}) [{}]", vp.plugin_name, eff.label());
            let _ = self.vst_load_tx.send(VstHostCmd::Load(VstLoadJob {
                generation,
                track_id: tid,
                label,
                vp,
                eff,
                sample_rate: self.engine.sample_rate,
                ordinal: i + 1,
                total,
            }));
        }
    }

    fn capture_vst_to_kit_async(&mut self, track_id: u64, vp: VstPluginParams) {
        let slug: String = vp
            .plugin_name
            .to_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let kits_dir = user_kits_dir();
        let _ = std::fs::create_dir_all(&kits_dir);
        let out_path = kits_dir.join(format!("{slug}.prismkit"));
        let sr = self.engine.sample_rate as u32;
        let tx = self.bg_tx.clone();
        self.status_text = format!(
            "Auto-sampling '{}' to {} (runs in background)...",
            vp.plugin_name,
            out_path.display()
        );

        std::thread::spawn(move || {
            let res: Result<String, String> = (|| {
                if !std::path::Path::new(&vp.vst3_path).exists() {
                    return Err(format!("Local VST3 not found at '{}'", vp.vst3_path));
                }
                let mut plugin =
                    NativeVstPlugin::load(std::path::Path::new(&vp.vst3_path), sr as f64, 512)
                        .map_err(|e| e.to_string())?;
                if let Some(state_bytes) = vp.decode_state_bytes() {
                    let _ = plugin.set_state(&state_bytes);
                }
                let cfg = if vp.is_drum_kit {
                    CaptureConfig::drum_kit(&vp.plugin_name)
                } else if vp.plugin_name.to_lowercase().contains("odin") {
                    CaptureConfig::odin_iii(&vp.plugin_name, vec![13, 14, 15, 22, 26, 29, 32])
                } else {
                    CaptureConfig::melodic(&vp.plugin_name, 36, 84, 2)
                };
                let kit =
                    capture_native_plugin_to_prismkit(&mut plugin, &cfg).map_err(|e| e.to_string())?;
                kit.save(&out_path).map_err(|e| e.to_string())?;
                Ok(out_path.to_string_lossy().to_string())
            })();
            let _ = tx.send(BgResult::KitCaptured {
                track_id,
                kit_path: res,
            });
        });
    }

    fn poll_bg_results(&mut self) {
        let mut need_sync = false;
        while let Ok(msg) = self.bg_rx.try_recv() {
            match msg {
                BgResult::VstLoaded {
                    generation,
                    track_id,
                    label,
                    ordinal,
                    total,
                    backend,
                } => {
                    if generation != self.vst_load_gen.load(Ordering::Relaxed) {
                        continue;
                    }
                    match backend {
                        Ok(inst) => {
                            if let Some(h) = inst.editor_handle() {
                                self.vst_editor_handles.insert(track_id, h);
                            } else {
                                self.vst_editor_handles.remove(&track_id);
                            }
                            self.engine.send(AudioCommand::SetVstBackend {
                                track_id,
                                backend: Box::new(inst),
                            });
                            self.status_text = if total > 1 {
                                format!("Loaded ({ordinal}/{total}): {label}")
                            } else {
                                format!("Loaded {label}")
                            };
                        }
                        Err(e) => {
                            self.vst_editor_handles.remove(&track_id);
                            self.status_text = format!("Failed loading {label}: {e}");
                        }
                    }
                }
                BgResult::EditorOpened {
                    track_id,
                    title,
                    result,
                } => match result {
                    Ok(()) => {
                        self.open_vst_editors.insert(track_id);
                        self.status_text = format!("Opened native plugin GUI: {title}");
                    }
                    Err(e) => {
                        self.open_vst_editors.remove(&track_id);
                        self.status_text = format!("Could not open plugin GUI: {e}");
                    }
                },
                BgResult::EditorClosed {
                    track_id,
                    state_bytes,
                } => {
                    self.open_vst_editors.remove(&track_id);
                    if let Some(bytes) = state_bytes
                        && !bytes.is_empty()
                        && let Some(track) =
                            self.project.tracks.iter_mut().find(|t| t.id == track_id)
                        && let InstrumentKind::VstPlugin(vp) = &mut track.instrument
                    {
                        vp.vst3_state_hex = Some(VstPluginParams::encode_state_hex(&bytes));
                        need_sync = true;
                        self.status_text = "Closed plugin GUI & saved updated preset state.".into();
                    }
                }
                BgResult::KitCaptured { track_id, kit_path } => match kit_path {
                    Ok(kp) => {
                        let mut reload_spec = None;
                        if let Some(t) = self.project.tracks.iter_mut().find(|t| t.id == track_id)
                            && let InstrumentKind::VstPlugin(vp) = &mut t.instrument
                        {
                            vp.kit_path = Some(kp.clone());
                            vp.mode = VstBackendMode::PortableKit;
                            reload_spec = Some(vp.clone());
                            need_sync = true;
                        }
                        self.browser.refresh(&self.config.browser_folders);
                        self.status_text = format!("Captured portable .prismkit -> {kp}");
                        if let Some(vp) = reload_spec {
                            self.reload_vst_track_async(track_id, vp);
                        }
                    }
                    Err(e) => {
                        self.status_text = format!("Capture .prismkit failed: {e}");
                    }
                },
                BgResult::FlKitsCaptured { flp_path, result } => match result {
                    Ok(count) => {
                        self.browser.refresh(&self.config.browser_folders);
                        self.import_flp_path(&flp_path);
                        self.status_text = format!(
                            "Captured {count} FL-native .prismkit(s) via FL64.exe & loaded '{}'!",
                            self.project.name
                        );
                    }
                    Err(e) => {
                        self.status_text = format!("FL-native capture failed: {e}");
                    }
                },
            }
        }
        if need_sync {
            self.sync_project();
        }
    }

    fn sync_project(&mut self) {
        self.engine
            .send(AudioCommand::UpdateProject(Box::new(self.project.clone())));
    }

    fn ensure_valid_selection(&mut self) {
        if self.project.tracks.is_empty() {
            self.active_track_idx = 0;
            return;
        }
        if self.active_track_idx >= self.project.tracks.len() {
            self.active_track_idx = self.project.tracks.len() - 1;
        }
        if self.project.pattern(self.active_pattern_id).is_none() {
            self.active_pattern_id = self.project.tracks[self.active_track_idx]
                .clips
                .first()
                .map(|c| c.pattern_id)
                .or_else(|| self.project.patterns.first().map(|p| p.id))
                .unwrap_or(1);
        }
    }

    fn select_track(&mut self, idx: usize) {
        if idx < self.project.tracks.len() {
            if self.active_track_idx != idx {
                self.piano_roll.selected_notes.clear();
            }
            self.active_track_idx = idx;
            if let Some(clip) = self.project.tracks[idx].clips.first() {
                self.active_pattern_id = clip.pattern_id;
            }
        }
    }

    fn apply_browser_payload_to_track(&mut self, track_idx: usize, payload: BrowserDragPayload) {
        if track_idx >= self.project.tracks.len() {
            return;
        }
        self.select_track(track_idx);
        let tid = self.project.tracks[track_idx].id;
        match payload {
            BrowserDragPayload::Sample(path) => match load_sample_file(&path) {
                Ok(loaded) => {
                    self.close_vst_editor(tid);
                    self.vst_editor_handles.remove(&tid);
                    let mut tname = String::new();
                    if let Some(track) = self.project.tracks.get_mut(track_idx) {
                        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                            track.name = stem.to_string();
                        }
                        let mut sp = match &track.instrument {
                            InstrumentKind::Sampler(existing) => existing.clone(),
                            _ => SamplerParams::drum(BuiltinDrum::Kick, None),
                        };
                        sp.sample_path = Some(loaded.path.clone());
                        track.instrument = InstrumentKind::Sampler(sp);
                        tname = track.name.clone();
                    }
                    self.sync_project();
                    self.engine.send(AudioCommand::SetLoadedSample {
                        track_id: tid,
                        sample: Some(Arc::clone(&loaded)),
                    });
                    self.engine.send(AudioCommand::PreviewOneShot {
                        sample: Some(loaded),
                        drum: BuiltinDrum::Kick,
                    });
                    self.status_text = format!(
                        "Replaced track '{}' with sample: {}",
                        tname,
                        path.file_name()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_default()
                    );
                }
                Err(e) => {
                    self.status_text = format!("Sample load error: {e}");
                }
            },
            BrowserDragPayload::BuiltinDrum(drum) => {
                self.close_vst_editor(tid);
                self.vst_editor_handles.remove(&tid);
                if let Some(track) = self.project.tracks.get_mut(track_idx) {
                    track.name = drum.label().to_string();
                    let mut sp = match &track.instrument {
                        InstrumentKind::Sampler(existing) => existing.clone(),
                        _ => SamplerParams::drum(drum, None),
                    };
                    sp.builtin_drum = drum;
                    sp.sample_path = None;
                    track.instrument = InstrumentKind::Sampler(sp);
                }
                self.sync_project();
                self.engine.send(AudioCommand::SetLoadedSample {
                    track_id: tid,
                    sample: None,
                });
                self.engine.send(AudioCommand::PreviewOneShot {
                    sample: None,
                    drum,
                });
                self.status_text = format!("Replaced track with built-in drum: {}", drum.label());
            }
            BrowserDragPayload::SynthPreset(preset) => {
                self.close_vst_editor(tid);
                self.vst_editor_handles.remove(&tid);
                let pname = preset.preset_name.clone();
                let mut tname = String::new();
                if let Some(track) = self.project.tracks.get_mut(track_idx) {
                    tname = track.name.clone();
                    track.instrument = InstrumentKind::PrismSynth(preset);
                }
                self.sync_project();
                self.status_text = format!("Applied PrismSynth preset '{pname}' to '{tname}'");
            }
            BrowserDragPayload::Kit(path) => {
                self.close_vst_editor(tid);
                self.vst_editor_handles.remove(&tid);
                let kit_name = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("PrismKit")
                    .to_string();
                let vp = VstPluginParams {
                    plugin_name: kit_name.clone(),
                    vst3_path: String::new(),
                    mode: VstBackendMode::PortableKit,
                    kit_path: Some(path.to_string_lossy().to_string()),
                    is_drum_kit: kit_name.to_lowercase().contains("drum"),
                    vst3_state_hex: None,
                };
                if let Some(track) = self.project.tracks.get_mut(track_idx) {
                    track.name = kit_name.clone();
                    track.instrument = InstrumentKind::VstPlugin(vp.clone());
                }
                self.sync_project();
                self.reload_vst_track_async(tid, vp);
                self.status_text = format!("Loaded portable kit '{kit_name}'");
            }
        }
    }

    fn add_track_with_browser_payload(&mut self, payload: BrowserDragPayload) {
        let is_drum = matches!(
            payload,
            BrowserDragPayload::Sample(_) | BrowserDragPayload::BuiltinDrum(_)
        );
        self.add_track(is_drum);
        let idx = self.active_track_idx;
        self.apply_browser_payload_to_track(idx, payload);
    }

    fn reveal_in_explorer(&mut self, path: &std::path::Path) {
        #[cfg(target_os = "windows")]
        {
            let _ = std::process::Command::new("explorer")
                .arg(format!("/select,{}", path.display()))
                .spawn();
        }
        #[cfg(target_os = "linux")]
        {
            if let Some(parent) = path.parent() {
                let _ = std::process::Command::new("xdg-open").arg(parent).spawn();
            }
        }
        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("open")
                .arg("-R")
                .arg(path)
                .spawn();
        }
        self.status_text = format!("Opened location: {}", path.display());
    }

    fn add_vst_track(&mut self) {
        let count = self.project.tracks.len();
        let color = NEW_TRACK_COLORS[count % NEW_TRACK_COLORS.len()];
        let (pname, ppath, is_drum) = if let Some(first) = self
            .scanned_vst3s
            .iter()
            .find(|p| p.name.to_lowercase().contains("odin"))
            .or_else(|| self.scanned_vst3s.first())
        {
            (
                first.name.clone(),
                first.path.to_string_lossy().to_string(),
                first.name.to_lowercase().contains("drum"),
            )
        } else {
            (
                "Odin III".into(),
                r"C:\Program Files\Common Files\VST3\Odin III.vst3".into(),
                false,
            )
        };
        let mode = if std::path::Path::new(&ppath).exists() {
            VstBackendMode::NativeVst3
        } else {
            VstBackendMode::PortableKit
        };
        let vp = VstPluginParams {
            plugin_name: pname.clone(),
            vst3_path: ppath,
            kit_path: None,
            is_drum_kit: is_drum,
            mode,
            vst3_state_hex: None,
        };
        let pat_id = self.project.alloc_id();
        self.project
            .patterns
            .push(Pattern::new(pat_id, format!("{pname} Pat"), 16.0));
        let clip_id = self.project.alloc_id();
        let track_id = self.project.alloc_id();
        self.project.tracks.push(Track {
            id: track_id,
            name: pname,
            color,
            instrument: InstrumentKind::VstPlugin(vp.clone()),
            volume: 0.78,
            pan: 0.0,
            mute: false,
            solo: false,
            fx: prism_core::TrackFxParams::default(),
            clips: vec![PlaylistClip {
                id: clip_id,
                pattern_id: pat_id,
                start_beat: 0.0,
                length_beats: 16.0,
            }],
        });
        self.active_track_idx = self.project.tracks.len() - 1;
        self.active_pattern_id = pat_id;
        self.sync_project();
        self.reload_vst_track_async(track_id, vp);
    }

    fn add_track(&mut self, is_sampler: bool) {
        let count = self.project.tracks.len();
        let color = NEW_TRACK_COLORS[count % NEW_TRACK_COLORS.len()];
        let name = if is_sampler {
            format!("Drum {}", count + 1)
        } else {
            format!("Prism {}", count + 1)
        };
        let instrument = if is_sampler {
            InstrumentKind::Sampler(SamplerParams::drum(BuiltinDrum::Snare, None))
        } else {
            InstrumentKind::PrismSynth(PrismSynthParams::preset_truckin_lead())
        };

        let pat_id = self.project.alloc_id();
        self.project
            .patterns
            .push(Pattern::new(pat_id, format!("{name} Pat"), 16.0));
        let clip_id = self.project.alloc_id();
        let track_id = self.project.alloc_id();
        self.project.tracks.push(Track {
            id: track_id,
            name,
            color,
            instrument,
            volume: 0.80,
            pan: 0.0,
            mute: false,
            solo: false,
            fx: prism_core::TrackFxParams::default(),
            clips: vec![PlaylistClip {
                id: clip_id,
                pattern_id: pat_id,
                start_beat: 0.0,
                length_beats: 16.0,
            }],
        });
        self.active_track_idx = self.project.tracks.len() - 1;
        self.active_pattern_id = pat_id;
        self.sync_project();
    }

    fn do_export_audio(&mut self, format: ExportFormat) {
        let (ext, filter_name) = match format {
            ExportFormat::Wav24 => ("wav", "WAV Audio (24-bit)"),
            ExportFormat::OggVorbis => ("ogg", "OGG Vorbis"),
            ExportFormat::Mp3 => ("mp3", "MP3 Audio (320 kbps)"),
        };
        let default_file = format!("{}.{ext}", self.project.name.replace(' ', "_"));
        if let Some(path) = rfd::FileDialog::new()
            .set_file_name(&default_file)
            .add_filter(filter_name, &[ext])
            .save_file()
        {
            let opts = ExportOptions {
                format,
                sample_rate: 44100,
                tail_seconds: 1.5,
            };
            match export_project_audio(&self.project, &path, opts) {
                Ok(()) => {
                    self.status_text = format!("Exported {filter_name}: {}", path.display());
                }
                Err(e) => {
                    self.status_text = format!("Export failed: {e}");
                }
            }
        }
    }

    fn import_flp_path(&mut self, path: &std::path::Path) {
        match flp::import_flp_file(path) {
            Ok(proj) => {
                let count = proj.tracks.len();
                let notes: usize = proj.patterns.iter().map(|p| p.notes.len()).sum();
                self.engine.send(AudioCommand::StopAndRewind);
                self.project = proj;
                self.active_track_idx = 0;
                self.ensure_valid_selection();
                self.current_project_path = None;
                self.sync_project();
                self.reload_all_vst_tracks();
                self.status_text = format!(
                    "Imported FLP ({count} tracks, {notes} notes, {:.1} BPM): {}",
                    self.project.bpm,
                    path.display()
                );
            }
            Err(e) => {
                self.status_text = format!("FLP import error: {e}");
            }
        }
    }

    fn do_import_flp(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("FL Studio Project", &["flp"])
            .pick_file()
        {
            self.import_flp_path(&path);
        }
    }

    fn capture_flp_kits_path(&mut self, path: PathBuf) {
        self.status_text = format!(
            "Auto-capturing Harmor / FL-native & VST kits via FL64.exe for {}...",
            path.file_name().and_then(|s| s.to_str()).unwrap_or(".flp")
        );
        let tx = self.bg_tx.clone();
        let kits_dir = user_kits_dir();
        std::thread::spawn(move || {
            let _ = std::fs::create_dir_all(&kits_dir);
            let res = capture_flp_all_kits(&path, &kits_dir, false)
                .map(|v| v.len())
                .map_err(|e| e.to_string());
            let _ = tx.send(BgResult::FlKitsCaptured {
                flp_path: path,
                result: res,
            });
        });
    }

    fn do_capture_fl_native_kits(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("FL Studio Project", &["flp"])
            .pick_file()
        {
            self.capture_flp_kits_path(path);
        }
    }

    pub fn update_window_state(&mut self, maximized: bool, width: u32, height: u32) {
        self.config.window_maximized = maximized;
        if !maximized && width >= 960 && height >= 620 {
            self.config.window_width = width;
            self.config.window_height = height;
        }
    }

    pub fn save_window_state(&mut self, maximized: bool, width: u32, height: u32) {
        self.update_window_state(maximized, width, height);
        self.persist_config();
    }

    fn persist_config(&mut self) {
        self.config.show_browser = self.show_browser;
        self.config.show_playlist = self.show_playlist;
        self.config.show_mixer = self.show_mixer;
        self.config.save();
    }

    fn save_user_preset_for_track(&mut self, track_id: u64, name: String) {
        let mut to_save = None;
        if let Some(track) = self.project.tracks.iter_mut().find(|t| t.id == track_id)
            && let InstrumentKind::PrismSynth(params) = &mut track.instrument
        {
            let mut copy = params.clone();
            copy.preset_name = name.trim().to_string();
            to_save = Some(copy);
        }
        if let Some(copy) = to_save {
            match save_user_preset(&copy) {
                Ok(path) => {
                    if let Some(track) = self.project.tracks.iter_mut().find(|t| t.id == track_id)
                        && let InstrumentKind::PrismSynth(params) = &mut track.instrument
                    {
                        params.preset_name = copy.preset_name.clone();
                    }
                    self.user_presets = load_user_presets();
                    self.sync_project();
                    self.status_text = format!(
                        "Saved preset '{}' -> {}",
                        copy.preset_name,
                        path.display()
                    );
                }
                Err(e) => {
                    self.status_text = e;
                }
            }
        }
    }

    fn delete_user_preset_by_name(&mut self, name: &str) {
        match delete_user_preset(name) {
            Ok(()) => {
                self.user_presets = load_user_presets();
                self.status_text = format!("Deleted user preset '{name}'.");
            }
            Err(e) => {
                self.status_text = e;
            }
        }
    }

    fn import_midi_path(&mut self, path: &std::path::Path) {
        match midi::import_midi_file(path) {
            Ok(proj) => {
                let count = proj.tracks.len();
                self.engine.send(AudioCommand::StopAndRewind);
                self.project = proj;
                self.active_track_idx = 0;
                self.active_pattern_id = self
                    .project
                    .tracks
                    .first()
                    .and_then(|t| t.clips.first().map(|c| c.pattern_id))
                    .unwrap_or(1);
                self.current_project_path = None;
                self.sync_project();
                self.status_text = format!(
                    "Imported MIDI ({count} tracks, {:.1} BPM): {}",
                    self.project.bpm,
                    path.display()
                );
            }
            Err(e) => {
                self.status_text = format!("MIDI import error: {e}");
            }
        }
    }

    fn do_import_midi(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Standard MIDI File", &["mid", "midi"])
            .pick_file()
        {
            self.import_midi_path(&path);
        }
    }

    fn do_export_midi(&mut self) {
        let default_file = format!("{}.mid", self.project.name.replace(' ', "_"));
        if let Some(path) = rfd::FileDialog::new()
            .set_file_name(&default_file)
            .add_filter("Standard MIDI File", &["mid"])
            .save_file()
        {
            match midi::export_midi_file(&self.project, &path) {
                Ok(()) => self.status_text = format!("Exported MIDI: {}", path.display()),
                Err(e) => self.status_text = format!("MIDI export error: {e}"),
            }
        }
    }

    fn open_vst_editor(&mut self, track_id: u64) {
        if self.open_vst_editors.contains(&track_id) {
            let _ = self
                .vst_load_tx
                .send(VstHostCmd::BringEditorToFront { track_id });
            return;
        }
        let Some(handle) = self.vst_editor_handles.get(&track_id).cloned() else {
            self.status_text = "Native VST plugin is still loading (or in Portable Kit mode).".into();
            return;
        };
        let title = self
            .project
            .tracks
            .iter()
            .find(|t| t.id == track_id)
            .map(|t| match &t.instrument {
                InstrumentKind::VstPlugin(v) => format!("{} — {} (PrismDAW)", t.name, v.plugin_name),
                _ => format!("{} (PrismDAW)", t.name),
            })
            .unwrap_or_else(|| "VST Plugin Editor (PrismDAW)".into());
        self.status_text = format!("Opening native plugin GUI: {title}...");
        let _ = self.vst_load_tx.send(VstHostCmd::OpenEditor {
            track_id,
            handle,
            title,
        });
    }

    fn sync_vst_state(&mut self, track_id: u64) -> bool {
        let Some(handle) = self.vst_editor_handles.get(&track_id) else {
            return false;
        };
        if let Some(bytes) = handle.capture_state()
            && !bytes.is_empty()
            && let Some(track) = self.project.tracks.iter_mut().find(|t| t.id == track_id)
            && let InstrumentKind::VstPlugin(vp) = &mut track.instrument
        {
            vp.vst3_state_hex = Some(VstPluginParams::encode_state_hex(&bytes));
            return true;
        }
        false
    }

    fn sync_all_vst_states(&mut self) {
        let ids: Vec<u64> = self.vst_editor_handles.keys().copied().collect();
        for id in ids {
            let _ = self.sync_vst_state(id);
        }
    }

    fn do_new_project(&mut self) {
        self.close_all_vst_editors();
        self.vst_editor_handles.clear();
        self.renaming_track_id = None;
        self.engine.send(AudioCommand::StopAndRewind);
        self.project = Project::new_empty();
        self.active_track_idx = 0;
        self.current_project_path = None;
        self.ensure_valid_selection();
        self.sync_project();
        self.status_text = "Created new empty project.".into();
    }

    fn do_save_project(&mut self) {
        self.sync_all_vst_states();
        let default_file = format!("{}.prism.json", self.project.name.replace(' ', "_"));
        let target = self.current_project_path.clone().or_else(|| {
            rfd::FileDialog::new()
                .set_file_name(&default_file)
                .add_filter("PrismDAW Project", &["json"])
                .save_file()
        });
        if let Some(path) = target {
            match serde_json::to_string_pretty(&self.project) {
                Ok(json) => match std::fs::write(&path, json) {
                    Ok(()) => {
                        self.current_project_path = Some(path.clone());
                        self.status_text = format!("Saved project: {}", path.display());
                    }
                    Err(e) => self.status_text = format!("Save error: {e}"),
                },
                Err(e) => self.status_text = format!("Serialize error: {e}"),
            }
        }
    }

    fn do_save_project_as(&mut self) {
        self.current_project_path = None;
        self.do_save_project();
    }

    fn open_project_path(&mut self, path: &std::path::Path) {
        match std::fs::read_to_string(path)
            .and_then(|s| serde_json::from_str::<Project>(&s).map_err(std::io::Error::other))
        {
            Ok(proj) => {
                self.engine.send(AudioCommand::StopAndRewind);
                self.project = proj;
                self.active_track_idx = 0;
                self.ensure_valid_selection();
                self.current_project_path = Some(path.to_path_buf());
                self.sync_project();
                self.reload_all_vst_tracks();
                self.status_text = format!("Opened project: {}", path.display());
            }
            Err(e) => self.status_text = format!("Open error: {e}"),
        }
    }

    fn do_open_project(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("PrismDAW Project", &["json"])
            .pick_file()
        {
            self.open_project_path(&path);
        }
    }
}

impl PrismApp {
    #[cfg(test)]
    pub fn open_active_synth_popup(&mut self) {
        if let Some(t) = self.project.tracks.get(self.active_track_idx)
            && matches!(t.instrument, InstrumentKind::PrismSynth(_))
        {
            self.synth_popup_track_id = Some(t.id);
        }
    }

    pub fn ui(&mut self, ctx: &egui::Context) {
        self.poll_bg_results();
        let playing = self.engine.is_playing();
        let playhead_beat = self.engine.playhead_beat();
        let (peak_l, peak_r) = self.engine.master_peaks();

        // Keep UI silky 60 FPS during playback (2ms multi-threaded renderer!), responsive for VST GUIs, and idle-quiet
        let repaint_ms = if playing {
            16
        } else if !self.open_vst_editors.is_empty() {
            33
        } else {
            250
        };
        ctx.request_repaint_after(std::time::Duration::from_millis(repaint_ms));

        // Global FL-style keyboard shortcuts (when not typing in a text box)
        if !ctx.wants_keyboard_input() {
            if ctx.input(|i| i.key_pressed(egui::Key::Space)) {
                self.engine.send(AudioCommand::SetPlaying(!playing));
            }
            if ctx.input(|i| (i.modifiers.ctrl || i.modifiers.command) && i.key_pressed(egui::Key::N)) {
                self.do_new_project();
            }
            if ctx.input(|i| (i.modifiers.ctrl || i.modifiers.command) && i.key_pressed(egui::Key::O)) {
                self.do_open_project();
            }
            if ctx.input(|i| (i.modifiers.ctrl || i.modifiers.command) && i.key_pressed(egui::Key::I)) {
                self.do_import_flp();
            }
            if ctx.input(|i| (i.modifiers.ctrl || i.modifiers.command) && i.key_pressed(egui::Key::S)) {
                if ctx.input(|i| i.modifiers.shift) {
                    self.do_save_project_as();
                } else {
                    self.do_save_project();
                }
            }
            if ctx.input(|i| i.key_pressed(egui::Key::F2))
                && let Some(t) = self.project.tracks.get(self.active_track_idx)
            {
                self.renaming_track_id = Some(t.id);
                self.rename_buf = t.name.clone();
            }
        }

        // --- UNIFIED STUDIO HEADER BAR (Brand + Menus + Vector Transport + Hardware LCD + View Dock) ---
        egui::TopBottomPanel::top("studio_header")
            .frame(
                egui::Frame::NONE
                    .fill(BG_PANEL)
                    .inner_margin(egui::Margin::symmetric(12, 7)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    theme::draw_prism_brand(ui);

                    // Subtle vertical hairline divider
                    let (div1, _) = ui.allocate_exact_size(Vec2::new(1.0, 18.0), egui::Sense::hover());
                    ui.painter().rect_filled(div1, 0.0, BORDER_SUBTLE);

                    // Clean integrated Menu buttons directly in horizontal bar (never use menu::bar here since it takes full width!)
                    ui.scope(|ui| {
                        ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                        ui.visuals_mut().widgets.inactive.bg_fill = Color32::TRANSPARENT;
                        ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::NONE;
                        ui.spacing_mut().item_spacing.x = 2.0;
                        ui.menu_button(egui::RichText::new("File").size(12.0).color(TEXT_SECONDARY), |ui| {
                            if ui.button("New Project  (Ctrl+N)").clicked() {
                                self.do_new_project();
                                ui.close_menu();
                            }
                            if ui.button("Open Project (.prism.json)...  (Ctrl+O)").clicked() {
                                self.do_open_project();
                                ui.close_menu();
                            }
                            if ui.button("Save Project  (Ctrl+S)").clicked() {
                                self.do_save_project();
                                ui.close_menu();
                            }
                            if ui.button("Save Project As...  (Ctrl+Shift+S)").clicked() {
                                self.do_save_project_as();
                                ui.close_menu();
                            }
                            ui.separator();
                            if ui.button("Import FL Studio Project (.flp)...  (Ctrl+I)").clicked() {
                                self.do_import_flp();
                                ui.close_menu();
                            }
                            if ui.button("Import & Capture Portable Kits (.flp)...").clicked() {
                                self.do_capture_fl_native_kits();
                                ui.close_menu();
                            }
                            ui.separator();
                            if ui.button("Import MIDI (.mid)...").clicked() {
                                self.do_import_midi();
                                ui.close_menu();
                            }
                            if ui.button("Export MIDI (.mid)...").clicked() {
                                self.do_export_midi();
                                ui.close_menu();
                            }
                            ui.separator();
                            ui.menu_button("Export Audio", |ui| {
                                if ui.button("WAV (24-bit)...").clicked() {
                                    self.do_export_audio(ExportFormat::Wav24);
                                    ui.close_menu();
                                }
                                if ui.button("OGG Vorbis...").clicked() {
                                    self.do_export_audio(ExportFormat::OggVorbis);
                                    ui.close_menu();
                                }
                                if ui.button("MP3 (320 kbps)...").clicked() {
                                    self.do_export_audio(ExportFormat::Mp3);
                                    ui.close_menu();
                                }
                            });
                            ui.separator();
                            ui.menu_button("Example Songs", |ui| {
                                if ui.button("Cyberspace — DP3Softworks (140 BPM)").clicked() {
                                    self.close_all_vst_editors();
                                    self.vst_editor_handles.clear();
                                    self.engine.send(AudioCommand::StopAndRewind);
                                    self.project = Project::demo_cyberspace();
                                    self.active_track_idx = 0;
                                    self.current_project_path = None;
                                    self.ensure_valid_selection();
                                    self.sync_project();
                                    self.status_text = format!(
                                        "Loaded '{}' ({:.0} BPM) — Press Space to play!",
                                        self.project.name, self.project.bpm
                                    );
                                    ui.close_menu();
                                }
                                if ui.button("Prism Demo (124 BPM)").clicked() {
                                    self.close_all_vst_editors();
                                    self.vst_editor_handles.clear();
                                    self.engine.send(AudioCommand::StopAndRewind);
                                    self.project = Project::demo_project();
                                    self.active_track_idx = 0;
                                    self.current_project_path = None;
                                    self.ensure_valid_selection();
                                    self.sync_project();
                                    self.status_text = format!(
                                        "Loaded '{}' ({:.0} BPM) — Press Space to play!",
                                        self.project.name, self.project.bpm
                                    );
                                    ui.close_menu();
                                }
                            });
                            ui.separator();
                            if ui.button("Exit").clicked() {
                                self.close_all_vst_editors();
                                self.exit_requested = true;
                                ui.close_menu();
                            }
                        });

                        ui.menu_button(egui::RichText::new("Add").size(12.0).color(TEXT_SECONDARY), |ui| {
                            if ui.button("PrismSynth Track").clicked() {
                                self.add_track(false);
                                ui.close_menu();
                            }
                            if ui.button("Sampler / Drum Track").clicked() {
                                self.add_track(true);
                                ui.close_menu();
                            }
                            if ui.button("VST3 / VST2 Plugin Track").clicked() {
                                self.add_vst_track();
                                ui.close_menu();
                            }
                        });

                        ui.menu_button(egui::RichText::new("View").size(12.0).color(TEXT_SECONDARY), |ui| {
                            let mut view_changed = false;
                            view_changed |= ui.checkbox(&mut self.show_browser, "Browser Sidebar").changed();
                            view_changed |= ui.checkbox(&mut self.show_playlist, "Playlist").changed();
                            view_changed |= ui.checkbox(&mut self.show_mixer, "Mixer Console").changed();
                            ui.checkbox(&mut self.follow_playhead, "Follow Playhead");
                            if view_changed {
                                self.persist_config();
                            }
                        });
                    });

                    let (div2, _) = ui.allocate_exact_size(Vec2::new(1.0, 18.0), egui::Sense::hover());
                    ui.painter().rect_filled(div2, 0.0, BORDER_SUBTLE);

                    // Vector Transport Cluster (Play/Pause, Stop, Loop + Bars)
                    let mut proj_dirty = false;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if theme::transport_play_button(ui, playing).clicked() {
                            self.engine.send(AudioCommand::SetPlaying(!playing));
                        }
                        if theme::transport_stop_button(ui).clicked() {
                            self.engine.send(AudioCommand::StopAndRewind);
                        }
                        proj_dirty |= theme::transport_loop_button(ui, &mut self.project.loop_enabled);
                        if self.project.loop_enabled {
                            let mut bars =
                                (self.project.loop_end_beat / 4.0).round().max(1.0) as i32;
                            if ui
                                .add(
                                    egui::DragValue::new(&mut bars)
                                        .range(1..=512)
                                        .suffix(" bars"),
                                )
                                .on_hover_text("Loop length in bars")
                                .changed()
                            {
                                self.project.loop_end_beat = bars as f64 * 4.0;
                                proj_dirty = true;
                            }
                        }
                    });

                    // Recessed Studio Hardware LCD (BPM + Bar:Beat:Sub + Calm 14-seg Stereo VU)
                    egui::Frame::NONE
                        .fill(BG_WELL)
                        .corner_radius(egui::CornerRadius::same(5))
                        .inner_margin(egui::Margin::symmetric(10, 3))
                        .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                ui.label(
                                    egui::RichText::new("BPM")
                                        .size(9.5)
                                        .strong()
                                        .color(TEXT_MUTED),
                                );
                                if ui
                                    .add(
                                        egui::DragValue::new(&mut self.project.bpm)
                                            .speed(0.5)
                                            .range(20.0..=522.0)
                                            .fixed_decimals(1),
                                    )
                                    .changed()
                                {
                                    proj_dirty = true;
                                }

                                let (lcd_sep, _) = ui.allocate_exact_size(Vec2::new(1.0, 14.0), egui::Sense::hover());
                                ui.painter().rect_filled(lcd_sep, 0.0, BORDER_HAIRLINE);

                                let bar = (playhead_beat / 4.0).floor() as i32 + 1;
                                let beat = (playhead_beat % 4.0).floor() as i32 + 1;
                                let sub = ((playhead_beat.fract() * 4.0).floor() as i32) + 1;
                                ui.label(
                                    egui::RichText::new(format!("{bar:02}:{beat}:{sub}"))
                                        .monospace()
                                        .strong()
                                        .size(13.5)
                                        .color(if playing { EMERALD } else { TEXT_PRIMARY }),
                                );

                                theme::segmented_vu_meter(
                                    ui,
                                    peak_l,
                                    peak_r,
                                    Vec2::new(76.0, 14.0),
                                    true,
                                );
                            });
                        });

                    let mut vst_mode_changed = false;
                    egui::ComboBox::from_id_salt("global_vst_mode")
                        .width(106.0)
                        .selected_text(self.project.global_vst_mode.label())
                        .show_ui(ui, |ui| {
                            for m in [
                                GlobalVstOverride::PerTrack,
                                GlobalVstOverride::ForceNativeVst3,
                                GlobalVstOverride::ForcePortableKit,
                            ] {
                                if ui
                                    .selectable_value(&mut self.project.global_vst_mode, m, m.label())
                                    .changed()
                                {
                                    vst_mode_changed = true;
                                }
                            }
                        });
                    if vst_mode_changed {
                        proj_dirty = true;
                        self.reload_all_vst_tracks();
                    }

                    // Right-side Calm Unified Segmented View Dock (zero rainbow candy pills!)
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let mut view_changed = false;

                        egui::Frame::NONE
                            .fill(BG_WELL)
                            .corner_radius(egui::CornerRadius::same(5))
                            .inner_margin(egui::Margin::symmetric(3, 2))
                            .stroke(egui::Stroke::new(0.8_f32, BORDER_SUBTLE))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 2.0;
                                    view_changed |= theme::segment_toggle(
                                        ui,
                                        "Browser",
                                        &mut self.show_browser,
                                        Some(TEXT_PRIMARY),
                                        Some("Toggle Browser sidebar"),
                                    );
                                    view_changed |= theme::segment_toggle(
                                        ui,
                                        "Playlist",
                                        &mut self.show_playlist,
                                        Some(TEXT_PRIMARY),
                                        Some("Toggle Playlist"),
                                    );
                                    view_changed |= theme::segment_toggle(
                                        ui,
                                        "Mixer",
                                        &mut self.show_mixer,
                                        Some(TEXT_PRIMARY),
                                        Some("Toggle Mixer Console"),
                                    );
                                });
                            });

                        theme::pill_toggle(
                            ui,
                            "Follow",
                            &mut self.follow_playhead,
                            AMBER,
                            Some("Auto-scroll Piano Roll & Playlist to follow playhead (auto-untethers when you scroll)"),
                        );

                        if view_changed {
                            self.persist_config();
                        }
                    });

                    if proj_dirty {
                        self.sync_project();
                    }
                });
            });

        // Refresh RAM telemetry once per second
        if self.last_ram_poll.elapsed().as_secs_f32() >= 1.0 {
            self.cached_ram_mb = current_process_ram_mb();
            self.last_ram_poll = Instant::now();
        }

        // --- BOTTOM STATUS BAR ---
        egui::TopBottomPanel::bottom("status_bar")
            .frame(
                egui::Frame::NONE
                    .fill(BG_BASE)
                    .inner_margin(egui::Margin::symmetric(10, 4)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let (dot, _) = ui.allocate_exact_size(Vec2::splat(7.0), egui::Sense::hover());
                    ui.painter().circle_filled(
                        dot.center(),
                        3.2,
                        if playing { EMERALD } else { AMBER },
                    );
                    ui.label(
                        egui::RichText::new(&self.status_text)
                            .size(11.0)
                            .color(TEXT_SECONDARY),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let bf = self.engine.buffer_frames();
                        let audio_info = if bf > 0 {
                            let ms = (bf as f32 / self.engine.sample_rate.max(1.0)) * 1000.0;
                            format!(
                                "{:.1} kHz  •  {} smp ({:.1} ms)",
                                self.engine.sample_rate / 1000.0,
                                bf,
                                ms
                            )
                        } else {
                            format!("{:.1} kHz", self.engine.sample_rate / 1000.0)
                        };
                        let ram_info = match self.cached_ram_mb {
                            Some(mb) => format!("RAM {mb:.1} MB  •  {audio_info}"),
                            None => audio_info,
                        };
                        ui.label(
                            egui::RichText::new(ram_info)
                                .size(10.5)
                                .monospace()
                                .color(TEXT_MUTED),
                        );
                    });
                });
            });

        // --- BOTTOM MIXER CONSOLE (Per-track faders, meters, pan, M/S + Master) ---
        if self.show_mixer {
            egui::TopBottomPanel::bottom("mixer_panel")
                .resizable(true)
                .default_height(216.0)
                .height_range(196.0..=275.0)
                .frame(
                    egui::Frame::NONE
                        .fill(BG_PANEL)
                        .inner_margin(egui::Margin::symmetric(10, 7)),
                )
                .show(ctx, |ui| {
                    self.ensure_valid_selection();
                    let events = show_mixer_panel(
                        ui,
                        &mut self.project,
                        &self.engine,
                        self.active_track_idx,
                    );
                    let mut dirty = false;
                    for ev in events {
                        match ev {
                            MixerEvent::SelectTrack(idx) => self.select_track(idx),
                            MixerEvent::ProjectModified => dirty = true,
                        }
                    }
                    if dirty {
                        self.sync_project();
                    }
                });
        }

        // --- FL-STYLE LEFT BROWSER SIDEBAR (Projects, Samples, Built-in Drums & Presets) ---
        if self.show_browser {
            egui::SidePanel::left("browser_panel")
                .resizable(true)
                .default_width(214.0)
                .width_range(175.0..=340.0)
                .frame(
                    egui::Frame::NONE
                        .fill(BG_PANEL)
                        .inner_margin(egui::Margin::symmetric(8, 8)),
                )
                .show(ctx, |ui| {
                    let browser_actions = self.browser.show(ui, &self.user_presets);
                    for act in browser_actions {
                        match act {
                            BrowserAction::LoadExample(key) => {
                                self.close_all_vst_editors();
                                self.vst_editor_handles.clear();
                                self.engine.send(AudioCommand::StopAndRewind);
                                self.project = if key == "cyberspace" {
                                    Project::demo_cyberspace()
                                } else {
                                    Project::demo_project()
                                };
                                self.active_track_idx = 0;
                                self.current_project_path = None;
                                self.ensure_valid_selection();
                                self.sync_project();
                                self.status_text = format!(
                                    "Loaded '{}' ({:.0} BPM) — Press Space to play!",
                                    self.project.name, self.project.bpm
                                );
                            }
                            BrowserAction::OpenProjectFile(path) => {
                                let ext = path
                                    .extension()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("")
                                    .to_ascii_lowercase();
                                if ext == "flp" {
                                    self.import_flp_path(&path);
                                } else if ext == "mid" || ext == "midi" {
                                    self.import_midi_path(&path);
                                } else {
                                    self.open_project_path(&path);
                                }
                            }
                            BrowserAction::CaptureFlpKits(path) => {
                                self.capture_flp_kits_path(path);
                            }
                            BrowserAction::PreviewSample(path) => match load_sample_file(&path) {
                                Ok(loaded) => {
                                    self.engine.send(AudioCommand::PreviewOneShot {
                                        sample: Some(loaded),
                                        drum: BuiltinDrum::Kick,
                                    });
                                    self.status_text = format!(
                                        "Previewing: {} (drag onto any track to replace)",
                                        path.file_name()
                                            .map(|s| s.to_string_lossy().to_string())
                                            .unwrap_or_default()
                                    );
                                }
                                Err(e) => {
                                    self.status_text = format!("Preview failed: {e}");
                                }
                            },
                            BrowserAction::ReplaceActiveWithSample(path) => {
                                self.ensure_valid_selection();
                                let idx = self.active_track_idx;
                                self.apply_browser_payload_to_track(
                                    idx,
                                    BrowserDragPayload::Sample(path),
                                );
                            }
                            BrowserAction::AddSampleAsNewTrack(path) => {
                                self.add_track_with_browser_payload(BrowserDragPayload::Sample(path));
                            }
                            BrowserAction::PreviewBuiltinDrum(drum) => {
                                self.engine.send(AudioCommand::PreviewOneShot {
                                    sample: None,
                                    drum,
                                });
                                self.status_text = format!(
                                    "Previewing built-in drum: {} (drag onto any track to replace)",
                                    drum.label()
                                );
                            }
                            BrowserAction::ReplaceActiveWithDrum(drum) => {
                                self.ensure_valid_selection();
                                let idx = self.active_track_idx;
                                self.apply_browser_payload_to_track(
                                    idx,
                                    BrowserDragPayload::BuiltinDrum(drum),
                                );
                            }
                            BrowserAction::AddDrumAsNewTrack(drum) => {
                                self.add_track_with_browser_payload(
                                    BrowserDragPayload::BuiltinDrum(drum),
                                );
                            }
                            BrowserAction::ApplySynthPresetToActive(preset) => {
                                self.ensure_valid_selection();
                                let idx = self.active_track_idx;
                                self.apply_browser_payload_to_track(
                                    idx,
                                    BrowserDragPayload::SynthPreset(preset),
                                );
                            }
                            BrowserAction::AddSynthPresetAsNewTrack(preset) => {
                                self.add_track_with_browser_payload(
                                    BrowserDragPayload::SynthPreset(preset),
                                );
                            }
                            BrowserAction::ReplaceActiveWithKit(path) => {
                                self.ensure_valid_selection();
                                let idx = self.active_track_idx;
                                self.apply_browser_payload_to_track(
                                    idx,
                                    BrowserDragPayload::Kit(path),
                                );
                            }
                            BrowserAction::AddKitAsNewTrack(path) => {
                                self.add_track_with_browser_payload(BrowserDragPayload::Kit(path));
                            }
                            BrowserAction::StartDrag(payload) => {
                                self.dragging_browser = Some(payload);
                            }
                            BrowserAction::RevealInExplorer(path) => {
                                self.reveal_in_explorer(&path);
                            }
                            BrowserAction::AddCustomFolder(dir) => {
                                if !self.config.browser_folders.contains(&dir) {
                                    self.config.browser_folders.push(dir.clone());
                                    self.persist_config();
                                    self.browser.refresh(&self.config.browser_folders);
                                    self.status_text =
                                        format!("Pinned folder in Browser: {}", dir.display());
                                }
                            }
                            BrowserAction::RemoveCustomFolder(dir) => {
                                self.config.browser_folders.retain(|p| p != &dir);
                                self.persist_config();
                                self.browser.refresh(&self.config.browser_folders);
                            }
                        }
                    }
                });
        }

        // --- LEFT TRACKS / CHANNEL RACK PANEL ---
        egui::SidePanel::left("tracks_panel")
            .resizable(true)
            .default_width(270.0)
            .width_range(240.0..=395.0)
            .frame(
                egui::Frame::NONE
                    .fill(BG_BASE)
                    .inner_margin(egui::Margin::symmetric(8, 8)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    theme::section_header(ui, "TRACKS", CYAN);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        if ui.small_button("+VST").on_hover_text("Add VST3 / VST2 track").clicked() {
                            self.add_vst_track();
                        }
                        if ui.small_button("+Drum").on_hover_text("Add Sampler / Drum track").clicked() {
                            self.add_track(true);
                        }
                        if ui.small_button("+Synth").on_hover_text("Add PrismSynth track").clicked() {
                            self.add_track(false);
                        }
                    });
                });
                ui.add_space(4.0);

                let mut track_to_select: Option<usize> = None;
                let mut track_to_delete: Option<usize> = None;
                let mut track_to_open_gui: Option<u64> = None;
                let mut track_to_open_synth_popup: Option<u64> = None;
                let mut start_rename: Option<(u64, String)> = None;
                let mut finish_rename = false;
                let mut cancel_rename = false;
                let mut dirty = false;
                let mut drop_target_track: Option<usize> = None;

                let is_dragging_browser = self.dragging_browser.is_some();
                let pointer_pos = ui.input(|i| i.pointer.hover_pos());
                let tracks_panel_rect = ui.max_rect();

                let card_w = (ui.available_width() - 18.0).max(185.0);
                let inner_w = (card_w - 18.0).max(165.0);
                egui::ScrollArea::vertical()
                    .auto_shrink([true, false])
                    .show(ui, |ui| {
                    ui.set_max_width(card_w);
                    for (idx, track) in self.project.tracks.iter_mut().enumerate() {
                        let tid = track.id;
                        let selected = idx == self.active_track_idx;
                        let border_col = Color32::from_rgb(track.color[0], track.color[1], track.color[2]);
                        let is_vst = matches!(track.instrument, InstrumentKind::VstPlugin(_));
                        let is_synth = matches!(track.instrument, InstrumentKind::PrismSynth(_));
                        let has_gui_btn = is_vst || is_synth;
                        let synth_popup_open = self.synth_popup_track_id == Some(tid);
                        let editor_ready = self
                            .vst_editor_handles
                            .get(&tid)
                            .is_some_and(|h| h.is_alive() && h.is_supported());
                        let editor_open = self.open_vst_editors.contains(&tid);
                        let inst_badge = match &track.instrument {
                            InstrumentKind::VstPlugin(v) => v.plugin_name.clone(),
                            InstrumentKind::PrismSynth(p) => p.preset_name.clone(),
                            InstrumentKind::Sampler(s) => s
                                .sample_path
                                .as_deref()
                                .and_then(|p| std::path::Path::new(p).file_name())
                                .map(|f| f.to_string_lossy().to_string())
                                .unwrap_or_else(|| s.builtin_drum.label().to_string()),
                        };

                        let mut inner_ctrl_used = false;
                        let frame_bg = if selected { BG_ELEVATED } else { BG_SURFACE };
                        let (pk_l, pk_r) = self.engine.track_peaks(idx);
                        let peak_lvl = pk_l.max(pk_r).clamp(0.0, 1.0);

                        let frame_resp = egui::Frame::NONE
                            .fill(frame_bg)
                            .corner_radius(egui::CornerRadius::same(5))
                            .inner_margin(egui::Margin::symmetric(8, 7))
                            .stroke(egui::Stroke::new(
                                1.0_f32,
                                if selected {
                                    Color32::from_rgba_unmultiplied(border_col.r(), border_col.g(), border_col.b(), 165)
                                } else {
                                    BORDER_HAIRLINE
                                },
                            ))
                            .show(ui, |ui| {
                                ui.set_min_width(inner_w);
                                ui.set_max_width(inner_w);

                                // Row 1: Color accent pip + Track name + GUI / M / S / × LED pads
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    let (dot, _) = ui.allocate_exact_size(Vec2::new(5.0, 16.0), egui::Sense::hover());
                                    ui.painter().rect_filled(dot, 2.5, border_col);

                                    if self.renaming_track_id == Some(tid) {
                                        inner_ctrl_used = true;
                                        let te = ui.add(
                                            egui::TextEdit::singleline(&mut self.rename_buf)
                                                .desired_width((inner_w - 108.0).max(90.0)),
                                        );
                                        te.request_focus();
                                        if ui.input(|i| i.key_pressed(egui::Key::Enter)) || te.lost_focus() {
                                            if !self.rename_buf.trim().is_empty() {
                                                track.name = self.rename_buf.trim().to_string();
                                                dirty = true;
                                            }
                                            finish_rename = true;
                                        } else if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                                            cancel_rename = true;
                                        }
                                    } else {
                                        let name_w = (inner_w - if has_gui_btn { 122.0 } else { 88.0 }).max(78.0);
                                        let name_resp = ui
                                            .allocate_ui_with_layout(
                                                Vec2::new(name_w, 18.0),
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    ui.add(
                                                        egui::Label::new(
                                                            egui::RichText::new(&track.name)
                                                                .strong()
                                                                .size(12.0)
                                                                .color(if selected {
                                                                    Color32::WHITE
                                                                } else {
                                                                    TEXT_PRIMARY
                                                                }),
                                                        )
                                                        .truncate()
                                                        .sense(egui::Sense::click()),
                                                    )
                                                },
                                            )
                                            .inner;
                                        if name_resp.clicked() {
                                            track_to_select = Some(idx);
                                            inner_ctrl_used = true;
                                        }
                                        name_resp.context_menu(|ui| {
                                            if ui.button("Rename Track...  (F2)").clicked() {
                                                start_rename = Some((tid, track.name.clone()));
                                                ui.close_menu();
                                            }
                                            if is_vst && editor_ready && ui.button("Open Native Plugin GUI").clicked() {
                                                track_to_open_gui = Some(tid);
                                                ui.close_menu();
                                            }
                                            if is_synth && ui.button("Open PrismSynth Popup").clicked() {
                                                track_to_open_synth_popup = Some(tid);
                                                ui.close_menu();
                                            }
                                            ui.separator();
                                            if ui.button("Delete Track").clicked() {
                                                track_to_delete = Some(idx);
                                                ui.close_menu();
                                            }
                                        });
                                    }

                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        ui.spacing_mut().item_spacing.x = 3.0;
                                        let del_r = theme::led_pad(ui, "×", false, ROSE, Vec2::new(18.0, 17.0))
                                            .on_hover_text("Delete track");
                                        if del_r.hovered() || del_r.clicked() {
                                            inner_ctrl_used = true;
                                        }
                                        if del_r.clicked() {
                                            track_to_delete = Some(idx);
                                        }

                                        let solo_r = theme::led_pad(ui, "S", track.solo, GOLD, Vec2::new(19.0, 17.0))
                                            .on_hover_text("Solo track");
                                        if solo_r.hovered() || solo_r.clicked() {
                                            inner_ctrl_used = true;
                                        }
                                        if solo_r.clicked() {
                                            track.solo = !track.solo;
                                            dirty = true;
                                        }

                                        let mute_r = theme::led_pad(ui, "M", track.mute, ROSE, Vec2::new(19.0, 17.0))
                                            .on_hover_text("Mute track");
                                        if mute_r.hovered() || mute_r.clicked() {
                                            inner_ctrl_used = true;
                                        }
                                        if mute_r.clicked() {
                                            track.mute = !track.mute;
                                            dirty = true;
                                        }

                                        if is_vst {
                                            let gui_r = ui
                                                .add_enabled(
                                                    editor_ready,
                                                    egui::Button::new(
                                                        egui::RichText::new("GUI")
                                                            .size(9.5)
                                                            .strong()
                                                            .color(if editor_open {
                                                                Color32::from_rgb(12, 16, 20)
                                                            } else {
                                                                TEXT_PRIMARY
                                                            }),
                                                    )
                                                    .min_size(Vec2::new(30.0, 17.0))
                                                    .fill(if editor_open {
                                                        EMERALD
                                                    } else if editor_ready {
                                                        Color32::from_rgb(44, 96, 148)
                                                    } else {
                                                        BG_SURFACE
                                                    })
                                                    .corner_radius(egui::CornerRadius::same(4)),
                                                )
                                                .on_hover_text("Open native VST plugin window");
                                            if gui_r.hovered() || gui_r.clicked() {
                                                inner_ctrl_used = true;
                                            }
                                            if gui_r.clicked() {
                                                track_to_select = Some(idx);
                                                track_to_open_gui = Some(tid);
                                            }
                                        } else if is_synth {
                                            let gui_r = theme::led_pad(
                                                ui,
                                                "GUI",
                                                synth_popup_open,
                                                AMBER,
                                                Vec2::new(30.0, 17.0),
                                            )
                                            .on_hover_text("Open floating PrismSynth knob & lever GUI");
                                            if gui_r.hovered() || gui_r.clicked() {
                                                inner_ctrl_used = true;
                                            }
                                            if gui_r.clicked() {
                                                track_to_select = Some(idx);
                                                track_to_open_synth_popup = Some(tid);
                                            }
                                        }
                                    });
                                });

                                ui.add_space(4.0);

                                // Row 2: Instrument badge + Sculpted Volume bar + Pan
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    let badge_r = ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&inst_badge)
                                                .size(10.5)
                                                .color(TEXT_MUTED),
                                        )
                                        .truncate()
                                        .sense(egui::Sense::click()),
                                    );
                                    if badge_r.clicked() {
                                        track_to_select = Some(idx);
                                        inner_ctrl_used = true;
                                    }
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        let pan_r = ui.add(
                                            egui::DragValue::new(&mut track.pan)
                                                .speed(0.02)
                                                .range(-1.0..=1.0)
                                                .fixed_decimals(2),
                                        );
                                        if pan_r.double_clicked() {
                                            track.pan = 0.0;
                                            dirty = true;
                                        }
                                        if pan_r.hovered() || pan_r.dragged() || pan_r.changed() {
                                            inner_ctrl_used = true;
                                        }
                                        dirty |= pan_r.changed();
                                        let vol_r = theme::studio_hslider(
                                            ui,
                                            &mut track.volume,
                                            0.0..=1.3,
                                            0.85,
                                            border_col,
                                            68.0,
                                        )
                                        .on_hover_text("Track volume (double-click to reset)");
                                        if vol_r.hovered() || vol_r.dragged() || vol_r.changed() {
                                            inner_ctrl_used = true;
                                        }
                                        dirty |= vol_r.changed();
                                    });
                                });

                                // Subtle live mini peak activity strip along bottom of track card
                                if peak_lvl > 0.01 {
                                    ui.add_space(2.0);
                                    let (mbar, _) = ui.allocate_exact_size(
                                        Vec2::new(inner_w, 2.5),
                                        egui::Sense::hover(),
                                    );
                                    let mp = ui.painter_at(mbar);
                                    mp.rect_filled(mbar, 1.0, BG_WELL);
                                    let w = mbar.width() * peak_lvl;
                                    mp.rect_filled(
                                        Rect::from_min_size(mbar.min, Vec2::new(w, mbar.height())),
                                        1.0,
                                        if peak_lvl > 0.9 { ROSE } else { EMERALD },
                                    );
                                }
                            });

                        let card_rect = frame_resp.response.rect;

                        // Select track when clicking empty card background WITHOUT blocking M/S/X/GUI/Vol/Pan!
                        if !inner_ctrl_used
                            && !is_dragging_browser
                            && pointer_pos.is_some_and(|p| card_rect.contains(p))
                            && ui.input(|i| i.pointer.primary_clicked())
                        {
                            track_to_select = Some(idx);
                        }

                        // Highlight drop target when dragging a sample / drum / preset from Browser!
                        if is_dragging_browser && pointer_pos.is_some_and(|p| card_rect.contains(p)) {
                            drop_target_track = Some(idx);
                            let p = ui.painter();
                            p.rect_filled(
                                card_rect,
                                5.0,
                                Color32::from_rgba_unmultiplied(70, 195, 255, 36),
                            );
                            p.rect_stroke(
                                card_rect,
                                5.0,
                                egui::Stroke::new(2.0_f32, Color32::from_rgb(95, 220, 255)),
                                egui::StrokeKind::Inside,
                            );
                            p.text(
                                card_rect.center(),
                                egui::Align2::CENTER_CENTER,
                                "Drop to replace track",
                                egui::FontId::proportional(11.5),
                                Color32::WHITE,
                            );
                        }

                        ui.add_space(5.0);
                    }
                });

                // Handle Browser drag-and-drop release onto a track card (or empty space below tracks)
                if let Some(payload) = self.dragging_browser.clone() {
                    let primary_down = ui.input(|i| i.pointer.primary_down());
                    let primary_released = ui.input(|i| i.pointer.primary_released());
                    let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));

                    if primary_released {
                        if let Some(target_idx) = drop_target_track {
                            self.apply_browser_payload_to_track(target_idx, payload);
                        } else if pointer_pos.is_some_and(|p| tracks_panel_rect.contains(p)) {
                            self.add_track_with_browser_payload(payload);
                        }
                        self.dragging_browser = None;
                    } else if !primary_down || esc {
                        self.dragging_browser = None;
                    } else if let Some(pos) = pointer_pos {
                        let tip = ctx.layer_painter(egui::LayerId::new(
                            egui::Order::Tooltip,
                            egui::Id::new("browser_drag_ghost"),
                        ));
                        let label = format!("Drop: {}", payload.display_label());
                        let galley = tip.layout_no_wrap(
                            label,
                            egui::FontId::proportional(12.0),
                            Color32::WHITE,
                        );
                        let pill = Rect::from_min_size(
                            pos + Vec2::new(14.0, 12.0),
                            galley.size() + Vec2::new(14.0, 8.0),
                        );
                        tip.rect_filled(pill, 4.0, Color32::from_rgb(36, 48, 66));
                        tip.rect_stroke(
                            pill,
                            4.0,
                            egui::Stroke::new(1.2_f32, Color32::from_rgb(95, 215, 255)),
                            egui::StrokeKind::Inside,
                        );
                        tip.galley(pill.min + Vec2::new(7.0, 4.0), galley, Color32::WHITE);
                    }
                }

                if finish_rename || cancel_rename {
                    self.renaming_track_id = None;
                }
                if let Some((tid, cur_name)) = start_rename {
                    self.renaming_track_id = Some(tid);
                    self.rename_buf = cur_name;
                }
                if let Some(idx) = track_to_select {
                    self.select_track(idx);
                }
                if let Some(tid) = track_to_open_gui {
                    self.open_vst_editor(tid);
                }
                if let Some(tid) = track_to_open_synth_popup {
                    if self.synth_popup_track_id == Some(tid) {
                        self.synth_popup_track_id = None;
                    } else {
                        self.synth_popup_track_id = Some(tid);
                    }
                }
                if let Some(idx) = track_to_delete
                    && self.project.tracks.len() > 1
                {
                    let removed_id = self.project.tracks[idx].id;
                    self.close_vst_editor(removed_id);
                    self.vst_editor_handles.remove(&removed_id);
                    self.project.tracks.remove(idx);
                    self.ensure_valid_selection();
                    dirty = true;
                }
                if dirty {
                    self.sync_project();
                }
            });

        // --- RIGHT INSTRUMENT RACK PANEL (Harmor-style PrismSynth / Sampler / VST) ---
        egui::SidePanel::right("instrument_panel")
            .resizable(true)
            .default_width(308.0)
            .width_range(265.0..=385.0)
            .frame(
                egui::Frame::NONE
                    .fill(BG_PANEL)
                    .inner_margin(egui::Margin::symmetric(10, 8)),
            )
            .show(ctx, |ui| {
                self.ensure_valid_selection();
                if let Some(track) = self.project.tracks.get_mut(self.active_track_idx) {
                    let track_id = track.id;
                    let name = track.name.clone();
                    let t_sec = self.start_instant.elapsed().as_secs_f32();
                    let global_mode = self.project.global_vst_mode;
                    let vst_editor_ready = self
                        .vst_editor_handles
                        .get(&track_id)
                        .is_some_and(|h| h.is_alive() && h.is_supported());
                    let vst_editor_open = self.open_vst_editors.contains(&track_id);
                    let actions = show_instrument_panel(
                        ui,
                        &name,
                        &mut track.instrument,
                        &self.user_presets,
                        &mut self.save_preset_open,
                        &mut self.save_preset_buf,
                        t_sec,
                        global_mode,
                        &self.scanned_vst3s,
                        vst_editor_ready,
                        vst_editor_open,
                    );

                    let mut dirty = false;
                    let mut reload_vst: Option<VstPluginParams> = None;
                    let mut capture_vst: Option<VstPluginParams> = None;
                    let mut want_open_editor = false;
                    let mut want_sync_state = false;
                    let mut save_preset_name: Option<String> = None;
                    let mut delete_preset_name: Option<String> = None;

                    for act in actions {
                        match act {
                            SynthUiAction::ParamsChanged => dirty = true,
                            SynthUiAction::LoadSampleFile(path) => match load_sample_file(&path) {
                                Ok(loaded) => {
                                    if let InstrumentKind::Sampler(sp) = &mut track.instrument {
                                        sp.sample_path = Some(loaded.path.clone());
                                    }
                                    self.engine.send(AudioCommand::SetLoadedSample {
                                        track_id,
                                        sample: Some(loaded),
                                    });
                                    self.status_text = format!("Loaded sample: {}", path.display());
                                    dirty = true;
                                }
                                Err(e) => {
                                    self.status_text = format!("Sample load error: {e}");
                                }
                            },
                            SynthUiAction::ClearSampleFile => {
                                if let InstrumentKind::Sampler(sp) = &mut track.instrument {
                                    sp.sample_path = None;
                                }
                                self.engine.send(AudioCommand::SetLoadedSample {
                                    track_id,
                                    sample: None,
                                });
                                dirty = true;
                            }
                            SynthUiAction::ReloadVstBackend => {
                                if let InstrumentKind::VstPlugin(vp) = &track.instrument {
                                    reload_vst = Some(vp.clone());
                                }
                            }
                            SynthUiAction::OpenVstEditor => {
                                want_open_editor = true;
                            }
                            SynthUiAction::OpenPrismSynthPopup => {
                                self.synth_popup_track_id = Some(track_id);
                            }
                            SynthUiAction::SaveUserPreset(name) => {
                                save_preset_name = Some(name);
                            }
                            SynthUiAction::DeleteUserPreset(name) => {
                                delete_preset_name = Some(name);
                            }
                            SynthUiAction::SyncVstState => {
                                want_sync_state = true;
                            }
                            SynthUiAction::CaptureVstToKit => {
                                if let InstrumentKind::VstPlugin(vp) = &track.instrument {
                                    capture_vst = Some(vp.clone());
                                }
                            }
                            SynthUiAction::StatusMessage(msg) => {
                                self.status_text = msg;
                            }
                        }
                    }
                    if let Some(pname) = save_preset_name {
                        self.save_user_preset_for_track(track_id, pname);
                    }
                    if let Some(pname) = delete_preset_name {
                        self.delete_user_preset_by_name(&pname);
                    }
                    if want_sync_state {
                        if self.sync_vst_state(track_id) {
                            dirty = true;
                            self.status_text = "Synced native plugin state into project.".into();
                        } else {
                            self.status_text = "Could not snapshot state from plugin.".into();
                        }
                    }
                    if dirty {
                        self.sync_project();
                    }
                    if want_open_editor {
                        self.open_vst_editor(track_id);
                    }
                    if let Some(vp) = reload_vst {
                        self.reload_vst_track_async(track_id, vp);
                    }
                    if let Some(vp) = capture_vst {
                        self.capture_vst_to_kit_async(track_id, vp);
                    }
                }
            });

        // --- CENTER: PLAYLIST + FL-STYLE PIANO ROLL ---
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(BG_BASE)
                    .inner_margin(egui::Margin::symmetric(8, 6)),
            )
            .show(ctx, |ui| {
            self.ensure_valid_selection();
            let mut dirty = false;

            if self.show_playlist {
                let pl_h = (ui.available_height() * 0.28).clamp(125.0, 240.0);
                ui.allocate_ui(Vec2::new(ui.available_width(), pl_h), |ui| {
                    let pl_events = self.playlist.show(
                        ui,
                        &mut self.project,
                        self.active_track_idx,
                        playhead_beat,
                        playing,
                        self.follow_playhead,
                    );
                    for ev in pl_events {
                        match ev {
                            PlaylistEvent::SelectTrackAndPattern {
                                track_idx,
                                pattern_id,
                            } => {
                                self.active_track_idx = track_idx;
                                self.active_pattern_id = pattern_id;
                            }
                            PlaylistEvent::SeekBeat(b) => {
                                self.engine.send(AudioCommand::SeekBeat(b));
                            }
                            PlaylistEvent::UntetherFollow => {
                                self.follow_playhead = false;
                            }
                            PlaylistEvent::ProjectModified => dirty = true,
                        }
                    }
                });
                ui.separator();
            }

            let active_track_id = self
                .project
                .tracks
                .get(self.active_track_idx)
                .map(|t| t.id)
                .unwrap_or(0);

            let pr_events = self.piano_roll.show(
                ui,
                &mut self.project,
                self.active_track_idx,
                self.active_pattern_id,
                playhead_beat,
                playing,
                self.follow_playhead,
            );
            for ev in pr_events {
                match ev {
                    PianoRollEvent::PreviewOn { pitch, velocity } => {
                        self.engine.send(AudioCommand::PreviewNoteOn {
                            track_id: active_track_id,
                            pitch,
                            velocity,
                        });
                    }
                    PianoRollEvent::PreviewOff { pitch } => {
                        self.engine.send(AudioCommand::PreviewNoteOff {
                            track_id: active_track_id,
                            pitch,
                        });
                    }
                    PianoRollEvent::SeekBeat(b) => {
                        self.engine.send(AudioCommand::SeekBeat(b));
                    }
                    PianoRollEvent::UntetherFollow => {
                        self.follow_playhead = false;
                    }
                    PianoRollEvent::ProjectModified => dirty = true,
                }
            }

            if dirty {
                self.sync_project();
            }
        });

        // --- FLOATING HARMOR-INSPIRED PRISMSYNTH KNOB & LEVER POPUP ---
        if let Some(popup_tid) = self.synth_popup_track_id {
            let t_sec = self.start_instant.elapsed().as_secs_f32();
            let mut still_open = true;
            let mut popup_dirty = false;
            let mut popup_save_preset: Option<String> = None;
            let mut popup_delete_preset: Option<String> = None;
            if let Some(track) = self.project.tracks.iter_mut().find(|t| t.id == popup_tid)
                && let InstrumentKind::PrismSynth(params) = &mut track.instrument
            {
                let tname = track.name.clone();
                let evs = show_prism_synth_popup(
                    ctx,
                    &mut still_open,
                    &tname,
                    params,
                    &self.user_presets,
                    &mut self.save_preset_open,
                    &mut self.save_preset_buf,
                    t_sec,
                    &mut self.synth_popup_preview_key,
                );
                for ev in evs {
                    match ev {
                        SynthPopupEvent::Action(SynthUiAction::ParamsChanged) => {
                            popup_dirty = true;
                        }
                        SynthPopupEvent::Action(SynthUiAction::SaveUserPreset(name)) => {
                            popup_save_preset = Some(name);
                        }
                        SynthPopupEvent::Action(SynthUiAction::DeleteUserPreset(name)) => {
                            popup_delete_preset = Some(name);
                        }
                        SynthPopupEvent::Action(SynthUiAction::StatusMessage(msg)) => {
                            self.status_text = msg;
                        }
                        SynthPopupEvent::Action(_) => {}
                        SynthPopupEvent::PreviewOn { pitch, velocity } => {
                            self.engine.send(AudioCommand::PreviewNoteOn {
                                track_id: popup_tid,
                                pitch,
                                velocity,
                            });
                        }
                        SynthPopupEvent::PreviewOff { pitch } => {
                            self.engine.send(AudioCommand::PreviewNoteOff {
                                track_id: popup_tid,
                                pitch,
                            });
                        }
                    }
                }
            } else {
                still_open = false;
            }
            if let Some(pname) = popup_save_preset {
                self.save_user_preset_for_track(popup_tid, pname);
            }
            if let Some(pname) = popup_delete_preset {
                self.delete_user_preset_by_name(&pname);
            }
            if !still_open {
                if let Some(k) = self.synth_popup_preview_key.take() {
                    self.engine.send(AudioCommand::PreviewNoteOff {
                        track_id: popup_tid,
                        pitch: k,
                    });
                }
                self.synth_popup_track_id = None;
            }
            if popup_dirty {
                self.sync_project();
            }
        }
    }
}
