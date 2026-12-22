use crate::theme::{self, AMBER, AMBER_SOFT, BG_BASE, BG_ELEVATED, BG_SURFACE, BG_WELL, BORDER_DEFAULT, BORDER_SUBTLE, EMERALD, GOLD, ROSE, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY};
use egui::{self, Color32, CornerRadius, Pos2, Rect, Stroke, Vec2};
use prism_core::Project;
use prism_dsp::AudioEngine;

pub enum MixerEvent {
    SelectTrack(usize),
    ProjectModified,
}

fn format_db(gain: f32) -> String {
    if gain <= 0.0005 {
        "-inf".into()
    } else {
        let db = 20.0 * gain.log10();
        if db >= 0.0 {
            format!("+{db:.1}dB")
        } else {
            format!("{db:.1}dB")
        }
    }
}

fn format_pan(pan: f32) -> String {
    if pan.abs() < 0.02 {
        "C".into()
    } else if pan < 0.0 {
        format!("L{:.0}", -pan * 100.0)
    } else {
        format!("R{:.0}", pan * 100.0)
    }
}

/// Studio Hardware Mixer Console with sculpted faders, segmented LED VU meters, pan, M/S LEDs & Master bus.
pub fn show_mixer_panel(
    ui: &mut egui::Ui,
    project: &mut Project,
    engine: &AudioEngine,
    active_track_idx: usize,
) -> Vec<MixerEvent> {
    let mut events = Vec::new();
    let mut dirty = false;

    ui.horizontal(|ui| {
        theme::section_header(ui, "MIXER CONSOLE", EMERALD);
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new("Double-click any fader or pan to reset  •  Click channel title to focus")
                .size(10.5)
                .color(TEXT_MUTED),
        );
    });
    ui.add_space(4.0);

    let fader_h = 92.0;

    egui::ScrollArea::horizontal()
        .id_salt("mixer_hscroll")
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                // --- Per-Track Channel Strips ---
                for (idx, track) in project.tracks.iter_mut().enumerate() {
                    let selected = idx == active_track_idx;
                    let accent = Color32::from_rgb(track.color[0], track.color[1], track.color[2]);
                    let strip_bg = if selected { BG_ELEVATED } else { BG_SURFACE };
                    let strip_stroke = if selected { accent } else { BORDER_DEFAULT };

                    egui::Frame::NONE
                        .fill(strip_bg)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(egui::Margin::symmetric(6, 6))
                        .stroke(Stroke::new(if selected { 1.4_f32 } else { 0.9_f32 }, strip_stroke))
                        .show(ui, |ui| {
                            ui.set_width(88.0);
                            ui.vertical_centered(|ui| {
                                // Top color strip + channel number pill
                                let (bar_r, _) =
                                    ui.allocate_exact_size(Vec2::new(82.0, 4.0), egui::Sense::hover());
                                ui.painter().rect_filled(bar_r, 2.0, accent);

                                ui.add_space(2.0);
                                let name_col = if selected { Color32::WHITE } else { TEXT_PRIMARY };
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(&track.name)
                                                .size(11.0)
                                                .strong()
                                                .color(name_col),
                                        )
                                        .frame(false)
                                        .truncate(),
                                    )
                                    .clicked()
                                {
                                    events.push(MixerEvent::SelectTrack(idx));
                                }

                                // Sculpted Hardware Fader + Segmented Stereo LED VU Meter
                                let (pk_l, pk_r) = engine.track_peaks(idx);
                                ui.horizontal(|ui| {
                                    ui.add_space(10.0);
                                    let fresp = theme::studio_fader(
                                        ui,
                                        &mut track.volume,
                                        0.0..=1.3,
                                        0.85,
                                        accent,
                                        fader_h,
                                    );
                                    if fresp.changed() {
                                        dirty = true;
                                    }
                                    ui.add_space(6.0);
                                    theme::segmented_vu_meter(
                                        ui,
                                        pk_l,
                                        pk_r,
                                        Vec2::new(16.0, fader_h),
                                        false,
                                    );
                                });

                                ui.add_space(2.0);
                                // Recessed LCD dB readout
                                egui::Frame::NONE
                                    .fill(BG_WELL)
                                    .corner_radius(CornerRadius::same(3))
                                    .inner_margin(egui::Margin::symmetric(6, 1))
                                    .stroke(Stroke::new(0.7_f32, BORDER_SUBTLE))
                                    .show(ui, |ui| {
                                        ui.label(
                                            egui::RichText::new(format_db(track.volume))
                                                .monospace()
                                                .size(10.0)
                                                .color(TEXT_SECONDARY),
                                        );
                                    });

                                ui.add_space(3.0);
                                // Bottom row: Pan DragValue + M / S LED pads
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 3.0;
                                    ui.add_space(2.0);
                                    let pan_resp = ui.add(
                                        egui::DragValue::new(&mut track.pan)
                                            .speed(0.02)
                                            .range(-1.0..=1.0)
                                            .custom_formatter(|v, _| format_pan(v as f32)),
                                    );
                                    if pan_resp.double_clicked() {
                                        track.pan = 0.0;
                                        dirty = true;
                                    } else if pan_resp.changed() {
                                        dirty = true;
                                    }

                                    if theme::led_pad(ui, "M", track.mute, ROSE, Vec2::new(19.0, 17.0))
                                        .on_hover_text("Mute channel")
                                        .clicked()
                                    {
                                        track.mute = !track.mute;
                                        dirty = true;
                                    }
                                    if theme::led_pad(ui, "S", track.solo, GOLD, Vec2::new(19.0, 17.0))
                                        .on_hover_text("Solo channel")
                                        .clicked()
                                    {
                                        track.solo = !track.solo;
                                        dirty = true;
                                    }
                                });
                            });
                        });
                    ui.add_space(5.0);
                }

                // Subtle vertical divider before Master Bus
                let (sep_r, _) = ui.allocate_exact_size(Vec2::new(8.0, fader_h + 68.0), egui::Sense::hover());
                ui.painter().line_segment(
                    [
                        Pos2::new(sep_r.center().x, sep_r.min.y + 8.0),
                        Pos2::new(sep_r.center().x, sep_r.max.y - 8.0),
                    ],
                    Stroke::new(1.0_f32, BORDER_DEFAULT),
                );
                ui.add_space(4.0);

                // --- MASTER BUS STRIP ---
                let (m_l, m_r) = engine.master_peaks();
                egui::Frame::NONE
                    .fill(Color32::from_rgb(34, 30, 40))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .stroke(Stroke::new(1.4_f32, AMBER))
                    .show(ui, |ui| {
                        ui.set_width(96.0);
                        ui.vertical_centered(|ui| {
                            let (bar_r, _) =
                                ui.allocate_exact_size(Vec2::new(88.0, 4.0), egui::Sense::hover());
                            ui.painter().rect_filled(bar_r, 2.0, AMBER);

                            ui.add_space(2.0);
                            ui.label(
                                egui::RichText::new("MASTER")
                                    .size(11.0)
                                    .strong()
                                    .color(AMBER_SOFT),
                            );

                            ui.horizontal(|ui| {
                                ui.add_space(12.0);
                                let fresp = theme::studio_fader(
                                    ui,
                                    &mut project.master_volume,
                                    0.0..=1.4,
                                    1.0,
                                    AMBER,
                                    fader_h,
                                );
                                if fresp.changed() {
                                    dirty = true;
                                }
                                ui.add_space(6.0);
                                theme::segmented_vu_meter(
                                    ui,
                                    m_l,
                                    m_r,
                                    Vec2::new(18.0, fader_h),
                                    false,
                                );
                            });

                            ui.add_space(2.0);
                            egui::Frame::NONE
                                .fill(BG_WELL)
                                .corner_radius(CornerRadius::same(3))
                                .inner_margin(egui::Margin::symmetric(6, 1))
                                .stroke(Stroke::new(0.7_f32, Color32::from_rgba_unmultiplied(255, 156, 66, 95)))
                                .show(ui, |ui| {
                                    ui.label(
                                        egui::RichText::new(format_db(project.master_volume))
                                            .monospace()
                                            .size(10.0)
                                            .color(AMBER_SOFT),
                                    );
                                });

                            ui.add_space(4.0);
                            // True-peak limiter badge
                            egui::Frame::NONE
                                .fill(BG_BASE)
                                .corner_radius(CornerRadius::same(4))
                                .inner_margin(egui::Margin::symmetric(6, 2))
                                .stroke(Stroke::new(0.7_f32, BORDER_SUBTLE))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        let (led, _) = ui.allocate_exact_size(Vec2::splat(6.0), egui::Sense::hover());
                                        ui.painter().circle_filled(led.center(), 3.0, EMERALD);
                                        ui.label(
                                            egui::RichText::new("LIMITER")
                                                .size(9.0)
                                                .strong()
                                                .color(TEXT_SECONDARY),
                                        );
                                    });
                                });
                        });
                    });
            });
        });

    if dirty {
        events.push(MixerEvent::ProjectModified);
    }

    // Subtle top border highlight across the mixer dock
    let _ = Rect::NOTHING;
    events
}
