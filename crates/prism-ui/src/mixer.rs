use crate::theme::{
    self, AMBER, AMBER_SOFT, BG_BASE, BG_ELEVATED, BG_SURFACE, BG_WELL, BORDER_DEFAULT,
    BORDER_HAIRLINE, BORDER_SUBTLE, EMERALD, GOLD, ROSE, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};
use egui::{self, Color32, CornerRadius, Pos2, Stroke, Vec2};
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
            format!("+{db:.1}")
        } else {
            format!("{db:.1}")
        }
    }
}

/// SSL / Ableton-inspired Studio Mixer Console with machined faders, rotary pan dials,
/// calm graphite segmented VU meters (lit only by live audio!), and tactile M/S micro-pads.
pub fn show_mixer_panel(
    ui: &mut egui::Ui,
    project: &mut Project,
    engine: &AudioEngine,
    active_track_idx: usize,
) -> Vec<MixerEvent> {
    let mut events = Vec::new();
    let mut dirty = false;

    ui.horizontal(|ui| {
        theme::section_header(ui, "MIXER", TEXT_MUTED);
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new("Double-click fader or pan to reset  •  Click channel name to focus")
                .size(10.5)
                .color(TEXT_MUTED),
        );
    });
    ui.add_space(4.0);

    let fader_h = 90.0;

    egui::ScrollArea::horizontal()
        .id_salt("mixer_hscroll")
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;

                // --- Per-Track Channel Strips ---
                for (idx, track) in project.tracks.iter_mut().enumerate() {
                    let selected = idx == active_track_idx;
                    let accent = Color32::from_rgb(track.color[0], track.color[1], track.color[2]);
                    let strip_bg = if selected { BG_ELEVATED } else { BG_SURFACE };
                    let strip_stroke = if selected {
                        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 155)
                    } else {
                        BORDER_HAIRLINE
                    };

                    egui::Frame::NONE
                        .fill(strip_bg)
                        .corner_radius(CornerRadius::same(5))
                        .inner_margin(egui::Margin::symmetric(6, 6))
                        .stroke(Stroke::new(1.0_f32, strip_stroke))
                        .show(ui, |ui| {
                            ui.set_width(82.0);
                            ui.vertical_centered(|ui| {
                                ui.spacing_mut().item_spacing.y = 3.5;

                                // Crisp 3px color strip header
                                let (bar_r, _) = ui.allocate_exact_size(
                                    Vec2::new(76.0, 3.0),
                                    egui::Sense::hover(),
                                );
                                ui.painter().rect_filled(bar_r, 1.5, accent);

                                // Channel name button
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

                                // Machined Hardware Fader + Calm Graphite 18-seg Stereo VU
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
                                        Vec2::new(14.0, fader_h),
                                        false,
                                    );
                                });

                                // Recessed tabular dB readout
                                egui::Frame::NONE
                                    .fill(BG_WELL)
                                    .corner_radius(CornerRadius::same(3))
                                    .inner_margin(egui::Margin::symmetric(6, 1))
                                    .stroke(Stroke::new(0.7_f32, BORDER_HAIRLINE))
                                    .show(ui, |ui| {
                                        ui.label(
                                            egui::RichText::new(format!("{} dB", format_db(track.volume)))
                                                .monospace()
                                                .size(9.5)
                                                .color(TEXT_SECONDARY),
                                        );
                                    });

                                // Bottom control row: Rotary Pan Dial + M / S LED micro-pads
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    ui.add_space(4.0);
                                    if theme::micro_pan_knob(ui, &mut track.pan, 20.0).changed() {
                                        dirty = true;
                                    }
                                    ui.add_space(2.0);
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
                }

                // Hairline architectural divider before Master Bus
                let (sep_r, _) =
                    ui.allocate_exact_size(Vec2::new(12.0, fader_h + 68.0), egui::Sense::hover());
                ui.painter().line_segment(
                    [
                        Pos2::new(sep_r.center().x, sep_r.min.y + 6.0),
                        Pos2::new(sep_r.center().x, sep_r.max.y - 6.0),
                    ],
                    Stroke::new(1.0_f32, BORDER_SUBTLE),
                );

                // --- MASTER BUS STRIP ---
                let (m_l, m_r) = engine.master_peaks();
                egui::Frame::NONE
                    .fill(Color32::from_rgb(28, 29, 36))
                    .corner_radius(CornerRadius::same(5))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .stroke(Stroke::new(
                        1.0_f32,
                        Color32::from_rgba_unmultiplied(AMBER.r(), AMBER.g(), AMBER.b(), 150),
                    ))
                    .show(ui, |ui| {
                        ui.set_width(92.0);
                        ui.vertical_centered(|ui| {
                            ui.spacing_mut().item_spacing.y = 3.5;

                            let (bar_r, _) =
                                ui.allocate_exact_size(Vec2::new(84.0, 3.0), egui::Sense::hover());
                            ui.painter().rect_filled(bar_r, 1.5, AMBER);

                            ui.label(
                                egui::RichText::new("MASTER")
                                    .size(10.5)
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
                                    Vec2::new(16.0, fader_h),
                                    false,
                                );
                            });

                            egui::Frame::NONE
                                .fill(BG_WELL)
                                .corner_radius(CornerRadius::same(3))
                                .inner_margin(egui::Margin::symmetric(6, 1))
                                .stroke(Stroke::new(0.7_f32, BORDER_DEFAULT))
                                .show(ui, |ui| {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "{} dB",
                                            format_db(project.master_volume)
                                        ))
                                        .monospace()
                                        .size(9.5)
                                        .color(AMBER_SOFT),
                                    );
                                });

                            // Subtle true-peak limiter indicator
                            egui::Frame::NONE
                                .fill(BG_BASE)
                                .corner_radius(CornerRadius::same(3))
                                .inner_margin(egui::Margin::symmetric(6, 2))
                                .stroke(Stroke::new(0.7_f32, BORDER_HAIRLINE))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        let (led, _) = ui
                                            .allocate_exact_size(Vec2::splat(5.5), egui::Sense::hover());
                                        ui.painter().circle_filled(led.center(), 2.5, EMERALD);
                                        ui.label(
                                            egui::RichText::new("LIMIT")
                                                .size(9.0)
                                                .strong()
                                                .color(TEXT_MUTED),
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

    events
}
