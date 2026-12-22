use crate::theme::{
    self, AMBER, BG_BASE, BG_SURFACE, BG_VOID, BG_WELL, BORDER_DEFAULT, BORDER_SUBTLE, CYAN,
    EMERALD, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};
use egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};
use prism_core::{PlaylistClip, Project};
use std::time::Instant;

pub enum PlaylistEvent {
    SelectTrackAndPattern { track_idx: usize, pattern_id: u64 },
    SeekBeat(f64),
    UntetherFollow,
    ProjectModified,
}

pub struct PlaylistState {
    pub pixels_per_beat: f32,
    pub scroll_x_beats: f32,
    pub row_height: f32,
    dragging_clip: Option<(usize, u64, f64)>, // (track_idx, clip_id, grab_offset)
    middle_panning: bool,
    last_seek_beat: Option<f64>,
    last_seek_at: Instant,
}

impl Default for PlaylistState {
    fn default() -> Self {
        Self {
            pixels_per_beat: 28.0,
            scroll_x_beats: 0.0,
            row_height: 28.0,
            dragging_clip: None,
            middle_panning: false,
            last_seek_beat: None,
            last_seek_at: Instant::now() - std::time::Duration::from_secs(1),
        }
    }
}

impl PlaylistState {
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        project: &mut Project,
        active_track_idx: usize,
        playhead_beat: f64,
        playing: bool,
        follow_playhead: bool,
    ) -> Vec<PlaylistEvent> {
        let mut events = Vec::new();

        ui.horizontal(|ui| {
            theme::section_header(ui, "PLAYLIST", CYAN);
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new("Click/drag clips  •  R-Click delete  •  Ruler seek  •  Ctrl+Wheel zoom")
                    .size(10.5)
                    .color(TEXT_MUTED),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                theme::studio_hslider(ui, &mut self.pixels_per_beat, 8.0..=120.0, 28.0, CYAN, 76.0)
                    .on_hover_text("Ctrl+Wheel: Zoom track (H+V)  |  Alt+Wheel: Lane height");
                ui.label(egui::RichText::new("Zoom").size(10.5).color(TEXT_MUTED));
            });
        });
        ui.add_space(3.0);

        let avail = ui.available_rect_before_wrap();
        let h = (project.tracks.len().max(4) as f32 * self.row_height + 24.0).min(avail.height()).max(115.0);
        let full_rect = Rect::from_min_size(avail.min, Vec2::new(avail.width(), h));
        let _alloc = ui.allocate_rect(full_rect, Sense::hover());

        let ruler_h = 20.0;
        let ruler_rect = Rect::from_min_size(full_rect.min, Vec2::new(full_rect.width(), ruler_h));
        let body_rect = Rect::from_min_max(
            Pos2::new(full_rect.min.x, full_rect.min.y + ruler_h),
            full_rect.max,
        );

        // Handle FL Studio-style Ctrl+Wheel cursor-anchored zoom & scrolling
        let body_resp = ui.interact(body_rect, ui.id().with("pl_body"), Sense::click_and_drag());
        let pointer_in_pl = ui
            .input(|i| i.pointer.hover_pos())
            .is_some_and(|p| full_rect.contains(p));
        let mut user_scrolled_h = false;
        let middle_down = ui.input(|i| i.pointer.middle_down());
        let middle_pressed = ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Middle));
        if !middle_down {
            self.middle_panning = false;
        } else if middle_pressed && (body_resp.hovered() || pointer_in_pl) {
            self.middle_panning = true;
        }

        if self.middle_panning {
            let ptr_delta = ui.input(|i| i.pointer.delta());
            if ptr_delta.x.abs() > 0.01 {
                self.scroll_x_beats =
                    (self.scroll_x_beats - ptr_delta.x / self.pixels_per_beat).max(0.0);
                user_scrolled_h = true;
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }

        if body_resp.hovered() || pointer_in_pl {
            let (delta, raw_delta, ctrl, alt, hover_pos) = ui.input(|i| {
                (
                    i.smooth_scroll_delta,
                    i.raw_scroll_delta,
                    i.modifiers.ctrl || i.modifiers.command,
                    i.modifiers.alt,
                    i.pointer.hover_pos(),
                )
            });
            let wheel_y = if raw_delta.y.abs() > delta.y.abs() {
                raw_delta.y
            } else {
                delta.y
            };
            if (ctrl || alt) && wheel_y.abs() > 0.1 {
                let factor = (1.0 + wheel_y * 0.0028).clamp(0.75, 1.35);
                let cursor_x = hover_pos
                    .map(|p| (p.x - body_rect.min.x).max(0.0))
                    .unwrap_or(body_rect.width() * 0.5);
                let anchor_beat = self.scroll_x_beats + cursor_x / self.pixels_per_beat;
                if ctrl {
                    self.pixels_per_beat = (self.pixels_per_beat * factor).clamp(8.0, 120.0);
                    let v_factor = 1.0 + (factor - 1.0) * 0.45;
                    self.row_height = (self.row_height * v_factor).clamp(20.0, 56.0);
                } else if alt {
                    self.row_height = (self.row_height * factor).clamp(18.0, 64.0);
                }
                self.scroll_x_beats = (anchor_beat - cursor_x / self.pixels_per_beat).max(0.0);
                user_scrolled_h = true;
            } else if delta.x.abs() > 0.1 || delta.y.abs() > 0.1 {
                let dx = if delta.x.abs() >= delta.y.abs() { delta.x } else { delta.y };
                self.scroll_x_beats = (self.scroll_x_beats - dx / self.pixels_per_beat).max(0.0);
                user_scrolled_h = true;
            }
        }

        if user_scrolled_h && playing && follow_playhead {
            events.push(PlaylistEvent::UntetherFollow);
        }

        // FL Studio-style Auto-Scroll on Playlist (yields immediately when user scrolls/pans!)
        if playing && follow_playhead && !user_scrolled_h && !self.middle_panning && body_rect.width() > 40.0 {
            let vis_beats = body_rect.width() / self.pixels_per_beat;
            let ph = playhead_beat as f32;
            if ph < self.scroll_x_beats || ph > self.scroll_x_beats + vis_beats * 0.88 {
                self.scroll_x_beats = (ph - vis_beats * 0.10).max(0.0);
            }
        }

        let scroll_x = self.scroll_x_beats;
        let ppb = self.pixels_per_beat;
        let beat_to_x = |b: f64| -> f32 { body_rect.min.x + (b as f32 - scroll_x) * ppb };
        let x_to_beat = |x: f32| -> f64 { ((x - body_rect.min.x) / ppb + scroll_x).max(0.0) as f64 };

        // Ruler seek (debounced: holding still never spams SeekBeat/retriggers audio!)
        let ruler_resp = ui.interact(ruler_rect, ui.id().with("pl_ruler"), Sense::click_and_drag());
        if (ruler_resp.clicked() || ruler_resp.drag_started())
            && let Some(pos) = ruler_resp.interact_pointer_pos()
        {
            let b = (x_to_beat(pos.x)).round().max(0.0);
            self.last_seek_beat = Some(b);
            self.last_seek_at = Instant::now();
            events.push(PlaylistEvent::SeekBeat(b));
        } else if ruler_resp.dragged()
            && let Some(pos) = ruler_resp.interact_pointer_pos()
        {
            let b = (x_to_beat(pos.x)).round().max(0.0);
            let moved = self.last_seek_beat.is_none_or(|prev| (prev - b).abs() > 1e-4);
            if moved && self.last_seek_at.elapsed().as_millis() >= 70 {
                self.last_seek_beat = Some(b);
                self.last_seek_at = Instant::now();
                events.push(PlaylistEvent::SeekBeat(b));
            }
        } else if !ruler_resp.is_pointer_button_down_on() {
            self.last_seek_beat = None;
        }

        let painter = ui.painter_at(full_rect);
        painter.rect_filled(full_rect, 4.0, BG_VOID);

        // Ruler + Loop range highlight
        let rp = ui.painter_at(ruler_rect);
        rp.rect_filled(ruler_rect, 0.0, BG_WELL);
        rp.line_segment(
            [ruler_rect.left_bottom(), ruler_rect.right_bottom()],
            Stroke::new(1.0_f32, BORDER_DEFAULT),
        );
        if project.loop_enabled {
            let lx0 = beat_to_x(project.loop_start_beat);
            let lx1 = beat_to_x(project.loop_end_beat);
            rp.rect_filled(
                Rect::from_min_max(Pos2::new(lx0, ruler_rect.min.y), Pos2::new(lx1, ruler_rect.max.y)),
                0.0,
                Color32::from_rgba_unmultiplied(AMBER.r(), AMBER.g(), AMBER.b(), 44),
            );
            rp.line_segment(
                [Pos2::new(lx0, ruler_rect.min.y + 1.0), Pos2::new(lx1, ruler_rect.min.y + 1.0)],
                Stroke::new(2.0_f32, AMBER),
            );
        }

        let first_bar = (scroll_x / 4.0).floor().max(0.0) as i32;
        let vis_bars = (body_rect.width() / (ppb * 4.0)).ceil() as i32 + 2;
        let bp = ui.painter_at(body_rect);

        // Subtle alternating bar bands (even/odd bars for effortless visual phrasing!)
        for bar in first_bar..=(first_bar + vis_bars) {
            let x0 = beat_to_x((bar * 4) as f64);
            let x1 = beat_to_x(((bar + 1) * 4) as f64);
            if bar % 2 == 1 {
                bp.rect_filled(
                    Rect::from_min_max(Pos2::new(x0, body_rect.min.y), Pos2::new(x1, body_rect.max.y)),
                    0.0,
                    Color32::from_rgba_unmultiplied(255, 255, 255, 5),
                );
            }
            rp.line_segment(
                [Pos2::new(x0, ruler_rect.min.y + 3.0), Pos2::new(x0, ruler_rect.max.y)],
                Stroke::new(1.0_f32, BORDER_DEFAULT),
            );
            rp.text(
                Pos2::new(x0 + 5.0, ruler_rect.min.y + 3.0),
                egui::Align2::LEFT_TOP,
                format!("{}", bar + 1),
                egui::FontId::monospace(10.5),
                TEXT_SECONDARY,
            );
            bp.line_segment(
                [Pos2::new(x0, body_rect.min.y), Pos2::new(x0, body_rect.max.y)],
                Stroke::new(0.9_f32, BORDER_SUBTLE),
            );
        }

        // Handle clicks & dragging clips
        if let Some(pos) = ui.input(|i| i.pointer.hover_pos()) {
            let row_idx = ((pos.y - body_rect.min.y) / self.row_height).floor() as isize;
            let primary_pressed = body_resp.hovered() && ui.input(|i| i.pointer.primary_pressed());
            let primary_down = ui.input(|i| i.pointer.primary_down());
            let secondary_pressed = body_resp.hovered() && ui.input(|i| i.pointer.secondary_pressed());

            if row_idx >= 0 && (row_idx as usize) < project.tracks.len() {
                let ti = row_idx as usize;
                let hit_clip = project.tracks[ti].clips.iter().find_map(|c| {
                    let x0 = beat_to_x(c.start_beat);
                    let x1 = beat_to_x(c.start_beat + c.length_beats);
                    if pos.x >= x0 && pos.x <= x1 {
                        Some((c.id, c.pattern_id, c.start_beat))
                    } else {
                        None
                    }
                });

                if secondary_pressed {
                    if let Some((cid, _, _)) = hit_clip {
                        project.tracks[ti].clips.retain(|c| c.id != cid);
                        events.push(PlaylistEvent::ProjectModified);
                    }
                } else if primary_pressed {
                    if let Some((cid, pat_id, start_b)) = hit_clip {
                        let off = x_to_beat(pos.x) - start_b;
                        self.dragging_clip = Some((ti, cid, off));
                        events.push(PlaylistEvent::SelectTrackAndPattern {
                            track_idx: ti,
                            pattern_id: pat_id,
                        });
                    } else {
                        // Place a new clip using this track's first pattern (or create one)
                        let pat_id = project.tracks[ti]
                            .clips
                            .first()
                            .map(|c| c.pattern_id)
                            .unwrap_or_else(|| {
                                let pid = project.alloc_id();
                                let tname = project.tracks[ti].name.clone();
                                project.patterns.push(prism_core::Pattern::new(
                                    pid,
                                    format!("{tname} Pat"),
                                    16.0,
                                ));
                                pid
                            });
                        let len = project
                            .pattern(pat_id)
                            .map(|p| p.length_beats)
                            .unwrap_or(16.0);
                        let start = (x_to_beat(pos.x) / 4.0).floor() * 4.0;
                        let cid = project.alloc_id();
                        project.tracks[ti].clips.push(PlaylistClip {
                            id: cid,
                            pattern_id: pat_id,
                            start_beat: start,
                            length_beats: len,
                        });
                        events.push(PlaylistEvent::SelectTrackAndPattern {
                            track_idx: ti,
                            pattern_id: pat_id,
                        });
                        events.push(PlaylistEvent::ProjectModified);
                    }
                }
            }

            if primary_down && let Some((ti, cid, grab_off)) = self.dragging_clip {
                let new_start = ((x_to_beat(pos.x) - grab_off).max(0.0) / 1.0).round();
                if let Some(track) = project.tracks.get_mut(ti)
                    && let Some(clip) = track.clips.iter_mut().find(|c| c.id == cid)
                    && (clip.start_beat - new_start).abs() > 1e-4
                {
                    clip.start_beat = new_start;
                    events.push(PlaylistEvent::ProjectModified);
                }
            }
            if !primary_down {
                self.dragging_clip = None;
            }
        }

        // Draw track lanes & clips
        for (ti, track) in project.tracks.iter().enumerate() {
            let y0 = body_rect.min.y + ti as f32 * self.row_height;
            let y1 = y0 + self.row_height;
            if y0 > body_rect.max.y {
                break;
            }
            let lane_bg = if ti == active_track_idx {
                Color32::from_rgba_unmultiplied(BG_SURFACE.r(), BG_SURFACE.g(), BG_SURFACE.b(), 155)
            } else if ti % 2 == 0 {
                Color32::from_rgba_unmultiplied(BG_BASE.r(), BG_BASE.g(), BG_BASE.b(), 120)
            } else {
                Color32::from_rgba_unmultiplied(BG_WELL.r(), BG_WELL.g(), BG_WELL.b(), 120)
            };
            bp.rect_filled(
                Rect::from_min_max(Pos2::new(body_rect.min.x, y0), Pos2::new(body_rect.max.x, y1)),
                0.0,
                lane_bg,
            );
            bp.line_segment(
                [Pos2::new(body_rect.min.x, y1), Pos2::new(body_rect.max.x, y1)],
                Stroke::new(0.6_f32, BORDER_SUBTLE),
            );

            let base_col = Color32::from_rgb(track.color[0], track.color[1], track.color[2]);
            for clip in &track.clips {
                let x0 = beat_to_x(clip.start_beat);
                let x1 = beat_to_x(clip.start_beat + clip.length_beats);
                let crect = Rect::from_min_max(
                    Pos2::new(x0, y0 + 2.0),
                    Pos2::new(x1.max(x0 + 8.0), y1 - 2.0),
                );
                bp.rect_filled(
                    crect,
                    4.0,
                    Color32::from_rgba_unmultiplied(track.color[0], track.color[1], track.color[2], 58),
                );
                // Crisp colored top header accent strip on each clip (FL / Bitwig style!)
                let header_h = (crect.height() * 0.24).clamp(3.0, 5.0);
                bp.rect_filled(
                    Rect::from_min_size(crect.min, Vec2::new(crect.width(), header_h)),
                    2.0,
                    Color32::from_rgba_unmultiplied(track.color[0], track.color[1], track.color[2], 195),
                );
                bp.rect_stroke(crect, 4.0, Stroke::new(1.1_f32, base_col), egui::StrokeKind::Inside);

                // Mini note preview inside clip
                if let Some(pat) = project.pattern(clip.pattern_id) {
                    if !pat.notes.is_empty() {
                        let min_p = pat.notes.iter().map(|n| n.pitch).min().unwrap_or(48) as f32;
                        let max_p = (pat.notes.iter().map(|n| n.pitch).max().unwrap_or(72) as f32).max(min_p + 6.0);
                        for n in &pat.notes {
                            let nx0 = beat_to_x(clip.start_beat + n.start_beat);
                            let nx1 = beat_to_x(clip.start_beat + n.start_beat + n.duration_beats).min(x1);
                            if nx0 >= x1 {
                                continue;
                            }
                            let norm = (n.pitch as f32 - min_p) / (max_p - min_p);
                            let ny = crect.max.y - 3.0 - norm * (crect.height() - header_h - 5.0);
                            bp.line_segment(
                                [Pos2::new(nx0, ny), Pos2::new(nx1.max(nx0 + 2.0), ny)],
                                Stroke::new(1.8_f32, base_col),
                            );
                        }
                    }
                    bp.text(
                        Pos2::new(crect.min.x + 6.0, crect.min.y + header_h + 1.0),
                        egui::Align2::LEFT_TOP,
                        &pat.name,
                        egui::FontId::proportional(10.0),
                        TEXT_PRIMARY,
                    );
                }
            }
        }

        // Outer crisp frame stroke around Playlist canvas
        painter.rect_stroke(full_rect, 4.0, Stroke::new(1.0_f32, BORDER_DEFAULT), egui::StrokeKind::Inside);

        // Crisp pixel-snapped Playhead (no subpixel shimmer during 60 FPS playback!)
        let ph_x = beat_to_x(playhead_beat).round();
        if ph_x >= body_rect.min.x && ph_x <= body_rect.max.x {
            bp.rect_filled(
                Rect::from_min_max(Pos2::new(ph_x, body_rect.min.y), Pos2::new(ph_x + 2.0, body_rect.max.y)),
                0.0,
                EMERALD,
            );
            rp.rect_filled(
                Rect::from_min_max(Pos2::new(ph_x - 2.0, ruler_rect.max.y - 6.0), Pos2::new(ph_x + 4.0, ruler_rect.max.y)),
                1.0,
                EMERALD,
            );
        }

        events
    }
}
