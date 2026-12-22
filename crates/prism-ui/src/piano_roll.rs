use egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};
use prism_core::{Note, Project};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapGrid {
    Beat,
    Half,
    Quarter,
    Eighth,
    Free,
}

impl SnapGrid {
    pub fn beats(self) -> f64 {
        match self {
            SnapGrid::Beat => 1.0,
            SnapGrid::Half => 0.5,
            SnapGrid::Quarter => 0.25,
            SnapGrid::Eighth => 0.125,
            SnapGrid::Free => 0.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SnapGrid::Beat => "1/4",
            SnapGrid::Half => "1/8",
            SnapGrid::Quarter => "1/16",
            SnapGrid::Eighth => "1/32",
            SnapGrid::Free => "Free",
        }
    }

    pub fn snap(self, beat: f64) -> f64 {
        let step = self.beats();
        if step <= 0.0 {
            beat.max(0.0)
        } else {
            ((beat / step).round() * step).max(0.0)
        }
    }

    pub fn snap_floor(self, beat: f64) -> f64 {
        let step = self.beats();
        if step <= 0.0 {
            beat.max(0.0)
        } else {
            ((beat / step).floor() * step).max(0.0)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScaleKind {
    Off,
    Minor,
    Major,
    HarmonicMinor,
    PentatonicMinor,
    Phrygian,
}

impl ScaleKind {
    pub fn label(self) -> &'static str {
        match self {
            ScaleKind::Off => "Off",
            ScaleKind::Minor => "Natural Minor",
            ScaleKind::Major => "Major",
            ScaleKind::HarmonicMinor => "Harmonic Minor",
            ScaleKind::PentatonicMinor => "Pentatonic Minor",
            ScaleKind::Phrygian => "Phrygian",
        }
    }

    pub fn intervals(self) -> &'static [u8] {
        match self {
            ScaleKind::Off => &[],
            ScaleKind::Minor => &[0, 2, 3, 5, 7, 8, 10],
            ScaleKind::Major => &[0, 2, 4, 5, 7, 9, 11],
            ScaleKind::HarmonicMinor => &[0, 2, 3, 5, 7, 8, 11],
            ScaleKind::PentatonicMinor => &[0, 3, 5, 7, 10],
            ScaleKind::Phrygian => &[0, 1, 3, 5, 7, 8, 10],
        }
    }

    pub fn contains(self, pitch: u8, root: u8) -> bool {
        if self == ScaleKind::Off {
            return false;
        }
        let rel = (pitch + 12 - (root % 12)) % 12;
        self.intervals().contains(&rel)
    }
}

const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

fn is_black_key(pitch: u8) -> bool {
    matches!(pitch % 12, 1 | 3 | 6 | 8 | 10)
}

#[derive(Clone, Copy)]
enum DragAction {
    MoveNote {
        note_id: u64,
        grab_beat_offset: f64,
        last_pitch: u8,
    },
    ResizeNote {
        note_id: u64,
    },
    EraseSweep,
}

pub enum PianoRollEvent {
    PreviewOn { pitch: u8, velocity: f32 },
    PreviewOff { pitch: u8 },
    SeekBeat(f64),
    ProjectModified,
}

pub struct PianoRollState {
    pub pixels_per_beat: f32,
    pub row_height: f32,
    pub scroll_x_beats: f32,
    pub top_pitch: f32,
    pub snap: SnapGrid,
    pub ghost_notes: bool,
    pub scale: ScaleKind,
    pub scale_root: u8,
    pub show_velocity: bool,
    pub last_note_length: f64,
    pub selected_notes: HashSet<u64>,
    drag: Option<DragAction>,
    active_key_preview: Option<u8>,
}

impl Default for PianoRollState {
    fn default() -> Self {
        Self {
            pixels_per_beat: 64.0,
            row_height: 17.0,
            scroll_x_beats: 0.0,
            top_pitch: 82.0, // Centered comfortably around lead melody range
            snap: SnapGrid::Quarter,
            ghost_notes: true,
            scale: ScaleKind::Minor,
            scale_root: 9, // A Minor default
            show_velocity: true,
            last_note_length: 0.5,
            selected_notes: HashSet::new(),
            drag: None,
            active_key_preview: None,
        }
    }
}

impl PianoRollState {
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        project: &mut Project,
        active_track_idx: usize,
        active_pattern_id: u64,
        playhead_beat: f64,
        playing: bool,
        follow_playhead: bool,
    ) -> Vec<PianoRollEvent> {
        let mut events = Vec::new();

        // --- Piano Roll Toolbar ---
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("PIANO ROLL").strong().color(Color32::from_rgb(245, 165, 84)));
            ui.separator();

            ui.label("Snap:");
            egui::ComboBox::from_id_salt("pr_snap")
                .width(56.0)
                .selected_text(self.snap.label())
                .show_ui(ui, |ui| {
                    for s in [
                        SnapGrid::Beat,
                        SnapGrid::Half,
                        SnapGrid::Quarter,
                        SnapGrid::Eighth,
                        SnapGrid::Free,
                    ] {
                        ui.selectable_value(&mut self.snap, s, s.label());
                    }
                });

            ui.checkbox(&mut self.ghost_notes, "Ghost");
            ui.checkbox(&mut self.show_velocity, "Vel");

            ui.separator();
            ui.label("Scale:");
            egui::ComboBox::from_id_salt("pr_root")
                .width(40.0)
                .selected_text(NOTE_NAMES[(self.scale_root % 12) as usize])
                .show_ui(ui, |ui| {
                    for r in 0..12u8 {
                        ui.selectable_value(&mut self.scale_root, r, NOTE_NAMES[r as usize]);
                    }
                });
            egui::ComboBox::from_id_salt("pr_scale")
                .width(96.0)
                .selected_text(self.scale.label())
                .show_ui(ui, |ui| {
                    for sc in [
                        ScaleKind::Off,
                        ScaleKind::Minor,
                        ScaleKind::Major,
                        ScaleKind::HarmonicMinor,
                        ScaleKind::PentatonicMinor,
                        ScaleKind::Phrygian,
                    ] {
                        ui.selectable_value(&mut self.scale, sc, sc.label());
                    }
                });

            ui.separator();
            if ui.small_button("Dup").on_hover_text("Duplicate pattern/selected notes right after (Ctrl+B)").clicked() {
                if self.duplicate_notes(project, active_pattern_id) {
                    events.push(PianoRollEvent::ProjectModified);
                }
            }
            if ui.small_button("Clear").clicked() {
                if let Some(pat) = project.pattern_mut(active_pattern_id) {
                    pat.notes.clear();
                    self.selected_notes.clear();
                    events.push(PianoRollEvent::ProjectModified);
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().slider_width = 72.0;
                ui.add(
                    egui::Slider::new(&mut self.pixels_per_beat, 20.0..=260.0)
                        .show_value(false)
                        .text("Zoom"),
                )
                .on_hover_text("Ctrl+Wheel: Zoom notes (H+V)  |  Alt+Wheel: Note height");
            });
        });

        // Keyboard shortcuts while Piano Roll is visible
        if ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::B)) {
            if self.duplicate_notes(project, active_pattern_id) {
                events.push(PianoRollEvent::ProjectModified);
            }
        }
        if ui.input(|i| i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace))
            && !self.selected_notes.is_empty()
        {
            if let Some(pat) = project.pattern_mut(active_pattern_id) {
                pat.notes.retain(|n| !self.selected_notes.contains(&n.id));
                self.selected_notes.clear();
                events.push(PianoRollEvent::ProjectModified);
            }
        }

        // Layout dimensions
        let avail = ui.available_rect_before_wrap();
        let vel_h = if self.show_velocity { 68.0 } else { 0.0 };
        let ruler_h = 22.0;
        let key_w = 54.0;

        let main_h = (avail.height() - vel_h).max(120.0);
        let full_rect = Rect::from_min_size(avail.min, Vec2::new(avail.width(), main_h + vel_h));
        let _alloc = ui.allocate_rect(full_rect, Sense::hover());

        let ruler_rect = Rect::from_min_size(
            Pos2::new(avail.min.x + key_w, avail.min.y),
            Vec2::new((avail.width() - key_w).max(40.0), ruler_h),
        );
        let keys_rect = Rect::from_min_size(
            Pos2::new(avail.min.x, avail.min.y + ruler_h),
            Vec2::new(key_w, (main_h - ruler_h).max(60.0)),
        );
        let grid_rect = Rect::from_min_size(
            Pos2::new(avail.min.x + key_w, avail.min.y + ruler_h),
            Vec2::new((avail.width() - key_w).max(40.0), (main_h - ruler_h).max(60.0)),
        );
        let vel_rect = Rect::from_min_size(
            Pos2::new(avail.min.x + key_w, avail.min.y + main_h),
            Vec2::new((avail.width() - key_w).max(40.0), vel_h),
        );

        // FL Studio-style Auto-Scroll (page-follow playhead while playing)
        if playing && follow_playhead && grid_rect.width() > 40.0 {
            let vis_beats = grid_rect.width() / self.pixels_per_beat;
            let ph = playhead_beat as f32;
            if ph < self.scroll_x_beats || ph > self.scroll_x_beats + vis_beats * 0.88 {
                self.scroll_x_beats = (ph - vis_beats * 0.12).max(0.0);
            }
        }

        // Handle FL Studio-style scroll & cursor-anchored zoom over grid (and piano keys)
        let grid_resp = ui.interact(grid_rect, ui.id().with("pr_grid"), Sense::click_and_drag());
        let pointer_in_roll = ui
            .input(|i| i.pointer.hover_pos())
            .is_some_and(|p| grid_rect.contains(p) || keys_rect.contains(p) || ruler_rect.contains(p));
        if grid_resp.hovered() || pointer_in_roll {
            let (scroll_delta, raw_scroll, ctrl, alt, shift, hover_pos) = ui.input(|i| {
                (
                    i.smooth_scroll_delta,
                    i.raw_scroll_delta,
                    i.modifiers.ctrl || i.modifiers.command,
                    i.modifiers.alt,
                    i.modifiers.shift,
                    i.pointer.hover_pos(),
                )
            });
            let wheel_y = if raw_scroll.y.abs() > scroll_delta.y.abs() {
                raw_scroll.y
            } else {
                scroll_delta.y
            };
            if (ctrl || alt) && wheel_y.abs() > 0.1 {
                let factor = (1.0 + wheel_y * 0.0028).clamp(0.75, 1.35);
                let cursor_x = hover_pos
                    .map(|p| (p.x - grid_rect.min.x).max(0.0))
                    .unwrap_or(grid_rect.width() * 0.5);
                let cursor_y = hover_pos
                    .map(|p| (p.y - grid_rect.min.y).max(0.0))
                    .unwrap_or(grid_rect.height() * 0.5);
                let anchor_beat = self.scroll_x_beats + cursor_x / self.pixels_per_beat;
                let anchor_pitch = self.top_pitch - cursor_y / self.row_height;

                if ctrl {
                    self.pixels_per_beat = (self.pixels_per_beat * factor).clamp(20.0, 260.0);
                    // Gently scale note height together with horizontal zoom so notes grow visibly bigger!
                    let v_factor = 1.0 + (factor - 1.0) * 0.55;
                    self.row_height = (self.row_height * v_factor).clamp(11.0, 34.0);
                } else if alt {
                    self.row_height = (self.row_height * factor).clamp(10.0, 38.0);
                }

                // Keep the beat & pitch under the mouse cursor locked in place
                self.scroll_x_beats = (anchor_beat - cursor_x / self.pixels_per_beat).max(0.0);
                self.top_pitch = (anchor_pitch + cursor_y / self.row_height).clamp(24.0, 127.0);
            } else if shift || scroll_delta.x.abs() > scroll_delta.y.abs() {
                let dx = if shift { scroll_delta.y } else { scroll_delta.x };
                self.scroll_x_beats = (self.scroll_x_beats - dx / self.pixels_per_beat).max(0.0);
            } else if scroll_delta.y.abs() > 0.1 {
                self.top_pitch =
                    (self.top_pitch + scroll_delta.y / self.row_height * 0.6).clamp(24.0, 127.0);
            }

            // Middle-click pan
            if ui.input(|i| i.pointer.middle_down()) {
                let delta = ui.input(|i| i.pointer.delta());
                self.scroll_x_beats = (self.scroll_x_beats - delta.x / self.pixels_per_beat).max(0.0);
                self.top_pitch = (self.top_pitch + delta.y / self.row_height).clamp(24.0, 127.0);
            }
        }

        // Ruler seek interaction
        let ruler_resp = ui.interact(ruler_rect, ui.id().with("pr_ruler"), Sense::click_and_drag());
        if (ruler_resp.clicked() || ruler_resp.dragged())
            && let Some(pos) = ruler_resp.interact_pointer_pos()
        {
            let beat = ((pos.x - ruler_rect.min.x) / self.pixels_per_beat + self.scroll_x_beats)
                .max(0.0) as f64;
            events.push(PianoRollEvent::SeekBeat(self.snap.snap(beat)));
        }

        let painter = ui.painter_at(full_rect);
        painter.rect_filled(full_rect, 0.0, Color32::from_rgb(24, 26, 30));

        // --- Coordinate converters ---
        let beat_to_x = |b: f64| -> f32 {
            grid_rect.min.x + (b as f32 - self.scroll_x_beats) * self.pixels_per_beat
        };
        let x_to_beat = |x: f32| -> f64 {
            ((x - grid_rect.min.x) / self.pixels_per_beat + self.scroll_x_beats).max(0.0) as f64
        };
        let pitch_to_y = |p: u8| -> f32 {
            grid_rect.min.y + (self.top_pitch - p as f32) * self.row_height
        };
        let y_to_pitch = |y: f32| -> u8 {
            let pf = self.top_pitch - ((y - grid_rect.min.y) / self.row_height).floor();
            pf.clamp(0.0, 127.0) as u8
        };

        // --- Draw Ruler ---
        let ruler_painter = ui.painter_at(ruler_rect);
        ruler_painter.rect_filled(ruler_rect, 0.0, Color32::from_rgb(32, 35, 42));
        let first_beat = self.scroll_x_beats.floor().max(0.0) as i32;
        let visible_beats = (grid_rect.width() / self.pixels_per_beat).ceil() as i32 + 2;
        for b in first_beat..=(first_beat + visible_beats) {
            let x = beat_to_x(b as f64);
            let is_bar = b % 4 == 0;
            ruler_painter.line_segment(
                [Pos2::new(x, ruler_rect.min.y + if is_bar { 2.0 } else { 12.0 }), Pos2::new(x, ruler_rect.max.y)],
                Stroke::new(1.0_f32, if is_bar { Color32::from_gray(145) } else { Color32::from_gray(75) }),
            );
            if is_bar {
                let bar_num = b / 4 + 1;
                ruler_painter.text(
                    Pos2::new(x + 4.0, ruler_rect.min.y + 3.0),
                    egui::Align2::LEFT_TOP,
                    format!("{bar_num}"),
                    egui::FontId::monospace(11.0),
                    Color32::from_gray(200),
                );
            }
        }

        // --- Draw Piano Keyboard & Pitch Rows ---
        let grid_painter = ui.painter_at(grid_rect);
        let keys_painter = ui.painter_at(keys_rect);

        let top_p = (self.top_pitch.ceil() as i32).clamp(0, 127);
        let visible_rows = (grid_rect.height() / self.row_height).ceil() as i32 + 2;
        let bot_p = (top_p - visible_rows).max(0);

        for p_i in bot_p..=top_p {
            let p = p_i as u8;
            let y0 = pitch_to_y(p);
            let y1 = y0 + self.row_height;
            let black = is_black_key(p);
            let in_scale = self.scale.contains(p, self.scale_root);

            let row_bg = if self.scale != ScaleKind::Off {
                if in_scale {
                    if p % 12 == self.scale_root % 12 {
                        Color32::from_rgb(45, 48, 60)
                    } else {
                        Color32::from_rgb(36, 39, 47)
                    }
                } else {
                    Color32::from_rgb(24, 26, 31)
                }
            } else if black {
                Color32::from_rgb(28, 30, 36)
            } else {
                Color32::from_rgb(35, 38, 45)
            };

            grid_painter.rect_filled(
                Rect::from_min_max(Pos2::new(grid_rect.min.x, y0), Pos2::new(grid_rect.max.x, y1)),
                0.0,
                row_bg,
            );
            grid_painter.line_segment(
                [Pos2::new(grid_rect.min.x, y1), Pos2::new(grid_rect.max.x, y1)],
                Stroke::new(
                    if p % 12 == 0 { 1.1_f32 } else { 0.5_f32 },
                    if p % 12 == 0 { Color32::from_rgb(68, 72, 86) } else { Color32::from_rgb(44, 47, 56) },
                ),
            );

            // Piano key
            let key_color = if self.active_key_preview == Some(p) {
                Color32::from_rgb(245, 140, 65)
            } else if black {
                Color32::from_rgb(38, 40, 46)
            } else {
                Color32::from_rgb(218, 220, 226)
            };
            let key_rect = Rect::from_min_max(Pos2::new(keys_rect.min.x, y0), Pos2::new(keys_rect.max.x - 1.0, y1 - 0.5));
            keys_painter.rect_filled(key_rect, 1.0, key_color);
            if p % 12 == 0 || self.row_height >= 16.0 {
                let oct = (p as i32 / 12) - 1;
                let label = format!("{}{}", NOTE_NAMES[(p % 12) as usize], oct);
                keys_painter.text(
                    Pos2::new(key_rect.max.x - 4.0, key_rect.center().y),
                    egui::Align2::RIGHT_CENTER,
                    label,
                    egui::FontId::monospace(9.5),
                    if black { Color32::from_gray(165) } else { Color32::from_gray(42) },
                );
            }
        }

        // Piano keyboard click preview
        let keys_resp = ui.interact(keys_rect, ui.id().with("pr_keys"), Sense::click_and_drag());
        if keys_resp.is_pointer_button_down_on()
            && let Some(pos) = keys_resp.interact_pointer_pos()
        {
            let p = y_to_pitch(pos.y);
            if self.active_key_preview != Some(p) {
                if let Some(old_p) = self.active_key_preview {
                    events.push(PianoRollEvent::PreviewOff { pitch: old_p });
                }
                events.push(PianoRollEvent::PreviewOn { pitch: p, velocity: 0.85 });
                self.active_key_preview = Some(p);
            }
        } else if let Some(old_p) = self.active_key_preview.take() {
            events.push(PianoRollEvent::PreviewOff { pitch: old_p });
        }

        // --- Draw Vertical Beat & Snap Grid Lines ---
        let sub_step = if self.snap == SnapGrid::Free { 0.25 } else { self.snap.beats().min(0.5) };
        let start_sub = (self.scroll_x_beats as f64 / sub_step).floor().max(0.0) as i64;
        let end_sub = ((self.scroll_x_beats as f64 + visible_beats as f64) / sub_step).ceil() as i64;
        for s in start_sub..=end_sub {
            let b = s as f64 * sub_step;
            let x = beat_to_x(b);
            let is_bar = (b % 4.0).abs() < 1e-4;
            let is_beat = (b % 1.0).abs() < 1e-4;
            let color = if is_bar {
                Color32::from_rgb(82, 86, 102)
            } else if is_beat {
                Color32::from_rgb(56, 60, 72)
            } else {
                Color32::from_rgb(40, 43, 52)
            };
            grid_painter.line_segment(
                [Pos2::new(x, grid_rect.min.y), Pos2::new(x, grid_rect.max.y)],
                Stroke::new(if is_bar { 1.3_f32 } else { 0.7_f32 }, color),
            );
        }

        // --- Draw Ghost Notes from Other Tracks ---
        if self.ghost_notes {
            for (ti, track) in project.tracks.iter().enumerate() {
                if ti == active_track_idx {
                    continue;
                }
                if let Some(clip) = track.clips.first()
                    && let Some(pat) = project.pattern(clip.pattern_id)
                {
                    let ghost_col = Color32::from_rgba_unmultiplied(
                        track.color[0],
                        track.color[1],
                        track.color[2],
                        48,
                    );
                    for n in &pat.notes {
                        let x0 = beat_to_x(n.start_beat);
                        let x1 = beat_to_x(n.start_beat + n.duration_beats);
                        let y0 = pitch_to_y(n.pitch) + 1.0;
                        let y1 = y0 + self.row_height - 2.0;
                        if x1 < grid_rect.min.x || x0 > grid_rect.max.x {
                            continue;
                        }
                        grid_painter.rect_filled(
                            Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1.max(x0 + 3.0), y1)),
                            2.0,
                            ghost_col,
                        );
                    }
                }
            }
        }

        // --- Active Track Color & Notes ---
        let track_color = project
            .tracks
            .get(active_track_idx)
            .map(|t| Color32::from_rgb(t.color[0], t.color[1], t.color[2]))
            .unwrap_or(Color32::from_rgb(138, 224, 152));

        // --- Handle FL Studio-style Mouse Editing on Grid ---
        let pointer_pos = ui.input(|i| i.pointer.hover_pos());
        let primary_pressed = grid_resp.hovered() && ui.input(|i| i.pointer.primary_pressed());
        let primary_down = ui.input(|i| i.pointer.primary_down());
        let secondary_pressed = grid_resp.hovered() && ui.input(|i| i.pointer.secondary_pressed());
        let secondary_down = ui.input(|i| i.pointer.secondary_down());

        if let Some(pos) = pointer_pos {
            // Find note under cursor
            let hit_note = project.pattern(active_pattern_id).and_then(|pat| {
                pat.notes.iter().rev().find_map(|n| {
                    let x0 = beat_to_x(n.start_beat);
                    let x1 = beat_to_x(n.start_beat + n.duration_beats).max(x0 + 6.0);
                    let y0 = pitch_to_y(n.pitch);
                    let y1 = y0 + self.row_height;
                    if pos.x >= x0 && pos.x <= x1 && pos.y >= y0 && pos.y <= y1 {
                        let on_right_edge = (x1 - pos.x) <= 8.0 && (x1 - x0) > 10.0;
                        Some((n.id, n.start_beat, n.duration_beats, n.pitch, on_right_edge))
                    } else {
                        None
                    }
                })
            });

            if let Some((_, _, _, _, true)) = hit_note {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }

            // Right-click / right-drag erase (classic FL Studio!)
            if secondary_pressed || (secondary_down && matches!(self.drag, Some(DragAction::EraseSweep))) {
                self.drag = Some(DragAction::EraseSweep);
                if let Some((nid, _, _, _, _)) = hit_note
                    && let Some(pat) = project.pattern_mut(active_pattern_id)
                {
                    pat.notes.retain(|n| n.id != nid);
                    self.selected_notes.remove(&nid);
                    events.push(PianoRollEvent::ProjectModified);
                }
            } else if primary_pressed {
                if let Some((nid, n_start, n_dur, n_pitch, on_edge)) = hit_note {
                    self.last_note_length = n_dur;
                    if !ui.input(|i| i.modifiers.shift) {
                        self.selected_notes.clear();
                    }
                    self.selected_notes.insert(nid);

                    if on_edge {
                        self.drag = Some(DragAction::ResizeNote { note_id: nid });
                    } else {
                        let grab_off = x_to_beat(pos.x) - n_start;
                        self.drag = Some(DragAction::MoveNote {
                            note_id: nid,
                            grab_beat_offset: grab_off,
                            last_pitch: n_pitch,
                        });
                        events.push(PianoRollEvent::PreviewOn {
                            pitch: n_pitch,
                            velocity: 0.82,
                        });
                    }
                } else {
                    // Paint a new note right where clicked!
                    let pitch = y_to_pitch(pos.y);
                    let raw_beat = x_to_beat(pos.x);
                    let start_beat = self.snap.snap_floor(raw_beat);
                    let dur = self.last_note_length.max(0.125);
                    let nid = project.alloc_id();
                    if let Some(pat) = project.pattern_mut(active_pattern_id) {
                        pat.notes.push(Note {
                            id: nid,
                            pitch,
                            start_beat,
                            duration_beats: dur,
                            velocity: 0.85,
                        });
                        if start_beat + dur > pat.length_beats {
                            pat.length_beats = ((start_beat + dur) / 4.0).ceil() * 4.0;
                        }
                    }
                    self.selected_notes.clear();
                    self.selected_notes.insert(nid);
                    self.drag = Some(DragAction::MoveNote {
                        note_id: nid,
                        grab_beat_offset: 0.0,
                        last_pitch: pitch,
                    });
                    events.push(PianoRollEvent::PreviewOn {
                        pitch,
                        velocity: 0.85,
                    });
                    events.push(PianoRollEvent::ProjectModified);
                }
            }

            // Active drag updates
            if primary_down && let Some(action) = self.drag {
                match action {
                    DragAction::MoveNote {
                        note_id,
                        grab_beat_offset,
                        last_pitch,
                    } => {
                        let new_pitch = y_to_pitch(pos.y);
                        let new_start = self.snap.snap((x_to_beat(pos.x) - grab_beat_offset).max(0.0));
                        let mut changed = false;
                        if let Some(pat) = project.pattern_mut(active_pattern_id)
                            && let Some(n) = pat.notes.iter_mut().find(|n| n.id == note_id)
                        {
                            if n.pitch != new_pitch || (n.start_beat - new_start).abs() > 1e-4 {
                                n.pitch = new_pitch;
                                n.start_beat = new_start;
                                changed = true;
                            }
                        }
                        if new_pitch != last_pitch {
                            events.push(PianoRollEvent::PreviewOff { pitch: last_pitch });
                            events.push(PianoRollEvent::PreviewOn {
                                pitch: new_pitch,
                                velocity: 0.82,
                            });
                            self.drag = Some(DragAction::MoveNote {
                                note_id,
                                grab_beat_offset,
                                last_pitch: new_pitch,
                            });
                        }
                        if changed {
                            events.push(PianoRollEvent::ProjectModified);
                        }
                    }
                    DragAction::ResizeNote { note_id } => {
                        let end_beat = self.snap.snap(x_to_beat(pos.x));
                        let min_dur = if self.snap == SnapGrid::Free {
                            0.0625
                        } else {
                            self.snap.beats()
                        };
                        if let Some(pat) = project.pattern_mut(active_pattern_id)
                            && let Some(n) = pat.notes.iter_mut().find(|n| n.id == note_id)
                        {
                            let new_dur = (end_beat - n.start_beat).max(min_dur);
                            if (n.duration_beats - new_dur).abs() > 1e-4 {
                                n.duration_beats = new_dur;
                                self.last_note_length = new_dur;
                                events.push(PianoRollEvent::ProjectModified);
                            }
                        }
                    }
                    DragAction::EraseSweep => {}
                }
            }
        }

        if !primary_down && !secondary_down {
            if let Some(DragAction::MoveNote { last_pitch, .. }) = self.drag.take() {
                events.push(PianoRollEvent::PreviewOff { pitch: last_pitch });
            } else {
                self.drag = None;
            }
        }

        // --- Render Active Pattern Notes ---
        if let Some(pat) = project.pattern(active_pattern_id) {
            for n in &pat.notes {
                let x0 = beat_to_x(n.start_beat);
                let x1 = beat_to_x(n.start_beat + n.duration_beats).max(x0 + 5.0);
                let y0 = pitch_to_y(n.pitch) + 1.0;
                let y1 = y0 + self.row_height - 2.0;
                if x1 < grid_rect.min.x || x0 > grid_rect.max.x || y1 < grid_rect.min.y || y0 > grid_rect.max.y {
                    continue;
                }
                let selected = self.selected_notes.contains(&n.id);
                let vel_boost = 0.55 + 0.45 * n.velocity;
                let fill = if selected {
                    Color32::from_rgb(255, 224, 120)
                } else {
                    Color32::from_rgb(
                        (track_color.r() as f32 * vel_boost) as u8,
                        (track_color.g() as f32 * vel_boost) as u8,
                        (track_color.b() as f32 * vel_boost) as u8,
                    )
                };
                let rect = Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1));
                grid_painter.rect_filled(rect, 3.0, fill);
                grid_painter.rect_stroke(
                    rect,
                    3.0,
                    Stroke::new(
                        if selected { 1.6_f32 } else { 0.8_f32 },
                        if selected { Color32::WHITE } else { Color32::from_rgba_unmultiplied(15, 18, 22, 190) },
                    ),
                    egui::StrokeKind::Inside,
                );
                if rect.width() > 26.0 && self.row_height >= 12.0 {
                    let oct = (n.pitch as i32 / 12) - 1;
                    let txt = format!("{}{}", NOTE_NAMES[(n.pitch % 12) as usize], oct);
                    let font_sz = (self.row_height * 0.56).clamp(9.0, 13.0);
                    grid_painter.text(
                        Pos2::new(rect.min.x + 4.0, rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        txt,
                        egui::FontId::monospace(font_sz),
                        Color32::from_rgb(20, 22, 26),
                    );
                }
            }
        }

        // --- Draw Playhead Line ---
        let ph_x = beat_to_x(playhead_beat);
        if ph_x >= grid_rect.min.x && ph_x <= grid_rect.max.x {
            grid_painter.line_segment(
                [Pos2::new(ph_x, grid_rect.min.y), Pos2::new(ph_x, grid_rect.max.y)],
                Stroke::new(1.8_f32, Color32::from_rgb(90, 240, 155)),
            );
            ruler_painter.circle_filled(Pos2::new(ph_x, ruler_rect.max.y - 4.0), 4.0, Color32::from_rgb(90, 240, 155));
        }

        // --- Velocity Lane ---
        if self.show_velocity && vel_h > 10.0 {
            let vel_resp = ui.interact(vel_rect, ui.id().with("pr_vel"), Sense::click_and_drag());
            if (vel_resp.clicked() || vel_resp.dragged())
                && let Some(pos) = vel_resp.interact_pointer_pos()
            {
                let target_beat = x_to_beat(pos.x);
                let new_vel = (1.0 - (pos.y - vel_rect.min.y) / vel_rect.height()).clamp(0.08, 1.0);
                let tol = (14.0 / self.pixels_per_beat) as f64;
                if let Some(pat) = project.pattern_mut(active_pattern_id) {
                    let mut changed = false;
                    for n in &mut pat.notes {
                        if (n.start_beat - target_beat).abs() <= tol {
                            n.velocity = new_vel;
                            changed = true;
                        }
                    }
                    if changed {
                        events.push(PianoRollEvent::ProjectModified);
                    }
                }
            }

            let vp = ui.painter_at(vel_rect);
            vp.rect_filled(vel_rect, 0.0, Color32::from_rgb(20, 22, 26));
            vp.line_segment(
                [vel_rect.left_top(), vel_rect.right_top()],
                Stroke::new(1.0_f32, Color32::from_gray(65)),
            );
            painter.text(
                Pos2::new(avail.min.x + 6.0, vel_rect.min.y + 6.0),
                egui::Align2::LEFT_TOP,
                "Velocity",
                egui::FontId::proportional(10.5),
                Color32::from_gray(140),
            );

            if let Some(pat) = project.pattern(active_pattern_id) {
                for n in &pat.notes {
                    let x = beat_to_x(n.start_beat) + 2.0;
                    if x < vel_rect.min.x || x > vel_rect.max.x {
                        continue;
                    }
                    let y_top = vel_rect.max.y - n.velocity * (vel_rect.height() - 6.0);
                    let col = if self.selected_notes.contains(&n.id) {
                        Color32::from_rgb(255, 224, 120)
                    } else {
                        track_color
                    };
                    vp.line_segment([Pos2::new(x, vel_rect.max.y - 2.0), Pos2::new(x, y_top)], Stroke::new(3.0_f32, col));
                    vp.circle_filled(Pos2::new(x, y_top), 3.0, col);
                }
            }
        }

        events
    }

    fn duplicate_notes(&mut self, project: &mut Project, pattern_id: u64) -> bool {
        let Some(pat) = project.pattern(pattern_id) else {
            return false;
        };
        if pat.notes.is_empty() {
            return false;
        }
        let source: Vec<Note> = if self.selected_notes.is_empty() {
            pat.notes.clone()
        } else {
            pat.notes
                .iter()
                .filter(|n| self.selected_notes.contains(&n.id))
                .cloned()
                .collect()
        };
        if source.is_empty() {
            return false;
        }
        let min_s = source.iter().map(|n| n.start_beat).fold(f64::MAX, f64::min);
        let max_e = source
            .iter()
            .map(|n| n.start_beat + n.duration_beats)
            .fold(0.0_f64, f64::max);
        let span = ((max_e - min_s).max(0.25) / 1.0).ceil();

        let mut new_notes = Vec::with_capacity(source.len());
        let mut new_sel = HashSet::new();
        for n in source {
            let nid = project.alloc_id();
            new_sel.insert(nid);
            new_notes.push(Note {
                id: nid,
                pitch: n.pitch,
                start_beat: n.start_beat + span,
                duration_beats: n.duration_beats,
                velocity: n.velocity,
            });
        }

        if let Some(pat) = project.pattern_mut(pattern_id) {
            pat.notes.extend(new_notes);
            let max_end = pat
                .notes
                .iter()
                .map(|n| n.start_beat + n.duration_beats)
                .fold(pat.length_beats, f64::max);
            pat.length_beats = (max_end / 4.0).ceil() * 4.0;
        }
        self.selected_notes = new_sel;
        true
    }
}
