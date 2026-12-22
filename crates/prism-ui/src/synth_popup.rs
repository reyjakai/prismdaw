use crate::synth_ui::SynthUiAction;
use crate::user_data::is_builtin_preset_name;
use egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};
use prism_core::PrismSynthParams;
use prism_dsp::{analyze_wav_for_resynthesis, compute_preview_spectrum};
use std::f32::consts::{PI, TAU};

pub enum SynthPopupEvent {
    Action(SynthUiAction),
    PreviewOn { pitch: u8, velocity: f32 },
    PreviewOff { pitch: u8 },
}

/// Custom vector-drawn Harmor-style rotary knob (vertical drag to turn, double-click to reset).
/// Uses a fixed-size centered sub-UI so multiple knobs pack cleanly inside `ui.horizontal()`.
fn rotary_knob(
    ui: &mut egui::Ui,
    label: &str,
    val: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    default_val: f32,
    accent: Color32,
    diameter: f32,
    logarithmic: bool,
) -> bool {
    let min = *range.start();
    let max = *range.end();
    let mut changed = false;

    let col_w = (diameter + 18.0).max(52.0);
    let total_h = diameter + 20.0;

    ui.allocate_ui_with_layout(
        Vec2::new(col_w, total_h),
        egui::Layout::top_down(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            let (rect, resp) = ui.allocate_exact_size(Vec2::splat(diameter), Sense::click_and_drag());

            let to_norm = |v: f32| -> f32 {
                if logarithmic && min > 0.0 && max > min {
                    ((v.clamp(min, max).ln() - min.ln()) / (max.ln() - min.ln())).clamp(0.0, 1.0)
                } else {
                    ((v - min) / (max - min).max(1e-6)).clamp(0.0, 1.0)
                }
            };
            let from_norm = |t: f32| -> f32 {
                let t = t.clamp(0.0, 1.0);
                if logarithmic && min > 0.0 && max > min {
                    (min.ln() + t * (max.ln() - min.ln())).exp()
                } else {
                    min + t * (max - min)
                }
            };

            if resp.double_clicked() {
                *val = default_val.clamp(min, max);
                changed = true;
            } else if resp.dragged() {
                let speed = if ui.input(|i| i.modifiers.shift) {
                    0.0018
                } else {
                    0.0055
                };
                let delta = -resp.drag_delta().y * speed;
                let next = from_norm(to_norm(*val) + delta);
                if (next - *val).abs() > 1e-6 {
                    *val = next;
                    changed = true;
                }
            }

            let norm = to_norm(*val);
            let p = ui.painter_at(rect.expand(4.0));
            let center = rect.center();
            let radius = diameter * 0.46;

            // Sweeps from 7:30 clockwise 270 degrees to 4:30
            let start_ang = 0.75 * PI;
            let sweep = 1.50 * PI;
            let cur_ang = start_ang + norm * sweep;

            // Outer dark track arc (16 crisp segments keeps CPU drag blazing fast!)
            let segs = 16;
            let r_arc = radius + 2.5;
            for i in 0..segs {
                let a0 = start_ang + (i as f32 / segs as f32) * sweep;
                let a1 = start_ang + ((i + 1) as f32 / segs as f32) * sweep;
                let p0 = Pos2::new(center.x + a0.cos() * r_arc, center.y + a0.sin() * r_arc);
                let p1 = Pos2::new(center.x + a1.cos() * r_arc, center.y + a1.sin() * r_arc);
                p.line_segment([p0, p1], Stroke::new(2.8_f32, Color32::from_rgb(18, 20, 25)));
            }

            // Lit glowing value arc
            let lit_segs = ((norm * segs as f32).round() as usize).clamp(0, segs);
            for i in 0..lit_segs {
                let a0 = start_ang + (i as f32 / segs as f32) * sweep;
                let a1 = start_ang + ((i + 1) as f32 / segs as f32) * sweep;
                let p0 = Pos2::new(center.x + a0.cos() * r_arc, center.y + a0.sin() * r_arc);
                let p1 = Pos2::new(center.x + a1.cos() * r_arc, center.y + a1.sin() * r_arc);
                p.line_segment([p0, p1], Stroke::new(3.0_f32, accent));
            }

            // Metallic knob cap
            let body_col = if resp.hovered() || resp.dragged() {
                Color32::from_rgb(82, 88, 102)
            } else {
                Color32::from_rgb(56, 60, 72)
            };
            p.circle_filled(center, radius - 1.5, Color32::from_rgb(20, 22, 28));
            p.circle_filled(center, radius - 3.5, body_col);
            p.circle_stroke(
                center,
                radius - 3.5,
                Stroke::new(1.0_f32, Color32::from_rgb(104, 112, 128)),
            );

            // Indicator needle
            let inner = radius * 0.22;
            let outer = radius - 5.0;
            p.line_segment(
                [
                    Pos2::new(center.x + cur_ang.cos() * inner, center.y + cur_ang.sin() * inner),
                    Pos2::new(center.x + cur_ang.cos() * outer, center.y + cur_ang.sin() * outer),
                ],
                Stroke::new(2.2_f32, Color32::WHITE),
            );

            let val_str = if max >= 500.0 {
                format!("{:.0} Hz", *val)
            } else if max >= 10.0 {
                format!("{:.1}", *val)
            } else {
                format!("{:.2}", *val)
            };
            resp.on_hover_text(format!(
                "{label}: {val_str}\nDrag vertically (Shift = fine) • Double-click to reset"
            ));

            ui.label(
                egui::RichText::new(label)
                    .size(9.5)
                    .color(Color32::from_gray(205)),
            );
        },
    );

    changed
}

/// Custom vector-drawn Harmor-style vertical lever/fader (drag up/down, double-click to reset).
/// Uses a fixed-size centered sub-UI so multiple levers pack cleanly side-by-side.
fn vertical_lever(
    ui: &mut egui::Ui,
    label: &str,
    val: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    default_val: f32,
    accent: Color32,
    height: f32,
) -> bool {
    let min = *range.start();
    let max = *range.end();
    let mut changed = false;

    let col_w = 38.0;
    let total_h = height + 18.0;

    ui.allocate_ui_with_layout(
        Vec2::new(col_w, total_h),
        egui::Layout::top_down(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(22.0, height), Sense::click_and_drag());

            if resp.double_clicked() {
                *val = default_val.clamp(min, max);
                changed = true;
            } else if resp.dragged() || resp.clicked() {
                if let Some(pos) = resp.interact_pointer_pos() {
                    let t = (1.0 - (pos.y - (rect.min.y + 5.0)) / (rect.height() - 10.0))
                        .clamp(0.0, 1.0);
                    let next = min + t * (max - min);
                    if (next - *val).abs() > 1e-6 {
                        *val = next;
                        changed = true;
                    }
                }
            }

            let norm = ((*val - min) / (max - min).max(1e-6)).clamp(0.0, 1.0);
            let p = ui.painter_at(rect);
            let cx = rect.center().x;

            // Recessed vertical rail
            let rail = Rect::from_min_max(
                Pos2::new(cx - 2.5, rect.min.y + 4.0),
                Pos2::new(cx + 2.5, rect.max.y - 4.0),
            );
            p.rect_filled(rail, 2.0, Color32::from_rgb(16, 18, 23));

            // Subtle tick marks along the rail
            for step in 0..=4 {
                let y = rail.min.y + (step as f32 / 4.0) * rail.height();
                p.line_segment(
                    [Pos2::new(cx - 8.0, y), Pos2::new(cx - 4.5, y)],
                    Stroke::new(1.0_f32, Color32::from_rgb(66, 72, 86)),
                );
                p.line_segment(
                    [Pos2::new(cx + 4.5, y), Pos2::new(cx + 8.0, y)],
                    Stroke::new(1.0_f32, Color32::from_rgb(66, 72, 86)),
                );
            }

            // Glowing fill from bottom up to thumb
            let thumb_y = rail.max.y - norm * rail.height();
            let fill_rect = Rect::from_min_max(
                Pos2::new(cx - 2.0, thumb_y),
                Pos2::new(cx + 2.0, rail.max.y),
            );
            p.rect_filled(fill_rect, 1.5, accent);

            // Hardware lever handle
            let handle = Rect::from_center_size(Pos2::new(cx, thumb_y), Vec2::new(17.0, 8.0));
            p.rect_filled(
                handle,
                2.0,
                if resp.hovered() || resp.dragged() {
                    Color32::from_rgb(142, 150, 166)
                } else {
                    Color32::from_rgb(102, 110, 124)
                },
            );
            p.line_segment(
                [
                    Pos2::new(handle.min.x + 2.0, thumb_y),
                    Pos2::new(handle.max.x - 2.0, thumb_y),
                ],
                Stroke::new(1.2_f32, Color32::from_rgb(20, 22, 26)),
            );

            resp.on_hover_text(format!("{label}: {:.2} (double-click to reset)", *val));
            ui.label(
                egui::RichText::new(label)
                    .size(9.5)
                    .color(Color32::from_gray(200)),
            );
        },
    );

    changed
}

/// Draw tiny Saw & Square waveform icons (just like Harmor's Timbre section!).
fn draw_waveform_box(ui: &mut egui::Ui, is_square: bool, active_amt: f32) {
    ui.allocate_ui_with_layout(
        Vec2::new(38.0, 56.0),
        egui::Layout::top_down(egui::Align::Center),
        |ui| {
            ui.add_space(4.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(34.0, 26.0), Sense::hover());
            let p = ui.painter_at(rect);
            p.rect_filled(rect, 3.0, Color32::from_rgb(20, 24, 32));
            p.rect_stroke(
                rect,
                3.0,
                Stroke::new(1.0_f32, Color32::from_rgb(76, 86, 106)),
                egui::StrokeKind::Inside,
            );
            let col = Color32::from_rgba_unmultiplied(
                120,
                215,
                255,
                (90.0 + active_amt.clamp(0.0, 1.0) * 165.0) as u8,
            );
            let r = rect.shrink(4.0);
            if is_square {
                let pts = [
                    Pos2::new(r.min.x, r.max.y),
                    Pos2::new(r.min.x, r.min.y),
                    Pos2::new(r.center().x, r.min.y),
                    Pos2::new(r.center().x, r.max.y),
                    Pos2::new(r.max.x, r.max.y),
                    Pos2::new(r.max.x, r.center().y),
                ];
                p.add(egui::Shape::line(pts.to_vec(), Stroke::new(1.7_f32, col)));
            } else {
                let pts = [
                    Pos2::new(r.min.x, r.max.y),
                    Pos2::new(r.min.x, r.min.y),
                    Pos2::new(r.max.x, r.max.y),
                ];
                p.add(egui::Shape::line(pts.to_vec(), Stroke::new(1.7_f32, col)));
            }
            ui.label(
                egui::RichText::new(if is_square { "SQR" } else { "SAW" })
                    .size(9.0)
                    .color(Color32::from_gray(175)),
            );
        },
    );
}

fn section_card(
    ui: &mut egui::Ui,
    title: &str,
    title_col: Color32,
    fill: Color32,
    stroke: Color32,
    width: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    egui::Frame::NONE
        .fill(fill)
        .corner_radius(5.0)
        .inner_margin(egui::Margin::symmetric(8, 7))
        .stroke(Stroke::new(1.0_f32, stroke))
        .show(ui, |ui| {
            ui.set_min_width(width);
            ui.set_max_width(width);
            ui.vertical(|ui| {
                ui.label(egui::RichText::new(title).size(10.0).strong().color(title_col));
                ui.add_space(4.0);
                add_contents(ui);
            });
        });
}

/// Floating Harmor-inspired `PrismSynth` studio popup window with rotary knobs, vertical levers,
/// live 64-partial spectrum display, editable/saveable presets, and interactive audition keyboard!
#[allow(clippy::too_many_arguments)]
pub fn show_prism_synth_popup(
    ctx: &egui::Context,
    open: &mut bool,
    track_name: &str,
    p: &mut PrismSynthParams,
    user_presets: &[PrismSynthParams],
    save_preset_open: &mut bool,
    save_preset_buf: &mut String,
    time_sec: f32,
    active_preview_key: &mut Option<u8>,
) -> Vec<SynthPopupEvent> {
    let mut events = Vec::new();
    let mut changed = false;

    let maroon_chassis = Color32::from_rgb(66, 36, 44);
    let maroon_card = Color32::from_rgb(52, 28, 35);
    let maroon_stroke = Color32::from_rgb(108, 62, 74);

    let slate_chassis = Color32::from_rgb(33, 36, 44);
    let slate_card = Color32::from_rgb(26, 29, 36);
    let slate_stroke = Color32::from_rgb(62, 68, 82);

    let green = Color32::from_rgb(80, 232, 148);
    let cyan = Color32::from_rgb(92, 205, 255);
    let amber = Color32::from_rgb(255, 178, 72);
    let magenta = Color32::from_rgb(228, 108, 224);

    egui::Window::new(format!("PrismSynth — {track_name}"))
        .id(egui::Id::new("prism_synth_harmor_popup"))
        .open(open)
        .resizable(false)
        .collapsible(false)
        .fade_in(false)
        .fade_out(false)
        .default_pos(Pos2::new(280.0, 96.0))
        .fixed_size(Vec2::new(824.0, if *save_preset_open { 546.0 } else { 515.0 }))
        .frame(
            egui::Frame::window(&ctx.style())
                .fill(Color32::from_rgb(24, 26, 32))
                .stroke(Stroke::new(1.5_f32, Color32::from_rgb(108, 118, 140)))
                .shadow(egui::Shadow::NONE)
                .inner_margin(10.0),
        )
        .show(ctx, |ui| {
            // --- Top Header: Preset Selector + Save/Update/Delete + Resynth Loader ---
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("PRISM SYNTH")
                        .strong()
                        .size(15.0)
                        .color(amber),
                );
                ui.separator();

                let builtins = PrismSynthParams::presets();
                let mut picked = None;
                ui.label("Preset:");
                egui::ComboBox::from_id_salt("popup_prism_preset")
                    .width(160.0)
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
                                picked = Some(pr.clone());
                            }
                        }
                        if !user_presets.is_empty() {
                            ui.separator();
                            ui.label(
                                egui::RichText::new("User Presets")
                                    .small()
                                    .strong()
                                    .color(green),
                            );
                            for pr in user_presets {
                                if ui
                                    .selectable_label(
                                        p.preset_name == pr.preset_name,
                                        &pr.preset_name,
                                    )
                                    .clicked()
                                {
                                    picked = Some(pr.clone());
                                }
                            }
                        }
                    });
                if let Some(new_p) = picked {
                    *p = new_p;
                    changed = true;
                }

                let is_user_preset = !is_builtin_preset_name(&p.preset_name)
                    && user_presets
                        .iter()
                        .any(|u| u.preset_name.eq_ignore_ascii_case(&p.preset_name));

                if is_user_preset
                    && ui
                        .small_button("Save")
                        .on_hover_text("Overwrite this user preset with current knob tweaks")
                        .clicked()
                {
                    events.push(SynthPopupEvent::Action(SynthUiAction::SaveUserPreset(
                        p.preset_name.clone(),
                    )));
                }
                if ui
                    .small_button("Save As...")
                    .on_hover_text("Save tweaked knobs as a new custom preset (built-ins are always kept)")
                    .clicked()
                {
                    *save_preset_open = !*save_preset_open;
                    if *save_preset_open {
                        *save_preset_buf = if is_builtin_preset_name(&p.preset_name) {
                            format!("{} Custom", p.preset_name)
                        } else {
                            p.preset_name.clone()
                        };
                    }
                }
                if is_user_preset
                    && ui
                        .small_button("Del")
                        .on_hover_text("Delete this custom user preset")
                        .clicked()
                {
                    events.push(SynthPopupEvent::Action(SynthUiAction::DeleteUserPreset(
                        p.preset_name.clone(),
                    )));
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if p.resynth_profile.is_some() && ui.small_button("Clear Resynth").clicked() {
                        p.resynth_profile = None;
                        p.resynth_source = None;
                        p.resynth_mix = 0.0;
                        changed = true;
                    }
                    if ui.small_button("Load WAV Resynth...").clicked() {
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
                                    events.push(SynthPopupEvent::Action(
                                        SynthUiAction::StatusMessage(format!(
                                            "Resynthesized 64 partials from {}",
                                            path.display()
                                        )),
                                    ));
                                }
                                Err(e) => {
                                    events.push(SynthPopupEvent::Action(
                                        SynthUiAction::StatusMessage(format!(
                                            "Resynth failed: {e}"
                                        )),
                                    ));
                                }
                            }
                        }
                    }
                });
            });

            if *save_preset_open {
                ui.add_space(4.0);
                egui::Frame::NONE
                    .fill(Color32::from_rgb(36, 40, 50))
                    .corner_radius(4.0)
                    .inner_margin(egui::Margin::symmetric(8, 4))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(80, 165, 120)))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new("New Preset Name:")
                                    .small()
                                    .strong()
                                    .color(green),
                            );
                            let te = ui.add(
                                egui::TextEdit::singleline(save_preset_buf)
                                    .desired_width(240.0)
                                    .hint_text("e.g. My Warm Cyber Lead"),
                            );
                            let submit = ui.small_button("Save Preset").clicked()
                                || (te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                            if submit {
                                let name = save_preset_buf.trim().to_string();
                                if !name.is_empty() {
                                    events.push(SynthPopupEvent::Action(
                                        SynthUiAction::SaveUserPreset(name),
                                    ));
                                    *save_preset_open = false;
                                }
                            }
                            if ui.small_button("Cancel").clicked() {
                                *save_preset_open = false;
                            }
                        });
                    });
            }

            ui.add_space(6.0);

            // --- TOP FACEPLATE (Harmor Maroon Chassis) ---
            egui::Frame::NONE
                .fill(maroon_chassis)
                .corner_radius(6.0)
                .inner_margin(8.0)
                .stroke(Stroke::new(1.0_f32, maroon_stroke))
                .show(ui, |ui| {
                    // ROW 1: TIMBRE & ADDITIVE SHAPING | FILTERING SECTION
                    ui.horizontal_top(|ui| {
                        section_card(
                            ui,
                            "TIMBRE & ADDITIVE SHAPING",
                            Color32::from_rgb(248, 206, 180),
                            maroon_card,
                            maroon_stroke,
                            412.0,
                            |ui| {
                                ui.horizontal(|ui| {
                                    draw_waveform_box(ui, false, 1.0 - p.timbre_morph);
                                    changed |= rotary_knob(
                                        ui,
                                        "MIX",
                                        &mut p.timbre_morph,
                                        0.0..=1.0,
                                        0.5,
                                        cyan,
                                        36.0,
                                        false,
                                    );
                                    draw_waveform_box(ui, true, p.timbre_morph);
                                    changed |= rotary_knob(
                                        ui,
                                        "EVEN/ODD",
                                        &mut p.even_odd,
                                        -1.0..=1.0,
                                        0.0,
                                        cyan,
                                        36.0,
                                        false,
                                    );
                                    changed |= rotary_knob(
                                        ui,
                                        "SLOPE",
                                        &mut p.harmonic_slope,
                                        0.4..=2.4,
                                        1.1,
                                        amber,
                                        36.0,
                                        false,
                                    );
                                    if p.resynth_profile.is_some() {
                                        changed |= rotary_knob(
                                            ui,
                                            "RESYNTH",
                                            &mut p.resynth_mix,
                                            0.0..=1.0,
                                            0.65,
                                            green,
                                            36.0,
                                            false,
                                        );
                                    }
                                });
                            },
                        );

                        section_card(
                            ui,
                            "FILTERING SECTION (SPECTRAL LOWPASS)",
                            Color32::from_rgb(155, 245, 198),
                            maroon_card,
                            maroon_stroke,
                            350.0,
                            |ui| {
                                ui.horizontal(|ui| {
                                    changed |= rotary_knob(
                                        ui,
                                        "FREQ",
                                        &mut p.filter_cutoff,
                                        80.0..=16000.0,
                                        3450.0,
                                        green,
                                        40.0,
                                        true,
                                    );
                                    changed |= rotary_knob(
                                        ui,
                                        "RES",
                                        &mut p.filter_resonance,
                                        0.0..=1.0,
                                        0.22,
                                        magenta,
                                        36.0,
                                        false,
                                    );
                                    changed |= rotary_knob(
                                        ui,
                                        "ENV",
                                        &mut p.filter_env_amt,
                                        -3.0..=5.0,
                                        0.90,
                                        green,
                                        36.0,
                                        false,
                                    );
                                    changed |= rotary_knob(
                                        ui,
                                        "DECAY",
                                        &mut p.filter_decay,
                                        0.02..=2.0,
                                        0.22,
                                        green,
                                        36.0,
                                        false,
                                    );
                                });
                            },
                        );
                    });

                    ui.add_space(6.0);

                    // ROW 2: PRISM / HARM | UNISON (order + levers) | PHASER | LIVE SPECTRUM
                    ui.horizontal_top(|ui| {
                        section_card(
                            ui,
                            "PRISM / HARMONIZER",
                            Color32::from_rgb(240, 192, 224),
                            maroon_card,
                            maroon_stroke,
                            184.0,
                            |ui| {
                                ui.horizontal(|ui| {
                                    changed |= rotary_knob(
                                        ui,
                                        "PRISM",
                                        &mut p.prism,
                                        -1.0..=1.0,
                                        0.0,
                                        magenta,
                                        34.0,
                                        false,
                                    );
                                    changed |= rotary_knob(
                                        ui,
                                        "HARM",
                                        &mut p.harmonizer,
                                        0.0..=1.0,
                                        0.0,
                                        magenta,
                                        34.0,
                                        false,
                                    );
                                    changed |= rotary_knob(
                                        ui,
                                        "PLUCK",
                                        &mut p.pluck,
                                        0.0..=1.0,
                                        0.0,
                                        amber,
                                        34.0,
                                        false,
                                    );
                                });
                            },
                        );

                        section_card(
                            ui,
                            "UNISON",
                            Color32::from_rgb(175, 224, 255),
                            maroon_card,
                            maroon_stroke,
                            146.0,
                            |ui| {
                                ui.horizontal_top(|ui| {
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(48.0, 74.0),
                                        egui::Layout::top_down(egui::Align::Center),
                                        |ui| {
                                            ui.add_space(6.0);
                                            ui.label(
                                                egui::RichText::new("order")
                                                    .size(9.5)
                                                    .color(Color32::from_gray(195)),
                                            );
                                            let mut u = p.unison_voices as i32;
                                            if ui
                                                .add(
                                                    egui::DragValue::new(&mut u)
                                                        .range(1..=7)
                                                        .speed(0.1),
                                                )
                                                .changed()
                                            {
                                                p.unison_voices = u as u8;
                                                changed = true;
                                            }
                                            ui.add_space(4.0);
                                            ui.label(
                                                egui::RichText::new(format!(
                                                    "{:.0}ct",
                                                    p.unison_detune
                                                ))
                                                .size(9.0)
                                                .color(cyan),
                                            );
                                        },
                                    );
                                    changed |= vertical_lever(
                                        ui,
                                        "pan",
                                        &mut p.unison_pan,
                                        0.0..=1.0,
                                        0.80,
                                        cyan,
                                        56.0,
                                    );
                                    changed |= vertical_lever(
                                        ui,
                                        "pitch",
                                        &mut p.unison_detune,
                                        0.0..=55.0,
                                        15.5,
                                        cyan,
                                        56.0,
                                    );
                                });
                            },
                        );

                        section_card(
                            ui,
                            "PHASER",
                            Color32::from_rgb(185, 240, 220),
                            maroon_card,
                            maroon_stroke,
                            184.0,
                            |ui| {
                                ui.horizontal(|ui| {
                                    changed |= rotary_knob(
                                        ui,
                                        "MIX",
                                        &mut p.phaser_mix,
                                        0.0..=1.0,
                                        0.28,
                                        green,
                                        34.0,
                                        false,
                                    );
                                    changed |= rotary_knob(
                                        ui,
                                        "WIDTH",
                                        &mut p.phaser_width,
                                        0.5..=6.0,
                                        2.0,
                                        cyan,
                                        34.0,
                                        false,
                                    );
                                    changed |= rotary_knob(
                                        ui,
                                        "SPEED",
                                        &mut p.phaser_rate,
                                        0.05..=6.0,
                                        0.30,
                                        amber,
                                        34.0,
                                        false,
                                    );
                                });
                            },
                        );

                        section_card(
                            ui,
                            "64-PARTIAL SPECTRUM",
                            amber,
                            maroon_card,
                            maroon_stroke,
                            200.0,
                            |ui| {
                                let (rect, _) =
                                    ui.allocate_exact_size(Vec2::new(196.0, 74.0), Sense::hover());
                                let painter = ui.painter_at(rect);
                                painter.rect_filled(rect, 4.0, Color32::from_rgb(15, 17, 22));
                                painter.rect_stroke(
                                    rect,
                                    4.0,
                                    Stroke::new(1.0_f32, Color32::from_rgb(70, 74, 90)),
                                    egui::StrokeKind::Inside,
                                );
                                let phaser_phase = time_sec * p.phaser_rate * TAU;
                                let spec = compute_preview_spectrum(p, phaser_phase);
                                let bw = (rect.width() - 6.0) / spec.len() as f32;
                                for (i, &amp) in spec.iter().enumerate() {
                                    let h = amp * (rect.height() - 8.0);
                                    let x0 = rect.min.x + 3.0 + i as f32 * bw;
                                    let y0 = rect.max.y - 3.0 - h;
                                    let t = i as f32 / spec.len() as f32;
                                    let col = Color32::from_rgb(
                                        250,
                                        (190.0 - t * 95.0) as u8,
                                        (65.0 + t * 155.0) as u8,
                                    );
                                    painter.rect_filled(
                                        Rect::from_min_max(
                                            Pos2::new(x0, y0),
                                            Pos2::new(
                                                (x0 + bw - 0.7).max(x0 + 1.0),
                                                rect.max.y - 3.0,
                                            ),
                                        ),
                                        1.0,
                                        col,
                                    );
                                }
                            },
                        );
                    });
                });

            ui.add_space(6.0);

            // --- BOTTOM SLATE RACK: Amp ADSR Levers + FX Levers + Studio Readout ---
            egui::Frame::NONE
                .fill(slate_chassis)
                .corner_radius(6.0)
                .inner_margin(8.0)
                .stroke(Stroke::new(1.0_f32, slate_stroke))
                .show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        section_card(
                            ui,
                            "AMP ENVELOPE (ADSR)",
                            cyan,
                            slate_card,
                            slate_stroke,
                            182.0,
                            |ui| {
                                ui.horizontal(|ui| {
                                    changed |= vertical_lever(
                                        ui,
                                        "ATK",
                                        &mut p.attack,
                                        0.001..=1.2,
                                        0.005,
                                        cyan,
                                        68.0,
                                    );
                                    changed |= vertical_lever(
                                        ui,
                                        "DEC",
                                        &mut p.decay,
                                        0.01..=2.0,
                                        0.16,
                                        cyan,
                                        68.0,
                                    );
                                    changed |= vertical_lever(
                                        ui,
                                        "SUS",
                                        &mut p.sustain,
                                        0.0..=1.0,
                                        0.90,
                                        cyan,
                                        68.0,
                                    );
                                    changed |= vertical_lever(
                                        ui,
                                        "REL",
                                        &mut p.release,
                                        0.01..=2.0,
                                        0.075,
                                        cyan,
                                        68.0,
                                    );
                                });
                            },
                        );

                        section_card(
                            ui,
                            "FX RACK",
                            amber,
                            slate_card,
                            slate_stroke,
                            140.0,
                            |ui| {
                                ui.horizontal(|ui| {
                                    changed |= vertical_lever(
                                        ui,
                                        "DRIVE",
                                        &mut p.drive,
                                        0.0..=1.0,
                                        0.10,
                                        Color32::from_rgb(245, 92, 92),
                                        68.0,
                                    );
                                    changed |= vertical_lever(
                                        ui,
                                        "CHOR",
                                        &mut p.chorus_mix,
                                        0.0..=1.0,
                                        0.12,
                                        cyan,
                                        68.0,
                                    );
                                    changed |= vertical_lever(
                                        ui,
                                        "REV",
                                        &mut p.reverb_mix,
                                        0.0..=1.0,
                                        0.06,
                                        green,
                                        68.0,
                                    );
                                });
                            },
                        );

                        section_card(
                            ui,
                            "PATCH READOUT & CONTROLS",
                            Color32::from_gray(215),
                            slate_card,
                            slate_stroke,
                            416.0,
                            |ui| {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "Cutoff: {:.0} Hz  |  Unison: {}x ({:.1} ct)  |  Mix: {:.0}% SQR",
                                        p.filter_cutoff,
                                        p.unison_voices,
                                        p.unison_detune,
                                        p.timbre_morph * 100.0
                                    ))
                                    .size(11.0)
                                    .color(amber),
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new(
                                        "• Drag knobs up/down to dial  (hold Shift for fine precision)",
                                    )
                                    .small()
                                    .color(Color32::from_gray(178)),
                                );
                                ui.label(
                                    egui::RichText::new(
                                        "• Double-click any knob or vertical lever to reset to default",
                                    )
                                    .small()
                                    .color(Color32::from_gray(178)),
                                );
                                ui.label(
                                    egui::RichText::new(
                                        "• Click or glide across the 3-octave keyboard below to audition live",
                                    )
                                    .small()
                                    .color(Color32::from_gray(178)),
                                );
                                if let Some(src) = &p.resynth_source {
                                    ui.label(
                                        egui::RichText::new(format!("• Active WAV Resynth: {src}"))
                                            .small()
                                            .color(green),
                                    );
                                }
                            },
                        );
                    });
                });

            ui.add_space(6.0);

            // --- BOTTOM INTERACTIVE PIANO KEYBOARD (3 octaves C3..C6, Harmor-style!) ---
            let kb_w = ui.available_width().max(400.0);
            let kb_h = 60.0;
            let (kb_rect, kb_resp) =
                ui.allocate_exact_size(Vec2::new(kb_w, kb_h), Sense::click_and_drag());
            let kp = ui.painter_at(kb_rect);
            kp.rect_filled(kb_rect, 3.0, Color32::from_rgb(16, 18, 22));

            let start_midi: u8 = 48; // C3
            let end_midi: u8 = 84; // C6
            let white_notes: Vec<u8> = (start_midi..=end_midi)
                .filter(|&m| !matches!(m % 12, 1 | 3 | 6 | 8 | 10))
                .collect();
            let wk_w = kb_rect.width() / white_notes.len() as f32;

            let mut black_rects: Vec<(u8, Rect)> = Vec::new();
            let mut white_rects: Vec<(u8, Rect)> = Vec::new();

            for (i, &midi) in white_notes.iter().enumerate() {
                let x0 = kb_rect.min.x + i as f32 * wk_w;
                let r = Rect::from_min_max(
                    Pos2::new(x0 + 0.5, kb_rect.min.y + 1.0),
                    Pos2::new(x0 + wk_w - 0.5, kb_rect.max.y - 1.0),
                );
                white_rects.push((midi, r));
                let next = midi + 1;
                if next <= end_midi && matches!(next % 12, 1 | 3 | 6 | 8 | 10) {
                    let br = Rect::from_min_max(
                        Pos2::new(x0 + wk_w * 0.65, kb_rect.min.y + 1.0),
                        Pos2::new(x0 + wk_w * 1.35, kb_rect.min.y + kb_h * 0.62),
                    );
                    black_rects.push((next, br));
                }
            }

            // Mouse audition hit test (check black keys first since they overlap white keys)
            if kb_resp.is_pointer_button_down_on()
                && let Some(pos) = kb_resp.interact_pointer_pos()
            {
                let hit = black_rects
                    .iter()
                    .find(|(_, r)| r.contains(pos))
                    .or_else(|| white_rects.iter().find(|(_, r)| r.contains(pos)))
                    .map(|(m, _)| *m);
                if let Some(pitch) = hit
                    && *active_preview_key != Some(pitch)
                {
                    if let Some(old) = *active_preview_key {
                        events.push(SynthPopupEvent::PreviewOff { pitch: old });
                    }
                    events.push(SynthPopupEvent::PreviewOn {
                        pitch,
                        velocity: 0.88,
                    });
                    *active_preview_key = Some(pitch);
                }
            } else if let Some(old) = active_preview_key.take() {
                events.push(SynthPopupEvent::PreviewOff { pitch: old });
            }

            // Paint white keys
            for &(midi, r) in &white_rects {
                let pressed = *active_preview_key == Some(midi);
                let fill = if pressed {
                    amber
                } else {
                    Color32::from_rgb(232, 234, 240)
                };
                kp.rect_filled(r, 2.0, fill);
                kp.rect_stroke(
                    r,
                    2.0,
                    Stroke::new(0.8_f32, Color32::from_rgb(45, 48, 56)),
                    egui::StrokeKind::Inside,
                );
                if midi % 12 == 0 {
                    let oct = (midi as i32 / 12) - 1;
                    kp.text(
                        Pos2::new(r.center().x, r.max.y - 8.0),
                        egui::Align2::CENTER_CENTER,
                        format!("C{oct}"),
                        egui::FontId::proportional(9.0),
                        Color32::from_gray(95),
                    );
                }
            }

            // Paint black keys on top
            for &(midi, r) in &black_rects {
                let pressed = *active_preview_key == Some(midi);
                let fill = if pressed {
                    Color32::from_rgb(255, 145, 50)
                } else {
                    Color32::from_rgb(28, 30, 36)
                };
                kp.rect_filled(r, 1.5, fill);
                kp.rect_stroke(
                    r,
                    1.5,
                    Stroke::new(0.8_f32, Color32::from_rgb(10, 12, 16)),
                    egui::StrokeKind::Inside,
                );
            }
        });

    if changed {
        events.push(SynthPopupEvent::Action(SynthUiAction::ParamsChanged));
    }
    events
}
