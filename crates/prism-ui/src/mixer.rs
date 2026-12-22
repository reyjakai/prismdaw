use egui::{self, Color32, Pos2, Rect, Stroke, Vec2};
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

fn draw_vertical_meter(ui: &mut egui::Ui, peak_l: f32, peak_r: f32, height: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(14.0, height), egui::Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 2.0, Color32::from_rgb(16, 18, 22));
    p.rect_stroke(
        rect,
        2.0,
        Stroke::new(0.8_f32, Color32::from_rgb(50, 54, 64)),
        egui::StrokeKind::Inside,
    );

    let inner_h = (rect.height() - 4.0).max(1.0);
    let draw_ch = |x0: f32, x1: f32, v: f32| {
        let clamped = v.clamp(0.0, 1.0);
        if clamped < 0.005 {
            return;
        }
        let h = clamped * inner_h;
        let y_top = rect.max.y - 2.0 - h;
        let col = if clamped > 0.90 {
            Color32::from_rgb(245, 72, 72)
        } else if clamped > 0.70 {
            Color32::from_rgb(245, 195, 65)
        } else {
            Color32::from_rgb(80, 225, 130)
        };
        p.rect_filled(
            Rect::from_min_max(Pos2::new(x0, y_top), Pos2::new(x1, rect.max.y - 2.0)),
            1.0,
            col,
        );
    };

    draw_ch(rect.min.x + 2.0, rect.center().x - 0.5, peak_l);
    draw_ch(rect.center().x + 0.5, rect.max.x - 2.0, peak_r);
}

/// Bottom DAW Mixer Console with per-track vertical faders, stereo VU meters, Pan, Mute/Solo, and Master strip.
pub fn show_mixer_panel(
    ui: &mut egui::Ui,
    project: &mut Project,
    engine: &AudioEngine,
    active_track_idx: usize,
) -> Vec<MixerEvent> {
    let mut events = Vec::new();
    let mut dirty = false;

    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("MIXER")
                .strong()
                .color(Color32::from_rgb(130, 224, 168)),
        );
        ui.separator();
        ui.label(
            egui::RichText::new("Per-track volume, pan, mute/solo & live stereo meters (double-click fader to reset)")
                .small()
                .color(Color32::from_gray(145)),
        );
    });
    ui.add_space(3.0);

    let fader_h = 88.0;

    egui::ScrollArea::horizontal().show(ui, |ui| {
        ui.horizontal_top(|ui| {
            // --- Per-Track Channel Strips ---
            for (idx, track) in project.tracks.iter_mut().enumerate() {
                let selected = idx == active_track_idx;
                let accent = Color32::from_rgb(track.color[0], track.color[1], track.color[2]);
                let bg = if selected {
                    Color32::from_rgb(40, 45, 58)
                } else {
                    Color32::from_rgb(28, 31, 38)
                };

                egui::Frame::NONE
                    .fill(bg)
                    .corner_radius(4.0)
                    .inner_margin(6.0)
                    .stroke(Stroke::new(
                        if selected { 1.4_f32 } else { 0.8_f32 },
                        if selected { accent } else { Color32::from_gray(52) },
                    ))
                    .show(ui, |ui| {
                        ui.set_width(82.0);
                        ui.vertical_centered(|ui| {
                            // Color strip header + track selector
                            let (bar_r, _) =
                                ui.allocate_exact_size(Vec2::new(78.0, 4.0), egui::Sense::hover());
                            ui.painter().rect_filled(bar_r, 1.5, accent);

                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(&track.name).small().strong(),
                                    )
                                    .frame(false)
                                    .truncate(),
                                )
                                .clicked()
                            {
                                events.push(MixerEvent::SelectTrack(idx));
                            }

                            // Vertical Fader + Stereo VU Meter side-by-side
                            let (pk_l, pk_r) = engine.track_peaks(idx);
                            ui.horizontal(|ui| {
                                ui.add_space(10.0);
                                ui.spacing_mut().slider_width = fader_h;
                                let resp = ui.add(
                                    egui::Slider::new(&mut track.volume, 0.0..=1.3)
                                        .vertical()
                                        .show_value(false),
                                );
                                if resp.double_clicked() {
                                    track.volume = 0.85;
                                    dirty = true;
                                } else if resp.changed() {
                                    dirty = true;
                                }
                                ui.add_space(4.0);
                                draw_vertical_meter(ui, pk_l, pk_r, fader_h);
                            });

                            // dB readout
                            ui.label(
                                egui::RichText::new(format_db(track.volume))
                                    .monospace()
                                    .size(10.0)
                                    .color(Color32::from_gray(190)),
                            );

                            // Pan control
                            ui.horizontal(|ui| {
                                ui.add_space(4.0);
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

                                // M / S buttons
                                let m_btn = egui::Button::new(egui::RichText::new("M").small()).fill(
                                    if track.mute {
                                        Color32::from_rgb(195, 58, 58)
                                    } else {
                                        Color32::from_rgb(46, 50, 60)
                                    },
                                );
                                if ui.add(m_btn).clicked() {
                                    track.mute = !track.mute;
                                    dirty = true;
                                }
                                let s_btn = egui::Button::new(egui::RichText::new("S").small()).fill(
                                    if track.solo {
                                        Color32::from_rgb(215, 165, 45)
                                    } else {
                                        Color32::from_rgb(46, 50, 60)
                                    },
                                );
                                if ui.add(s_btn).clicked() {
                                    track.solo = !track.solo;
                                    dirty = true;
                                }
                            });
                        });
                    });
                ui.add_space(4.0);
            }

            ui.separator();

            // --- MASTER Channel Strip ---
            let (m_l, m_r) = engine.master_peaks();
            egui::Frame::NONE
                .fill(Color32::from_rgb(36, 33, 42))
                .corner_radius(4.0)
                .inner_margin(6.0)
                .stroke(Stroke::new(1.2_f32, Color32::from_rgb(245, 148, 70)))
                .show(ui, |ui| {
                    ui.set_width(86.0);
                    ui.vertical_centered(|ui| {
                        let (bar_r, _) =
                            ui.allocate_exact_size(Vec2::new(80.0, 4.0), egui::Sense::hover());
                        ui.painter()
                            .rect_filled(bar_r, 1.5, Color32::from_rgb(245, 148, 70));

                        ui.label(
                            egui::RichText::new("MASTER")
                                .small()
                                .strong()
                                .color(Color32::from_rgb(255, 185, 110)),
                        );

                        ui.horizontal(|ui| {
                            ui.add_space(12.0);
                            ui.spacing_mut().slider_width = fader_h;
                            let resp = ui.add(
                                egui::Slider::new(&mut project.master_volume, 0.0..=1.4)
                                    .vertical()
                                    .show_value(false),
                            );
                            if resp.double_clicked() {
                                project.master_volume = 1.0;
                                dirty = true;
                            } else if resp.changed() {
                                dirty = true;
                            }
                            ui.add_space(4.0);
                            draw_vertical_meter(ui, m_l, m_r, fader_h);
                        });

                        ui.label(
                            egui::RichText::new(format_db(project.master_volume))
                                .monospace()
                                .size(10.0)
                                .color(Color32::from_rgb(255, 200, 140)),
                        );
                        ui.label(
                            egui::RichText::new("Limiter ON")
                                .size(9.5)
                                .color(Color32::from_gray(145)),
                        );
                    });
                });
        });
    });

    if dirty {
        events.push(MixerEvent::ProjectModified);
    }

    events
}
