use crate::theme::{
    self, AMBER, BG_ELEVATED, BG_SURFACE, BG_VOID, BG_WELL, BORDER_DEFAULT, BORDER_SUBTLE, CYAN,
    EMERALD, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};
use egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};
use prism_core::{Note, Project};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PianoRollTool {
    Draw,
    Select,
    Delete,
    Slice,
}

impl PianoRollTool {
    pub fn label(self) -> &'static str {
        match self {
            PianoRollTool::Draw => "Draw",
            PianoRollTool::Select => "Select",
            PianoRollTool::Delete => "Del",
            PianoRollTool::Slice => "Slice",
        }
    }

    pub fn shortcut_hint(self) -> &'static str {
        match self {
            PianoRollTool::Draw => "Draw tool (P): Click to place notes, drag to move, right-click to delete, Ctrl+Drag to box-select",
            PianoRollTool::Select => "Select tool (E): Click & drag to box-select notes, drag selected notes together, Del to remove",
            PianoRollTool::Delete => "Delete tool (D): Click or sweep over notes to erase",
            PianoRollTool::Slice => "Slice tool (C): Click any note to split it at the grid snap line",
        }
    }
}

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

#[derive(Clone)]
enum DragAction {
    MoveNotes {
        anchor_note_id: u64,
        anchor_orig_start: f64,
        anchor_orig_pitch: i32,
        grab_beat_offset: f64,
        last_preview_pitch: u8,
        /// Original `(start_beat, pitch)` for every note moving together
        orig_positions: HashMap<u64, (f64, i32)>,
    },
    ResizeNotes {
        anchor_note_id: u64,
        anchor_orig_end: f64,
        orig_durations: HashMap<u64, f64>,
    },
    MarqueeSelect {
        start_pos: Pos2,
        cur_pos: Pos2,
        additive: bool,
        base_selection: HashSet<u64>,
    },
    EraseSweep,
}

pub enum PianoRollEvent {
    PreviewOn { pitch: u8, velocity: f32 },
    PreviewOff { pitch: u8 },
    SeekBeat(f64),
    UntetherFollow,
    ProjectModified,
}

pub struct PianoRollState {
    pub tool: PianoRollTool,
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
    clipboard: Vec<Note>,
    drag: Option<DragAction>,
    middle_panning: bool,
    active_key_preview: Option<u8>,
    last_seek_beat: Option<f64>,
    last_seek_at: Instant,
}

impl Default for PianoRollState {
    fn default() -> Self {
        Self {
            tool: PianoRollTool::Draw,
            pixels_per_beat: 64.0,
            row_height: 17.0,
            scroll_x_beats: 0.0,
            top_pitch: 82.0,
            snap: SnapGrid::Quarter,
            ghost_notes: true,
            scale: ScaleKind::Minor,
            scale_root: 9,
            show_velocity: true,
            last_note_length: 0.5,
            selected_notes: HashSet::new(),
            clipboard: Vec::new(),
            drag: None,
            middle_panning: false,
            active_key_preview: None,
            last_seek_beat: None,
            last_seek_at: Instant::now() - std::time::Duration::from_secs(1),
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
        let active_track_name = project
            .tracks
            .get(active_track_idx)
            .map(|t| t.name.clone())
            .unwrap_or_else(|| "Track".into());

        // --- Piano Roll Toolbar (responsive 1-row on ultrawide/1440p, clean 2-row on compact widths) ---
        let compact_toolbar = ui.available_width() < 760.0;
        let draw_secondary_controls = |ui: &mut egui::Ui,
                                       snap: &mut SnapGrid,
                                       ghost_notes: &mut bool,
                                       show_velocity: &mut bool,
                                       scale_root: &mut u8,
                                       scale: &mut ScaleKind,
                                       want_dup: &mut bool,
                                       want_clear: &mut bool| {
            ui.label(egui::RichText::new("Snap").size(10.5).color(TEXT_MUTED));
            egui::ComboBox::from_id_salt("pr_snap")
                .width(50.0)
                .selected_text(snap.label())
                .show_ui(ui, |ui| {
                    for s in [
                        SnapGrid::Beat,
                        SnapGrid::Half,
                        SnapGrid::Quarter,
                        SnapGrid::Eighth,
                        SnapGrid::Free,
                    ] {
                        ui.selectable_value(snap, s, s.label());
                    }
                });

            egui::Frame::NONE
                .fill(BG_WELL)
                .corner_radius(egui::CornerRadius::same(4))
                .inner_margin(egui::Margin::symmetric(2, 1))
                .stroke(Stroke::new(0.8_f32, BORDER_SUBTLE))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        theme::segment_toggle(
                            ui,
                            "Ghost",
                            ghost_notes,
                            Some(TEXT_PRIMARY),
                            Some("Show other tracks' notes subtly greyed out behind active track"),
                        );
                        theme::segment_toggle(
                            ui,
                            "Vel",
                            show_velocity,
                            Some(TEXT_PRIMARY),
                            Some("Show velocity lane"),
                        );
                    });
                });
            let _ = (CYAN, EMERALD);

            ui.label(egui::RichText::new("Scale").size(10.5).color(TEXT_MUTED));
            egui::ComboBox::from_id_salt("pr_root")
                .width(36.0)
                .selected_text(NOTE_NAMES[(*scale_root % 12) as usize])
                .show_ui(ui, |ui| {
                    for r in 0..12u8 {
                        ui.selectable_value(scale_root, r, NOTE_NAMES[r as usize]);
                    }
                });
            egui::ComboBox::from_id_salt("pr_scale")
                .width(88.0)
                .selected_text(scale.label())
                .show_ui(ui, |ui| {
                    for sc in [
                        ScaleKind::Off,
                        ScaleKind::Minor,
                        ScaleKind::Major,
                        ScaleKind::HarmonicMinor,
                        ScaleKind::PentatonicMinor,
                        ScaleKind::Phrygian,
                    ] {
                        ui.selectable_value(scale, sc, sc.label());
                    }
                });

            if ui
                .small_button("Dup")
                .on_hover_text("Duplicate selected/all notes right after (Ctrl+B)")
                .clicked()
            {
                *want_dup = true;
            }
            if ui.small_button("Clear").clicked() {
                *want_clear = true;
            }
        };

        let mut want_dup = false;
        let mut want_clear = false;

        ui.horizontal(|ui| {
            theme::section_header(ui, &format!("PIANO ROLL · {active_track_name}"), AMBER);
            ui.add_space(4.0);

            // Segmented FL-style tool pill container
            egui::Frame::NONE
                .fill(BG_WELL)
                .corner_radius(egui::CornerRadius::same(6))
                .inner_margin(egui::Margin::symmetric(3, 2))
                .stroke(Stroke::new(0.8_f32, BORDER_DEFAULT))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        for t in [
                            PianoRollTool::Draw,
                            PianoRollTool::Select,
                            PianoRollTool::Delete,
                            PianoRollTool::Slice,
                        ] {
                            let active = self.tool == t;
                            let btn = egui::Button::new(
                                egui::RichText::new(t.label())
                                    .size(10.5)
                                    .strong()
                                    .color(if active {
                                        Color32::from_rgb(16, 18, 22)
                                    } else {
                                        TEXT_SECONDARY
                                    }),
                            )
                            .fill(if active { AMBER } else { Color32::TRANSPARENT })
                            .stroke(Stroke::NONE)
                            .corner_radius(egui::CornerRadius::same(4));
                            if ui.add(btn).on_hover_text(t.shortcut_hint()).clicked() {
                                self.tool = t;
                            }
                        }
                    });
                });

            if !compact_toolbar {
                ui.add_space(3.0);
                draw_secondary_controls(
                    ui,
                    &mut self.snap,
                    &mut self.ghost_notes,
                    &mut self.show_velocity,
                    &mut self.scale_root,
                    &mut self.scale,
                    &mut want_dup,
                    &mut want_clear,
                );
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                theme::studio_hslider(ui, &mut self.pixels_per_beat, 20.0..=260.0, 64.0, AMBER, 68.0)
                    .on_hover_text("Ctrl+Wheel: Zoom notes (H+V)  |  Alt+Wheel: Note height");
                ui.label(egui::RichText::new("Zoom").size(10.5).color(TEXT_MUTED));
            });
        });

        if compact_toolbar {
            ui.horizontal(|ui| {
                draw_secondary_controls(
                    ui,
                    &mut self.snap,
                    &mut self.ghost_notes,
                    &mut self.show_velocity,
                    &mut self.scale_root,
                    &mut self.scale,
                    &mut want_dup,
                    &mut want_clear,
                );
            });
        }

        if want_dup && self.duplicate_notes(project, active_pattern_id) {
            events.push(PianoRollEvent::ProjectModified);
        }
        if want_clear && let Some(pat) = project.pattern_mut(active_pattern_id) {
            pat.notes.clear();
            self.selected_notes.clear();
            events.push(PianoRollEvent::ProjectModified);
        }
        ui.add_space(3.0);

        // Keyboard shortcuts (only when no TextEdit has focus)
        if !ui.ctx().wants_keyboard_input() {
            let (ctrl, shift) = ui.input(|i| (i.modifiers.ctrl || i.modifiers.command, i.modifiers.shift));
            if !ctrl {
                if ui.input(|i| i.key_pressed(egui::Key::P)) {
                    self.tool = PianoRollTool::Draw;
                } else if ui.input(|i| i.key_pressed(egui::Key::E)) {
                    self.tool = PianoRollTool::Select;
                } else if ui.input(|i| i.key_pressed(egui::Key::D)) {
                    self.tool = PianoRollTool::Delete;
                } else if ui.input(|i| i.key_pressed(egui::Key::C)) {
                    self.tool = PianoRollTool::Slice;
                }
            }
            if ctrl && ui.input(|i| i.key_pressed(egui::Key::A)) {
                if let Some(pat) = project.pattern(active_pattern_id) {
                    self.selected_notes = pat.notes.iter().map(|n| n.id).collect();
                }
            }
            if ctrl && ui.input(|i| i.key_pressed(egui::Key::B)) {
                if self.duplicate_notes(project, active_pattern_id) {
                    events.push(PianoRollEvent::ProjectModified);
                }
            }
            if ctrl && ui.input(|i| i.key_pressed(egui::Key::C)) && !self.selected_notes.is_empty() {
                if let Some(pat) = project.pattern(active_pattern_id) {
                    self.clipboard = pat
                        .notes
                        .iter()
                        .filter(|n| self.selected_notes.contains(&n.id))
                        .cloned()
                        .collect();
                }
            }
            if ctrl && ui.input(|i| i.key_pressed(egui::Key::V)) && !self.clipboard.is_empty() {
                let min_s = self
                    .clipboard
                    .iter()
                    .map(|n| n.start_beat)
                    .fold(f64::MAX, f64::min);
                let paste_at = self.snap.snap_floor(playhead_beat);
                let mut new_notes = Vec::with_capacity(self.clipboard.len());
                let mut new_sel = HashSet::new();
                for n in &self.clipboard {
                    let nid = project.alloc_id();
                    new_sel.insert(nid);
                    new_notes.push(Note {
                        id: nid,
                        pitch: n.pitch,
                        start_beat: (n.start_beat - min_s + paste_at).max(0.0),
                        duration_beats: n.duration_beats,
                        velocity: n.velocity,
                    });
                }
                if let Some(pat) = project.pattern_mut(active_pattern_id) {
                    pat.notes.extend(new_notes);
                    let max_end = pat
                        .notes
                        .iter()
                        .map(|n| n.start_beat + n.duration_beats)
                        .fold(pat.length_beats, f64::max);
                    pat.length_beats = (max_end / 4.0).ceil() * 4.0;
                }
                self.selected_notes = new_sel;
                events.push(PianoRollEvent::ProjectModified);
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
            // Arrow-key transpose / nudge selected notes!
            if !self.selected_notes.is_empty() {
                let pitch_delta = if ui.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
                    if shift { 12 } else { 1 }
                } else if ui.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
                    if shift { -12 } else { -1 }
                } else {
                    0
                };
                let step = if self.snap == SnapGrid::Free { 0.25 } else { self.snap.beats() };
                let beat_delta = if ui.input(|i| i.key_pressed(egui::Key::ArrowRight)) {
                    step
                } else if ui.input(|i| i.key_pressed(egui::Key::ArrowLeft)) {
                    -step
                } else {
                    0.0
                };
                if (pitch_delta != 0 || beat_delta != 0.0)
                    && let Some(pat) = project.pattern_mut(active_pattern_id)
                {
                    for n in &mut pat.notes {
                        if self.selected_notes.contains(&n.id) {
                            n.pitch = (n.pitch as i32 + pitch_delta).clamp(0, 127) as u8;
                            n.start_beat = (n.start_beat + beat_delta).max(0.0);
                        }
                    }
                    events.push(PianoRollEvent::ProjectModified);
                }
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

        // Handle FL Studio-style scroll, smooth latched middle-mouse pan & cursor-anchored zoom!
        let grid_resp = ui.interact(grid_rect, ui.id().with("pr_grid"), Sense::click_and_drag());
        let pointer_in_roll = ui
            .input(|i| i.pointer.hover_pos())
            .is_some_and(|p| grid_rect.contains(p) || keys_rect.contains(p) || ruler_rect.contains(p));

        let mut user_scrolled_h = false;
        let middle_down = ui.input(|i| i.pointer.middle_down());
        let middle_pressed = ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Middle));
        if !middle_down {
            self.middle_panning = false;
        } else if middle_pressed && (grid_resp.hovered() || pointer_in_roll) {
            self.middle_panning = true;
        }

        if self.middle_panning {
            let delta = ui.input(|i| i.pointer.delta());
            if delta.x.abs() > 0.01 {
                self.scroll_x_beats =
                    (self.scroll_x_beats - delta.x / self.pixels_per_beat).max(0.0);
                user_scrolled_h = true;
            }
            if delta.y.abs() > 0.01 {
                self.top_pitch = (self.top_pitch + delta.y / self.row_height).clamp(24.0, 127.0);
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }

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
                    let v_factor = 1.0 + (factor - 1.0) * 0.55;
                    self.row_height = (self.row_height * v_factor).clamp(11.0, 34.0);
                } else if alt {
                    self.row_height = (self.row_height * factor).clamp(10.0, 38.0);
                }

                self.scroll_x_beats = (anchor_beat - cursor_x / self.pixels_per_beat).max(0.0);
                self.top_pitch = (anchor_pitch + cursor_y / self.row_height).clamp(24.0, 127.0);
                user_scrolled_h = true;
            } else if shift || scroll_delta.x.abs() > scroll_delta.y.abs() {
                let dx = if shift { scroll_delta.y } else { scroll_delta.x };
                if dx.abs() > 0.1 {
                    self.scroll_x_beats = (self.scroll_x_beats - dx / self.pixels_per_beat).max(0.0);
                    user_scrolled_h = true;
                }
            } else if scroll_delta.y.abs() > 0.1 {
                self.top_pitch =
                    (self.top_pitch + scroll_delta.y / self.row_height * 0.6).clamp(24.0, 127.0);
            }
        }

        if user_scrolled_h && playing && follow_playhead {
            events.push(PianoRollEvent::UntetherFollow);
        }

        // FL Studio-style Auto-Scroll (yields immediately when user scrolls/pans!)
        if playing && follow_playhead && !user_scrolled_h && !self.middle_panning && grid_rect.width() > 40.0 {
            let vis_beats = grid_rect.width() / self.pixels_per_beat;
            let ph = playhead_beat as f32;
            if ph < self.scroll_x_beats || ph > self.scroll_x_beats + vis_beats * 0.88 {
                self.scroll_x_beats = (ph - vis_beats * 0.12).max(0.0);
            }
        }

        // Ruler seek interaction (debounced so clicking & holding never spams SeekBeat/audio!)
        let ruler_resp = ui.interact(ruler_rect, ui.id().with("pr_ruler"), Sense::click_and_drag());
        if (ruler_resp.clicked() || ruler_resp.drag_started())
            && let Some(pos) = ruler_resp.interact_pointer_pos()
        {
            let beat = ((pos.x - ruler_rect.min.x) / self.pixels_per_beat + self.scroll_x_beats)
                .max(0.0) as f64;
            let snapped = self.snap.snap(beat);
            self.last_seek_beat = Some(snapped);
            self.last_seek_at = Instant::now();
            events.push(PianoRollEvent::SeekBeat(snapped));
        } else if ruler_resp.dragged()
            && let Some(pos) = ruler_resp.interact_pointer_pos()
        {
            let beat = ((pos.x - ruler_rect.min.x) / self.pixels_per_beat + self.scroll_x_beats)
                .max(0.0) as f64;
            let snapped = self.snap.snap(beat);
            let moved = self
                .last_seek_beat
                .is_none_or(|prev| (prev - snapped).abs() > 1e-4);
            if moved && self.last_seek_at.elapsed().as_millis() >= 70 {
                self.last_seek_beat = Some(snapped);
                self.last_seek_at = Instant::now();
                events.push(PianoRollEvent::SeekBeat(snapped));
            }
        } else if !ruler_resp.is_pointer_button_down_on() {
            self.last_seek_beat = None;
        }

        let painter = ui.painter_at(full_rect);
        painter.rect_filled(full_rect, 4.0, BG_VOID);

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
        ruler_painter.rect_filled(ruler_rect, 0.0, BG_WELL);
        ruler_painter.line_segment(
            [ruler_rect.left_bottom(), ruler_rect.right_bottom()],
            Stroke::new(1.0_f32, BORDER_DEFAULT),
        );
        let first_beat = self.scroll_x_beats.floor().max(0.0) as i32;
        let visible_beats = (grid_rect.width() / self.pixels_per_beat).ceil() as i32 + 2;
        for b in first_beat..=(first_beat + visible_beats) {
            let x = beat_to_x(b as f64);
            let is_bar = b % 4 == 0;
            ruler_painter.line_segment(
                [
                    Pos2::new(x, ruler_rect.min.y + if is_bar { 2.0 } else { 13.0 }),
                    Pos2::new(x, ruler_rect.max.y),
                ],
                Stroke::new(1.0_f32, if is_bar { BORDER_DEFAULT } else { BORDER_SUBTLE }),
            );
            if is_bar {
                let bar_num = b / 4 + 1;
                ruler_painter.text(
                    Pos2::new(x + 5.0, ruler_rect.min.y + 4.0),
                    egui::Align2::LEFT_TOP,
                    format!("{bar_num}"),
                    egui::FontId::monospace(10.5),
                    TEXT_SECONDARY,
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
                        Color32::from_rgb(31, 35, 45)
                    } else {
                        Color32::from_rgb(24, 27, 35)
                    }
                } else {
                    Color32::from_rgb(16, 18, 24)
                }
            } else if black {
                Color32::from_rgb(18, 21, 27)
            } else {
                Color32::from_rgb(24, 27, 35)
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
                    if p % 12 == 0 {
                        BORDER_DEFAULT
                    } else {
                        Color32::from_rgb(33, 38, 50)
                    },
                ),
            );

            // Sculpted 3D-shaded Piano Key
            let key_color = if self.active_key_preview == Some(p) {
                AMBER
            } else if black {
                Color32::from_rgb(24, 27, 36)
            } else {
                Color32::from_rgb(222, 226, 234)
            };
            let key_rect = Rect::from_min_max(
                Pos2::new(keys_rect.min.x, y0),
                Pos2::new(keys_rect.max.x - 1.0, y1 - 0.5),
            );
            keys_painter.rect_filled(key_rect, 1.5, key_color);
            if black {
                // Subtle raised bevel on black keys
                keys_painter.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(key_rect.min.x + 1.0, key_rect.min.y + 1.0),
                        Pos2::new(key_rect.max.x - 10.0, key_rect.max.y - 1.0),
                    ),
                    1.0,
                    Color32::from_rgb(36, 40, 52),
                );
            } else {
                // Subtle right-edge shadow separating keyboard from grid
                keys_painter.line_segment(
                    [Pos2::new(key_rect.max.x - 1.0, y0), Pos2::new(key_rect.max.x - 1.0, y1)],
                    Stroke::new(1.5_f32, Color32::from_rgb(165, 172, 188)),
                );
            }
            if p % 12 == 0 || self.row_height >= 16.0 {
                let oct = (p as i32 / 12) - 1;
                let label = format!("{}{}", NOTE_NAMES[(p % 12) as usize], oct);
                keys_painter.text(
                    Pos2::new(key_rect.max.x - 4.0, key_rect.center().y),
                    egui::Align2::RIGHT_CENTER,
                    label,
                    egui::FontId::monospace(9.5),
                    if black {
                        TEXT_MUTED
                    } else if p % 12 == 0 {
                        Color32::from_rgb(20, 24, 34)
                    } else {
                        Color32::from_rgb(66, 72, 86)
                    },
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
                events.push(PianoRollEvent::PreviewOn {
                    pitch: p,
                    velocity: 0.85,
                });
                self.active_key_preview = Some(p);
            }
        } else if let Some(old_p) = self.active_key_preview.take() {
            events.push(PianoRollEvent::PreviewOff { pitch: old_p });
        }

        // --- Draw Subtle Alternating Bar Shading + Vertical Beat & Snap Grid Lines ---
        let first_bar_pr = (self.scroll_x_beats / 4.0).floor().max(0.0) as i32;
        let vis_bars_pr = (visible_beats / 4) + 2;
        for bar in first_bar_pr..=(first_bar_pr + vis_bars_pr) {
            if bar % 2 == 1 {
                let bx0 = beat_to_x((bar * 4) as f64);
                let bx1 = beat_to_x(((bar + 1) * 4) as f64);
                grid_painter.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(bx0, grid_rect.min.y),
                        Pos2::new(bx1, grid_rect.max.y),
                    ),
                    0.0,
                    Color32::from_black_alpha(18),
                );
            }
        }

        let sub_step = if self.snap == SnapGrid::Free {
            0.25
        } else {
            self.snap.beats().min(0.5)
        };
        let start_sub = (self.scroll_x_beats as f64 / sub_step).floor().max(0.0) as i64;
        let end_sub =
            ((self.scroll_x_beats as f64 + visible_beats as f64) / sub_step).ceil() as i64;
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

        // --- Draw Subtle Greyed-Out Translucent Ghost Notes from Other Tracks (FL Studio style!) ---
        if self.ghost_notes {
            let ghost_fill = Color32::from_rgba_unmultiplied(150, 162, 178, 36);
            let ghost_stroke = Color32::from_rgba_unmultiplied(185, 198, 215, 28);
            let mut seen_ghosts: HashSet<(u8, i64)> = HashSet::new();

            for (ti, track) in project.tracks.iter().enumerate() {
                if ti == active_track_idx {
                    continue;
                }
                if let Some(clip) = track.clips.first()
                    && let Some(pat) = project.pattern(clip.pattern_id)
                {
                    for n in &pat.notes {
                        let x0 = beat_to_x(n.start_beat);
                        let x1 = beat_to_x(n.start_beat + n.duration_beats);
                        let y0 = pitch_to_y(n.pitch) + 1.0;
                        let y1 = y0 + self.row_height - 2.0;
                        if x1 < grid_rect.min.x
                            || x0 > grid_rect.max.x
                            || y1 < grid_rect.min.y
                            || y0 > grid_rect.max.y
                        {
                            continue;
                        }
                        // Avoid stacking 4 translucent drum hits on the exact same pitch+beat into opaque white
                        let key = (n.pitch, (n.start_beat * 16.0).round() as i64);
                        if !seen_ghosts.insert(key) {
                            continue;
                        }
                        let r = Rect::from_min_max(
                            Pos2::new(x0, y0),
                            Pos2::new(x1.max(x0 + 3.0), y1),
                        );
                        grid_painter.rect_filled(r, 2.0, ghost_fill);
                        grid_painter.rect_stroke(
                            r,
                            2.0,
                            Stroke::new(0.6_f32, ghost_stroke),
                            egui::StrokeKind::Inside,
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

        // --- Handle FL Studio-style Tool & Mouse Editing on Grid ---
        let pointer_pos = ui.input(|i| i.pointer.hover_pos());
        let primary_pressed = grid_resp.hovered() && ui.input(|i| i.pointer.primary_pressed());
        let primary_down = ui.input(|i| i.pointer.primary_down());
        let secondary_pressed = grid_resp.hovered() && ui.input(|i| i.pointer.secondary_pressed());
        let secondary_down = ui.input(|i| i.pointer.secondary_down());
        let (ctrl_held, shift_held) =
            ui.input(|i| (i.modifiers.ctrl || i.modifiers.command, i.modifiers.shift));

        if let Some(pos) = pointer_pos {
            // Find active-track note under cursor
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

            if grid_resp.hovered() {
                if let Some((_, _, _, _, true)) = hit_note
                    && matches!(self.tool, PianoRollTool::Draw | PianoRollTool::Select)
                {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                } else if self.tool == PianoRollTool::Select || ctrl_held {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                }
            }

            // Right-click / right-drag erase OR Delete tool sweep
            let erasing = secondary_pressed
                || (secondary_down && matches!(self.drag, Some(DragAction::EraseSweep)))
                || (self.tool == PianoRollTool::Delete
                    && (primary_pressed
                        || (primary_down && matches!(self.drag, Some(DragAction::EraseSweep)))));

            if erasing {
                self.drag = Some(DragAction::EraseSweep);
                if let Some((nid, _, _, _, _)) = hit_note
                    && let Some(pat) = project.pattern_mut(active_pattern_id)
                {
                    pat.notes.retain(|n| n.id != nid);
                    self.selected_notes.remove(&nid);
                    events.push(PianoRollEvent::ProjectModified);
                }
            } else if primary_pressed {
                match self.tool {
                    PianoRollTool::Slice => {
                        if let Some((nid, n_start, n_dur, n_pitch, _)) = hit_note {
                            let cut_beat = self.snap.snap(x_to_beat(pos.x));
                            if cut_beat > n_start + 0.03 && cut_beat < n_start + n_dur - 0.03 {
                                let new_id = project.alloc_id();
                                if let Some(pat) = project.pattern_mut(active_pattern_id)
                                    && let Some(orig) = pat.notes.iter_mut().find(|n| n.id == nid)
                                {
                                    let vel = orig.velocity;
                                    let right_dur = (n_start + n_dur) - cut_beat;
                                    orig.duration_beats = cut_beat - n_start;
                                    pat.notes.push(Note {
                                        id: new_id,
                                        pitch: n_pitch,
                                        start_beat: cut_beat,
                                        duration_beats: right_dur,
                                        velocity: vel,
                                    });
                                    events.push(PianoRollEvent::ProjectModified);
                                }
                            }
                        }
                    }
                    PianoRollTool::Select => {
                        if let Some((nid, n_start, n_dur, n_pitch, on_edge)) = hit_note {
                            self.last_note_length = n_dur;
                            if shift_held {
                                if self.selected_notes.contains(&nid) {
                                    self.selected_notes.remove(&nid);
                                } else {
                                    self.selected_notes.insert(nid);
                                }
                            } else if !self.selected_notes.contains(&nid) {
                                self.selected_notes.clear();
                                self.selected_notes.insert(nid);
                            }
                            if on_edge {
                                let mut orig_durations = HashMap::new();
                                if let Some(pat) = project.pattern(active_pattern_id) {
                                    for n in &pat.notes {
                                        if self.selected_notes.contains(&n.id) {
                                            orig_durations.insert(n.id, n.duration_beats);
                                        }
                                    }
                                }
                                self.drag = Some(DragAction::ResizeNotes {
                                    anchor_note_id: nid,
                                    anchor_orig_end: n_start + n_dur,
                                    orig_durations,
                                });
                            } else if self.selected_notes.contains(&nid) {
                                let mut orig_positions = HashMap::new();
                                if let Some(pat) = project.pattern(active_pattern_id) {
                                    for n in &pat.notes {
                                        if self.selected_notes.contains(&n.id) {
                                            orig_positions.insert(n.id, (n.start_beat, n.pitch as i32));
                                        }
                                    }
                                }
                                self.drag = Some(DragAction::MoveNotes {
                                    anchor_note_id: nid,
                                    anchor_orig_start: n_start,
                                    anchor_orig_pitch: n_pitch as i32,
                                    grab_beat_offset: x_to_beat(pos.x) - n_start,
                                    last_preview_pitch: n_pitch,
                                    orig_positions,
                                });
                                events.push(PianoRollEvent::PreviewOn {
                                    pitch: n_pitch,
                                    velocity: 0.82,
                                });
                            }
                        } else {
                            // Start box marquee selection!
                            let base = if shift_held {
                                self.selected_notes.clone()
                            } else {
                                self.selected_notes.clear();
                                HashSet::new()
                            };
                            self.drag = Some(DragAction::MarqueeSelect {
                                start_pos: pos,
                                cur_pos: pos,
                                additive: shift_held,
                                base_selection: base,
                            });
                        }
                    }
                    PianoRollTool::Draw => {
                        if ctrl_held {
                            // FL Studio shortcut: Ctrl+Drag in Draw mode starts box marquee select!
                            let base = if shift_held {
                                self.selected_notes.clone()
                            } else {
                                self.selected_notes.clear();
                                HashSet::new()
                            };
                            self.drag = Some(DragAction::MarqueeSelect {
                                start_pos: pos,
                                cur_pos: pos,
                                additive: shift_held,
                                base_selection: base,
                            });
                        } else if let Some((nid, n_start, n_dur, n_pitch, on_edge)) = hit_note {
                            self.last_note_length = n_dur;
                            if !shift_held && !self.selected_notes.contains(&nid) {
                                self.selected_notes.clear();
                            }
                            self.selected_notes.insert(nid);

                            if on_edge {
                                let mut orig_durations = HashMap::new();
                                if let Some(pat) = project.pattern(active_pattern_id) {
                                    for n in &pat.notes {
                                        if self.selected_notes.contains(&n.id) {
                                            orig_durations.insert(n.id, n.duration_beats);
                                        }
                                    }
                                }
                                self.drag = Some(DragAction::ResizeNotes {
                                    anchor_note_id: nid,
                                    anchor_orig_end: n_start + n_dur,
                                    orig_durations,
                                });
                            } else {
                                let mut orig_positions = HashMap::new();
                                if let Some(pat) = project.pattern(active_pattern_id) {
                                    for n in &pat.notes {
                                        if self.selected_notes.contains(&n.id) {
                                            orig_positions.insert(n.id, (n.start_beat, n.pitch as i32));
                                        }
                                    }
                                }
                                self.drag = Some(DragAction::MoveNotes {
                                    anchor_note_id: nid,
                                    anchor_orig_start: n_start,
                                    anchor_orig_pitch: n_pitch as i32,
                                    grab_beat_offset: x_to_beat(pos.x) - n_start,
                                    last_preview_pitch: n_pitch,
                                    orig_positions,
                                });
                                events.push(PianoRollEvent::PreviewOn {
                                    pitch: n_pitch,
                                    velocity: 0.82,
                                });
                            }
                        } else {
                            // Normal click on empty grid: paint a new note!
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
                            let mut orig_positions = HashMap::new();
                            orig_positions.insert(nid, (start_beat, pitch as i32));
                            self.drag = Some(DragAction::MoveNotes {
                                anchor_note_id: nid,
                                anchor_orig_start: start_beat,
                                anchor_orig_pitch: pitch as i32,
                                grab_beat_offset: 0.0,
                                last_preview_pitch: pitch,
                                orig_positions,
                            });
                            events.push(PianoRollEvent::PreviewOn {
                                pitch,
                                velocity: 0.85,
                            });
                            events.push(PianoRollEvent::ProjectModified);
                        }
                    }
                    PianoRollTool::Delete => {}
                }
            }

            // Active drag updates
            if primary_down && let Some(action) = self.drag.clone() {
                match action {
                    DragAction::MoveNotes {
                        anchor_note_id,
                        anchor_orig_start,
                        anchor_orig_pitch,
                        grab_beat_offset,
                        last_preview_pitch,
                        orig_positions,
                    } => {
                        let new_anchor_pitch = y_to_pitch(pos.y) as i32;
                        let new_anchor_start =
                            self.snap.snap((x_to_beat(pos.x) - grab_beat_offset).max(0.0));
                        let delta_beat = new_anchor_start - anchor_orig_start;
                        let delta_pitch = new_anchor_pitch - anchor_orig_pitch;

                        let mut changed = false;
                        if let Some(pat) = project.pattern_mut(active_pattern_id) {
                            for n in &mut pat.notes {
                                if let Some(&(os, op)) = orig_positions.get(&n.id) {
                                    let ns = (os + delta_beat).max(0.0);
                                    let np = (op + delta_pitch).clamp(0, 127) as u8;
                                    if n.pitch != np || (n.start_beat - ns).abs() > 1e-4 {
                                        n.pitch = np;
                                        n.start_beat = ns;
                                        changed = true;
                                    }
                                }
                            }
                        }
                        let preview_p = new_anchor_pitch.clamp(0, 127) as u8;
                        if preview_p != last_preview_pitch {
                            events.push(PianoRollEvent::PreviewOff {
                                pitch: last_preview_pitch,
                            });
                            events.push(PianoRollEvent::PreviewOn {
                                pitch: preview_p,
                                velocity: 0.82,
                            });
                            self.drag = Some(DragAction::MoveNotes {
                                anchor_note_id,
                                anchor_orig_start,
                                anchor_orig_pitch,
                                grab_beat_offset,
                                last_preview_pitch: preview_p,
                                orig_positions,
                            });
                        }
                        if changed {
                            events.push(PianoRollEvent::ProjectModified);
                        }
                    }
                    DragAction::ResizeNotes {
                        anchor_note_id,
                        anchor_orig_end,
                        orig_durations,
                    } => {
                        let cur_end = self.snap.snap(x_to_beat(pos.x));
                        let delta_dur = cur_end - anchor_orig_end;
                        let min_dur = if self.snap == SnapGrid::Free {
                            0.0625
                        } else {
                            self.snap.beats()
                        };
                        let mut changed = false;
                        if let Some(pat) = project.pattern_mut(active_pattern_id) {
                            for n in &mut pat.notes {
                                if let Some(&od) = orig_durations.get(&n.id) {
                                    let nd = (od + delta_dur).max(min_dur);
                                    if (n.duration_beats - nd).abs() > 1e-4 {
                                        n.duration_beats = nd;
                                        if n.id == anchor_note_id {
                                            self.last_note_length = nd;
                                        }
                                        changed = true;
                                    }
                                }
                            }
                        }
                        if changed {
                            events.push(PianoRollEvent::ProjectModified);
                        }
                    }
                    DragAction::MarqueeSelect {
                        start_pos,
                        additive,
                        base_selection,
                        ..
                    } => {
                        let sel_rect = Rect::from_two_pos(start_pos, pos);
                        let mut next_sel = if additive {
                            base_selection.clone()
                        } else {
                            HashSet::new()
                        };
                        if let Some(pat) = project.pattern(active_pattern_id) {
                            for n in &pat.notes {
                                let x0 = beat_to_x(n.start_beat);
                                let x1 = beat_to_x(n.start_beat + n.duration_beats).max(x0 + 5.0);
                                let y0 = pitch_to_y(n.pitch) + 1.0;
                                let y1 = y0 + self.row_height - 2.0;
                                let nr = Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1));
                                if nr.intersects(sel_rect) {
                                    next_sel.insert(n.id);
                                }
                            }
                        }
                        self.selected_notes = next_sel;
                        self.drag = Some(DragAction::MarqueeSelect {
                            start_pos,
                            cur_pos: pos,
                            additive,
                            base_selection,
                        });
                    }
                    DragAction::EraseSweep => {}
                }
            }
        }

        if !primary_down && !secondary_down {
            if let Some(DragAction::MoveNotes {
                last_preview_pitch, ..
            }) = self.drag.take()
            {
                events.push(PianoRollEvent::PreviewOff {
                    pitch: last_preview_pitch,
                });
            } else {
                self.drag = None;
            }
        }

        // --- Render Sculpted Active Pattern Notes ---
        if let Some(pat) = project.pattern(active_pattern_id) {
            for n in &pat.notes {
                let x0 = beat_to_x(n.start_beat);
                let x1 = beat_to_x(n.start_beat + n.duration_beats).max(x0 + 5.0);
                let y0 = pitch_to_y(n.pitch) + 1.0;
                let y1 = y0 + self.row_height - 2.0;
                if x1 < grid_rect.min.x
                    || x0 > grid_rect.max.x
                    || y1 < grid_rect.min.y
                    || y0 > grid_rect.max.y
                {
                    continue;
                }
                let selected = self.selected_notes.contains(&n.id);
                let vel_boost = 0.62 + 0.38 * n.velocity;
                let fill = if selected {
                    Color32::from_rgb(255, 134, 96)
                } else {
                    Color32::from_rgb(
                        (track_color.r() as f32 * vel_boost) as u8,
                        (track_color.g() as f32 * vel_boost) as u8,
                        (track_color.b() as f32 * vel_boost) as u8,
                    )
                };
                let rect = Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1));
                grid_painter.rect_filled(rect, 3.0, fill);
                // Crisp top specular highlight bevel on every note!
                if rect.width() > 6.0 {
                    grid_painter.line_segment(
                        [
                            Pos2::new(rect.min.x + 2.0, rect.min.y + 1.0),
                            Pos2::new(rect.max.x - 2.0, rect.min.y + 1.0),
                        ],
                        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 85)),
                    );
                }
                grid_painter.rect_stroke(
                    rect,
                    3.0,
                    Stroke::new(
                        if selected { 1.8_f32 } else { 0.9_f32 },
                        if selected {
                            Color32::WHITE
                        } else {
                            Color32::from_rgba_unmultiplied(10, 12, 18, 210)
                        },
                    ),
                    egui::StrokeKind::Inside,
                );
                if rect.width() > 26.0 && self.row_height >= 12.0 {
                    let oct = (n.pitch as i32 / 12) - 1;
                    let txt = format!("{}{}", NOTE_NAMES[(n.pitch % 12) as usize], oct);
                    let font_sz = (self.row_height * 0.56).clamp(9.0, 13.0);
                    grid_painter.text(
                        Pos2::new(rect.min.x + 4.5, rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        txt,
                        egui::FontId::monospace(font_sz),
                        Color32::from_rgb(16, 18, 24),
                    );
                }
            }
        }

        // --- Draw Active Marquee Box Selection Overlay ---
        if let Some(DragAction::MarqueeSelect {
            start_pos, cur_pos, ..
        }) = &self.drag
        {
            let sel_rect = Rect::from_two_pos(*start_pos, *cur_pos);
            grid_painter.rect_filled(
                sel_rect,
                2.0,
                Color32::from_rgba_unmultiplied(245, 155, 80, 42),
            );
            grid_painter.rect_stroke(
                sel_rect,
                2.0,
                Stroke::new(1.5_f32, Color32::from_rgb(255, 185, 95)),
                egui::StrokeKind::Inside,
            );
        }

        // --- Draw Crisp Pixel-Snapped Playhead Line (no subpixel shimmer during 60 FPS playback!) ---
        let ph_x = beat_to_x(playhead_beat).round();
        if ph_x >= grid_rect.min.x && ph_x <= grid_rect.max.x {
            grid_painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(ph_x, grid_rect.min.y),
                    Pos2::new(ph_x + 2.0, grid_rect.max.y),
                ),
                0.0,
                Color32::from_rgb(90, 240, 155),
            );
            ruler_painter.circle_filled(
                Pos2::new(ph_x + 1.0, ruler_rect.max.y - 4.0),
                4.0,
                Color32::from_rgb(90, 240, 155),
            );
        }

        // --- Velocity Lane ---
        if self.show_velocity && vel_h > 10.0 {
            let vel_resp = ui.interact(vel_rect, ui.id().with("pr_vel"), Sense::click_and_drag());
            if (vel_resp.clicked() || vel_resp.dragged())
                && let Some(pos) = vel_resp.interact_pointer_pos()
            {
                let target_beat = x_to_beat(pos.x);
                let new_vel =
                    (1.0 - (pos.y - vel_rect.min.y) / vel_rect.height()).clamp(0.08, 1.0);
                let tol = (14.0 / self.pixels_per_beat) as f64;
                if let Some(pat) = project.pattern_mut(active_pattern_id) {
                    let mut changed = false;
                    for n in &mut pat.notes {
                        if (n.start_beat - target_beat).abs() <= tol
                            && (n.velocity - new_vel).abs() > 1e-3
                        {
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
            vp.rect_filled(vel_rect, 0.0, BG_WELL);
            vp.line_segment(
                [vel_rect.left_top(), vel_rect.right_top()],
                Stroke::new(1.0_f32, BORDER_DEFAULT),
            );
            painter.text(
                Pos2::new(avail.min.x + 6.0, vel_rect.min.y + 6.0),
                egui::Align2::LEFT_TOP,
                "Velocity",
                egui::FontId::proportional(10.0),
                TEXT_MUTED,
            );
            let _ = (BG_ELEVATED, BG_SURFACE, TEXT_PRIMARY);

            if let Some(pat) = project.pattern(active_pattern_id) {
                for n in &pat.notes {
                    let x = beat_to_x(n.start_beat) + 2.0;
                    if x < vel_rect.min.x || x > vel_rect.max.x {
                        continue;
                    }
                    let y_top = vel_rect.max.y - n.velocity * (vel_rect.height() - 6.0);
                    let col = if self.selected_notes.contains(&n.id) {
                        Color32::from_rgb(255, 130, 96)
                    } else {
                        track_color
                    };
                    vp.line_segment(
                        [Pos2::new(x, vel_rect.max.y - 2.0), Pos2::new(x, y_top)],
                        Stroke::new(3.0_f32, col),
                    );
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
