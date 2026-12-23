use crate::theme::{
    self, AMBER, BG_SURFACE, BG_VOID, BORDER_DEFAULT, BORDER_SUBTLE, CYAN, EMERALD, TEXT_MUTED,
    TEXT_PRIMARY, TEXT_SECONDARY,
};
use crate::user_data::is_builtin_preset_name;
use egui::{self, Color32, Pos2, Rect, Stroke, Vec2};
use prism_core::{
    BuiltinDrum, GlobalVstOverride, InstrumentKind, PrismSynthParams, SamplerParams,
    VstBackendMode, VstPluginParams,
};
use prism_dsp::{analyze_wav_for_resynthesis, compute_preview_spectrum};
use prism_vst3::ScannedPlugin;
use std::path::PathBuf;

pub enum SynthUiAction {
    ParamsChanged,
    LoadSampleFile(PathBuf),
    ClearSampleFile,
    ReloadVstBackend,
    OpenVstEditor,
    OpenPrismSynthPopup,
    SaveUserPreset(String),
    DeleteUserPreset(String),
    SyncVstState,
    CaptureVstToKit,
    StatusMessage(String),
}

#[allow(clippy::too_many_arguments)]
pub fn show_instrument_panel(
    ui: &mut egui::Ui,
    track_name: &str,
    instrument: &mut InstrumentKind,
    user_presets: &[PrismSynthParams],
    save_preset_open: &mut bool,
    save_preset_buf: &mut String,
    time_sec: f32,
    global_vst_mode: GlobalVstOverride,
    scanned_vst3s: &[ScannedPlugin],
    vst_editor_ready: bool,
    vst_editor_open: bool,
) -> Vec<SynthUiAction> {
    let mut actions = Vec::new();

    ui.horizontal(|ui| {
        theme::section_header(ui, &track_name.to_uppercase(), AMBER);
    });
    ui.add_space(4.0);

    match instrument {
        InstrumentKind::PrismSynth(params) => {
            show_prism_synth_ui(
                ui,
                params,
                user_presets,
                save_preset_open,
                save_preset_buf,
                time_sec,
                &mut actions,
            );
        }
        InstrumentKind::Sampler(params) => {
            show_sampler_ui(ui, params, &mut actions);
        }
        InstrumentKind::VstPlugin(params) => {
            show_vst_ui(
                ui,
                params,
                global_vst_mode,
                scanned_vst3s,
                vst_editor_ready,
                vst_editor_open,
                &mut actions,
            );
        }
    }

    actions
}

fn show_vst_ui(
    ui: &mut egui::Ui,
    p: &mut VstPluginParams,
    global_vst_mode: GlobalVstOverride,
    scanned_vst3s: &[ScannedPlugin],
    vst_editor_ready: bool,
    vst_editor_open: bool,
    actions: &mut Vec<SynthUiAction>,
) {
    let effective = global_vst_mode.resolve(p.mode);
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("VST3 / VST2 ENGINE")
                .strong()
                .color(Color32::from_rgb(120, 210, 255)),
        );
    });
    if global_vst_mode != GlobalVstOverride::PerTrack {
        ui.label(
            egui::RichText::new(format!("Global Override Active: {}", effective.label()))
                .small()
                .color(Color32::from_rgb(245, 195, 75)),
        );
    }

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let gui_label = if vst_editor_open {
            "Plugin GUI Open (Focus)"
        } else {
            "Open Native Plugin GUI"
        };
        let gui_btn = egui::Button::new(egui::RichText::new(gui_label).strong()).fill(
            if vst_editor_open {
                Color32::from_rgb(46, 138, 92)
            } else if vst_editor_ready {
                Color32::from_rgb(56, 122, 188)
            } else {
                Color32::from_rgb(52, 56, 66)
            },
        );
        if ui
            .add_enabled(vst_editor_ready, gui_btn)
            .on_hover_text("Open the real VST3/VST2 plugin window (live audio + saves state on close)")
            .clicked()
        {
            actions.push(SynthUiAction::OpenVstEditor);
        }
        if vst_editor_ready
            && ui
                .button("Sync State")
                .on_hover_text("Snapshot current plugin knobs/preset into this project")
                .clicked()
        {
            actions.push(SynthUiAction::SyncVstState);
        }
    });
    if !vst_editor_ready && effective == VstBackendMode::NativeVst3 {
        ui.label(
            egui::RichText::new("(Loading native plugin or click Reload Backend...)")
                .small()
                .color(Color32::from_gray(145)),
        );
    }

    ui.add_space(4.0);
    ui.label(egui::RichText::new("Backend Mode (Toggle Live):").small().strong());
    ui.horizontal(|ui| {
        for mode in [VstBackendMode::NativeVst3, VstBackendMode::PortableKit] {
            let active = effective == mode;
            let btn = egui::Button::new(egui::RichText::new(mode.label()).small()).fill(if active {
                Color32::from_rgb(52, 128, 185)
            } else {
                Color32::from_rgb(44, 48, 58)
            });
            if ui.add(btn).clicked() {
                p.mode = mode;
                actions.push(SynthUiAction::ParamsChanged);
                actions.push(SynthUiAction::ReloadVstBackend);
            }
        }
    });

    ui.separator();

    // Local / Target VST3 Selection
    ui.label(egui::RichText::new("VST3 Plugin:").small().strong());
    if !scanned_vst3s.is_empty() {
        egui::ComboBox::from_id_salt("vst3_picker")
            .width(230.0)
            .selected_text(&p.plugin_name)
            .show_ui(ui, |ui| {
                for sp in scanned_vst3s {
                    if ui
                        .selectable_label(p.plugin_name == sp.name, &sp.name)
                        .clicked()
                    {
                        p.plugin_name = sp.name.clone();
                        p.vst3_path = sp.path.to_string_lossy().to_string();
                        p.is_drum_kit = sp.name.to_lowercase().contains("drum");
                        actions.push(SynthUiAction::ParamsChanged);
                        actions.push(SynthUiAction::ReloadVstBackend);
                    }
                }
            });
    }
    ui.horizontal(|ui| {
        if ui
            .add(egui::TextEdit::singleline(&mut p.vst3_path).desired_width(190.0))
            .lost_focus()
        {
            actions.push(SynthUiAction::ParamsChanged);
        }
        if ui.small_button("Browse...").clicked() {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("VST3 / VST2 Plugin", &["vst3", "dll", "so"])
                .pick_file()
            {
                p.plugin_name = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("VST")
                    .to_string();
                p.vst3_path = path.to_string_lossy().to_string();
                actions.push(SynthUiAction::ParamsChanged);
                actions.push(SynthUiAction::ReloadVstBackend);
            }
        }
    });
    if ui.checkbox(&mut p.is_drum_kit, "Drum Kit Mode (one-shot regions)").changed() {
        actions.push(SynthUiAction::ParamsChanged);
    }

    ui.separator();

    // Portable .prismkit Section (Zero-Dep Windows + Linux!)
    ui.label(
        egui::RichText::new("Portable .prismkit (Zero-Dep Linux + Win)")
            .small()
            .strong()
            .color(Color32::from_rgb(130, 224, 168)),
    );
    let kit_disp = p
        .kit_path
        .as_deref()
        .and_then(|s| std::path::Path::new(s).file_name())
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "(none — click Capture or Load)".into());
    ui.label(egui::RichText::new(format!("Kit: {kit_disp}")).small());
    ui.horizontal(|ui| {
        if ui
            .button("Capture .prismkit")
            .on_hover_text("Auto-sample this VST3 into a portable zero-dep .prismkit file")
            .clicked()
        {
            actions.push(SynthUiAction::CaptureVstToKit);
        }
        if ui.button("Load .prismkit...").clicked() {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("PrismKit Multisample", &["prismkit"])
                .pick_file()
            {
                p.kit_path = Some(path.to_string_lossy().to_string());
                p.mode = VstBackendMode::PortableKit;
                actions.push(SynthUiAction::ParamsChanged);
                actions.push(SynthUiAction::ReloadVstBackend);
            }
        }
    });

    ui.add_space(6.0);
    if ui.button("Reload Backend").clicked() {
        actions.push(SynthUiAction::ReloadVstBackend);
    }
}

fn show_prism_synth_ui(
    ui: &mut egui::Ui,
    p: &mut PrismSynthParams,
    user_presets: &[PrismSynthParams],
    save_preset_open: &mut bool,
    save_preset_buf: &mut String,
    time_sec: f32,
    actions: &mut Vec<SynthUiAction>,
) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("PRISM SYNTH").strong().size(11.0).color(TEXT_SECONDARY));
        ui.label(egui::RichText::new("• 64-Partial Additive").size(10.5).color(TEXT_MUTED));
    });
    let rack_btn_w = (ui.available_width() - 8.0).max(160.0);
    if ui
        .add(
            egui::Button::new(
                egui::RichText::new("Open Synth Rack  (Knobs & Levers)")
                    .size(11.5)
                    .strong()
                    .color(TEXT_PRIMARY),
            )
            .min_size(Vec2::new(rack_btn_w, 26.0))
            .fill(Color32::from_rgb(42, 34, 38))
            .stroke(Stroke::new(
                1.0_f32,
                Color32::from_rgba_unmultiplied(AMBER.r(), AMBER.g(), AMBER.b(), 145),
            ))
            .corner_radius(egui::CornerRadius::same(5)),
        )
        .on_hover_text("Open floating Harmor-style rotary knob & lever GUI with bottom keyboard")
        .clicked()
    {
        actions.push(SynthUiAction::OpenPrismSynthPopup);
    }

    // Preset selector (Built-in factory presets are ALWAYS available + editable User Presets!)
    let builtins = PrismSynthParams::presets();
    let mut selected_preset: Option<PrismSynthParams> = None;
    ui.horizontal(|ui| {
        ui.label("Preset:");
        egui::ComboBox::from_id_salt("prism_preset")
            .width(155.0)
            .selected_text(&p.preset_name)
            .show_ui(ui, |ui| {
                ui.label(
                    egui::RichText::new("Built-in Presets")
                        .small()
                        .strong()
                        .color(Color32::from_gray(155)),
                );
                for pr in &builtins {
                    if ui
                        .selectable_label(p.preset_name == pr.preset_name, &pr.preset_name)
                        .clicked()
                    {
                        selected_preset = Some(pr.clone());
                    }
                }
                if !user_presets.is_empty() {
                    ui.separator();
                    ui.label(
                        egui::RichText::new("User Presets")
                            .small()
                            .strong()
                            .color(Color32::from_rgb(100, 230, 155)),
                    );
                    for pr in user_presets {
                        if ui
                            .selectable_label(p.preset_name == pr.preset_name, &pr.preset_name)
                            .clicked()
                        {
                            selected_preset = Some(pr.clone());
                        }
                    }
                }
            });
    });
    ui.horizontal(|ui| {
        let is_user_preset = !is_builtin_preset_name(&p.preset_name)
            && user_presets
                .iter()
                .any(|u| u.preset_name.eq_ignore_ascii_case(&p.preset_name));
        if is_user_preset && ui.small_button("Save").clicked() {
            actions.push(SynthUiAction::SaveUserPreset(p.preset_name.clone()));
        }
        if ui.small_button("Save As...").clicked() {
            *save_preset_open = !*save_preset_open;
            if *save_preset_open {
                *save_preset_buf = if is_builtin_preset_name(&p.preset_name) {
                    format!("{} Custom", p.preset_name)
                } else {
                    p.preset_name.clone()
                };
            }
        }
        if is_user_preset && ui.small_button("Delete").clicked() {
            actions.push(SynthUiAction::DeleteUserPreset(p.preset_name.clone()));
        }
    });
    if *save_preset_open {
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(save_preset_buf)
                    .desired_width(140.0)
                    .hint_text("Preset name..."),
            );
            if ui.small_button("Save").clicked() {
                let name = save_preset_buf.trim().to_string();
                if !name.is_empty() {
                    actions.push(SynthUiAction::SaveUserPreset(name));
                    *save_preset_open = false;
                }
            }
            if ui.small_button("×").clicked() {
                *save_preset_open = false;
            }
        });
    }
    if let Some(new_p) = selected_preset {
        *p = new_p;
        actions.push(SynthUiAction::ParamsChanged);
    }

    // Live 64-Partial Harmor Harmonic Spectrum Visualizer (inset from panel edge so SidePanel never drifts!)
    let spec_w = (ui.available_width() - 6.0).max(160.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(spec_w, 84.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 5.0, BG_VOID);
    for gy in 1..4 {
        let y = rect.min.y + (gy as f32 / 4.0) * rect.height();
        painter.line_segment(
            [Pos2::new(rect.min.x + 2.0, y), Pos2::new(rect.max.x - 2.0, y)],
            Stroke::new(0.5_f32, BORDER_SUBTLE),
        );
    }
    painter.rect_stroke(rect, 5.0, Stroke::new(1.0_f32, BORDER_DEFAULT), egui::StrokeKind::Inside);

    let phaser_phase = time_sec * p.phaser_rate * std::f32::consts::TAU;
    let spectrum = compute_preview_spectrum(p, phaser_phase);
    let bar_w = (rect.width() - 8.0) / spectrum.len() as f32;
    for (i, &amp) in spectrum.iter().enumerate() {
        let h = amp * (rect.height() - 10.0);
        let x0 = rect.min.x + 4.0 + i as f32 * bar_w;
        let y0 = rect.max.y - 4.0 - h;
        let t = i as f32 / spectrum.len() as f32;
        let col = Color32::from_rgb(
            250,
            (180.0 - t * 90.0) as u8,
            (60.0 + t * 140.0) as u8,
        );
        painter.rect_filled(
            Rect::from_min_max(Pos2::new(x0, y0), Pos2::new((x0 + bar_w - 1.0).max(x0 + 1.0), rect.max.y - 4.0)),
            1.0,
            col,
        );
    }

    ui.add_space(4.0);
    let mut changed = false;

    egui::ScrollArea::vertical().show(ui, |ui| {
        egui::CollapsingHeader::new("Timbre & WAV Resynthesis")
            .default_open(true)
            .show(ui, |ui| {
                changed |= slider(ui, "Saw ↔ Square", &mut p.timbre_morph, 0.0..=1.0);
                changed |= slider(ui, "Even / Odd", &mut p.even_odd, -1.0..=1.0);
                changed |= slider(ui, "Slope (Dark)", &mut p.harmonic_slope, 0.4..=2.4);

                ui.horizontal(|ui| {
                    if ui.button("Load WAV Resynth...").clicked() {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("Audio", &["wav", "ogg"])
                            .pick_file()
                        {
                            match analyze_wav_for_resynthesis(&path) {
                                Ok(profile) => {
                                    p.resynth_profile = Some(profile);
                                    p.resynth_mix = 0.85;
                                    p.resynth_source = path
                                        .file_name()
                                        .map(|s| s.to_string_lossy().to_string());
                                    changed = true;
                                    actions.push(SynthUiAction::StatusMessage(format!(
                                        "Resynthesized 64 partials from {}",
                                        path.display()
                                    )));
                                }
                                Err(e) => {
                                    actions.push(SynthUiAction::StatusMessage(format!(
                                        "Resynth failed: {e}"
                                    )));
                                }
                            }
                        }
                    }
                    if p.resynth_profile.is_some() && ui.small_button("Clear").clicked() {
                        p.resynth_profile = None;
                        p.resynth_source = None;
                        p.resynth_mix = 0.0;
                        changed = true;
                    }
                });
                if let Some(src) = &p.resynth_source {
                    ui.label(egui::RichText::new(format!("Source: {src}")).small().color(Color32::from_rgb(130, 225, 165)));
                    changed |= slider(ui, "Resynth Mix", &mut p.resynth_mix, 0.0..=1.0);
                }
            });

        egui::CollapsingHeader::new("Harmor Spectral Shapers")
            .default_open(true)
            .show(ui, |ui| {
                changed |= slider(ui, "Prism", &mut p.prism, -1.0..=1.0);
                changed |= slider(ui, "Harmonizer", &mut p.harmonizer, 0.0..=1.0);
                changed |= slider(ui, "Pluck", &mut p.pluck, 0.0..=1.0);
            });

        egui::CollapsingHeader::new("Spectral Filter")
            .default_open(true)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(98.0, 16.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.label(egui::RichText::new("Cutoff Hz").size(11.0).color(TEXT_SECONDARY));
                        },
                    );
                    let mut log_v = (p.filter_cutoff.clamp(80.0, 16000.0).ln() - 80.0_f32.ln())
                        / (16000.0_f32.ln() - 80.0_f32.ln());
                    if theme::studio_hslider(ui, &mut log_v, 0.0..=1.0, 0.71, AMBER, 108.0).changed() {
                        p.filter_cutoff = (80.0_f32.ln()
                            + log_v.clamp(0.0, 1.0) * (16000.0_f32.ln() - 80.0_f32.ln()))
                        .exp();
                        changed = true;
                    }
                    ui.label(
                        egui::RichText::new(format!("{:.0}", p.filter_cutoff))
                            .monospace()
                            .size(10.0)
                            .color(TEXT_MUTED),
                    );
                });
                changed |= slider(ui, "Resonance", &mut p.filter_resonance, 0.0..=1.0);
                changed |= slider(ui, "Env Amt (oct)", &mut p.filter_env_amt, -3.0..=5.0);
                changed |= slider(ui, "Env Decay (s)", &mut p.filter_decay, 0.02..=2.0);
            });

        egui::CollapsingHeader::new("Phaser & Unison")
            .default_open(true)
            .show(ui, |ui| {
                changed |= slider(ui, "Phaser Mix", &mut p.phaser_mix, 0.0..=1.0);
                changed |= slider(ui, "Phaser Rate", &mut p.phaser_rate, 0.05..=6.0);
                changed |= slider(ui, "Phaser Width", &mut p.phaser_width, 0.5..=6.0);
                ui.separator();
                let mut u = p.unison_voices as i32;
                if ui.add(egui::Slider::new(&mut u, 1..=7).text("Unison Voices")).changed() {
                    p.unison_voices = u as u8;
                    changed = true;
                }
                changed |= slider(ui, "Detune (ct)", &mut p.unison_detune, 0.0..=55.0);
                changed |= slider(ui, "Stereo Pan", &mut p.unison_pan, 0.0..=1.0);
            });

        egui::CollapsingHeader::new("Amp ADSR & FX")
            .default_open(true)
            .show(ui, |ui| {
                changed |= slider(ui, "Attack (s)", &mut p.attack, 0.001..=1.2);
                changed |= slider(ui, "Decay (s)", &mut p.decay, 0.01..=2.0);
                changed |= slider(ui, "Sustain", &mut p.sustain, 0.0..=1.0);
                changed |= slider(ui, "Release (s)", &mut p.release, 0.01..=2.0);
                ui.separator();
                changed |= slider(ui, "Drive", &mut p.drive, 0.0..=1.0);
                changed |= slider(ui, "Chorus", &mut p.chorus_mix, 0.0..=1.0);
                changed |= slider(ui, "Reverb", &mut p.reverb_mix, 0.0..=1.0);
            });
    });

    if changed {
        actions.push(SynthUiAction::ParamsChanged);
    }
}

fn show_sampler_ui(
    ui: &mut egui::Ui,
    p: &mut SamplerParams,
    actions: &mut Vec<SynthUiAction>,
) {
    ui.label(egui::RichText::new("SAMPLER / DRUM CHANNEL").strong().color(Color32::from_rgb(100, 215, 165)));
    ui.add_space(4.0);

    let loaded_label = p
        .sample_path
        .as_deref()
        .and_then(|s| std::path::Path::new(s).file_name())
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| format!("Built-in Synth ({})", p.builtin_drum.label()));

    ui.label(format!("Active: {loaded_label}"));

    ui.horizontal(|ui| {
        if ui.button("Load WAV / OGG...").clicked() {
            let dlg = rfd::FileDialog::new().add_filter("Audio Samples", &["wav", "ogg"]);
            if let Some(path) = dlg.pick_file() {
                actions.push(SynthUiAction::LoadSampleFile(path));
            }
        }
        if p.sample_path.is_some() && ui.button("Use Synth Drum").clicked() {
            actions.push(SynthUiAction::ClearSampleFile);
        }
    });

    ui.add_space(6.0);
    let mut changed = false;

    if p.sample_path.is_none() {
        ui.horizontal(|ui| {
            ui.label("Synth Drum:");
            egui::ComboBox::from_id_salt("builtin_drum_kind")
                .selected_text(p.builtin_drum.label())
                .show_ui(ui, |ui| {
                    for &d in BuiltinDrum::all() {
                        if ui.selectable_value(&mut p.builtin_drum, d, d.label()).changed() {
                            changed = true;
                        }
                    }
                });
        });
    }

    changed |= ui.checkbox(&mut p.one_shot, "One-Shot Mode (ignore MIDI pitch)").changed();
    if !p.one_shot {
        let mut rn = p.root_note as i32;
        if ui.add(egui::Slider::new(&mut rn, 24..=84).text("Root MIDI Note")).changed() {
            p.root_note = rn as u8;
            changed = true;
        }
    }
    changed |= slider(ui, "Pitch (st)", &mut p.pitch_offset, -24.0..=24.0);
    changed |= slider(ui, "Release (s)", &mut p.release, 0.02..=2.0);

    if changed {
        actions.push(SynthUiAction::ParamsChanged);
    }
}

fn slider(ui: &mut egui::Ui, label: &str, val: &mut f32, range: std::ops::RangeInclusive<f32>) -> bool {
    let mut changed = false;
    let default_val = (*range.start() + *range.end()) * 0.5;
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            Vec2::new(98.0, 16.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.label(egui::RichText::new(label).size(11.0).color(TEXT_SECONDARY));
            },
        );
        let resp = theme::studio_hslider(
            ui,
            val,
            range.clone(),
            default_val,
            Color32::from_rgb(165, 178, 202),
            108.0,
        );
        if resp.changed() {
            changed = true;
        }
        let fmt = if *range.end() >= 100.0 {
            format!("{:.0}", *val)
        } else if *range.end() >= 10.0 {
            format!("{:.1}", *val)
        } else {
            format!("{:.2}", *val)
        };
        ui.label(egui::RichText::new(fmt).monospace().size(10.0).color(TEXT_MUTED));
    });
    let _ = (BG_SURFACE, CYAN, EMERALD, TEXT_PRIMARY);
    changed
}
