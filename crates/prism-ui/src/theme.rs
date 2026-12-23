use egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Pos2, Rect, Sense, Stroke, Vec2};
use std::f32::consts::PI;

// =============================================================================
// PRISMDAW STUDIO DESIGN SYSTEM — 90 / 8 / 2 DISCIPLINED PALETTE
// Warm neutral matte charcoal surfaces, alabaster/slate ink, single Amber accent
// =============================================================================

// 90% — Neutral Matte Charcoal Surface Hierarchy
pub const BG_VOID: Color32 = Color32::from_rgb(13, 15, 19);      // Deepest recessed wells (LCD, VU, spectrum)
pub const BG_BASE: Color32 = Color32::from_rgb(18, 20, 25);      // Canvas / deepest panel backdrop
pub const BG_PANEL: Color32 = Color32::from_rgb(22, 25, 31);     // Sidebars, header, mixer dock
pub const BG_SURFACE: Color32 = Color32::from_rgb(28, 32, 40);   // Cards, module blocks, inactive buttons
pub const BG_ELEVATED: Color32 = Color32::from_rgb(36, 41, 51);  // Selected cards, hovered controls
pub const BG_WELL: Color32 = Color32::from_rgb(15, 17, 22);      // Text inputs, slider tracks, recessed readouts

// Architectural Hairline Borders (whisper-quiet separation, zero visual noise)
pub const BORDER_HAIRLINE: Color32 = Color32::from_rgb(34, 39, 49);
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(42, 48, 60);
pub const BORDER_DEFAULT: Color32 = Color32::from_rgb(54, 61, 76);
pub const BORDER_BRIGHT: Color32 = Color32::from_rgb(82, 92, 114);

// 8% — Refined Typography Ink Hierarchy
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(236, 239, 244);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(158, 166, 182);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(104, 112, 128);

// 2% — Disciplined Semantic Accents (ONLY for state, focus, and live signal)
pub const AMBER: Color32 = Color32::from_rgb(245, 158, 63);      // Primary signature accent (focus, active tool, master)
pub const AMBER_SOFT: Color32 = Color32::from_rgb(252, 196, 130);
pub const CYAN: Color32 = Color32::from_rgb(86, 194, 236);       // Secondary modulation / drop target
pub const EMERALD: Color32 = Color32::from_rgb(46, 212, 138);    // Live audio / Play / Signal LEDs
pub const ROSE: Color32 = Color32::from_rgb(228, 82, 98);        // Mute LED / Clip / Danger
pub const GOLD: Color32 = Color32::from_rgb(235, 184, 58);       // Solo LED / Warning meter zone
pub const VIOLET: Color32 = Color32::from_rgb(166, 136, 240);    // VST / Synth subtle badge
pub const LED_OFF: Color32 = Color32::from_rgb(30, 34, 43);      // Calm neutral graphite for unlit VU segments

/// Load crisp native system UI sans-serif + monospace fonts (zero binary bloat, falls back gracefully).
fn load_studio_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    #[cfg(target_os = "windows")]
    let sans_candidates = [
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\arial.ttf",
    ];
    #[cfg(target_os = "windows")]
    let mono_candidates = [
        r"C:\Windows\Fonts\CascadiaMono.ttf",
        r"C:\Windows\Fonts\consola.ttf",
    ];

    #[cfg(target_os = "macos")]
    let sans_candidates = [
        "/System/Library/Fonts/SFNS.ttf",
        "/System/Library/Fonts/Helvetica.ttc",
    ];
    #[cfg(target_os = "macos")]
    let mono_candidates = [
        "/System/Library/Fonts/SFNSMono.ttf",
        "/System/Library/Fonts/Menlo.ttc",
    ];

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let sans_candidates = [
        "/usr/share/fonts/truetype/inter/Inter-Regular.ttf",
        "/usr/share/fonts/opentype/inter/Inter-Regular.otf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
    ];
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mono_candidates = [
        "/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
    ];

    if let Some(bytes) = sans_candidates
        .iter()
        .find_map(|p| std::fs::read(p).ok())
    {
        fonts
            .font_data
            .insert("studio_sans".to_owned(), FontData::from_owned(bytes).into());
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "studio_sans".to_owned());
    }

    if let Some(bytes) = mono_candidates
        .iter()
        .find_map(|p| std::fs::read(p).ok())
    {
        fonts
            .font_data
            .insert("studio_mono".to_owned(), FontData::from_owned(bytes).into());
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "studio_mono".to_owned());
    }

    ctx.set_fonts(fonts);
}

/// Apply the disciplined Studio design system & typography globally.
pub fn apply_studio_theme(ctx: &egui::Context) {
    load_studio_fonts(ctx);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(6.0, 5.0);
    style.spacing.button_padding = Vec2::new(8.0, 3.5);
    style.spacing.window_margin = egui::Margin::same(10);
    style.spacing.scroll.bar_width = 6.0;
    style.spacing.scroll.bar_inner_margin = 2.0;

    // Refined typographic scale
    style.text_styles.insert(
        egui::TextStyle::Body,
        egui::FontId::proportional(12.5),
    );
    style.text_styles.insert(
        egui::TextStyle::Button,
        egui::FontId::proportional(12.0),
    );
    style.text_styles.insert(
        egui::TextStyle::Small,
        egui::FontId::proportional(10.5),
    );
    style.text_styles.insert(
        egui::TextStyle::Monospace,
        egui::FontId::monospace(11.5),
    );

    let mut v = egui::Visuals::dark();
    v.dark_mode = true;
    v.panel_fill = BG_PANEL;
    v.window_fill = BG_SURFACE;
    v.extreme_bg_color = BG_WELL;
    v.faint_bg_color = BG_BASE;
    v.code_bg_color = BG_WELL;
    v.override_text_color = Some(TEXT_PRIMARY);
    v.hyperlink_color = AMBER;

    v.window_corner_radius = CornerRadius::same(8);
    v.window_stroke = Stroke::new(1.0_f32, BORDER_DEFAULT);
    v.window_shadow = egui::Shadow::NONE;
    v.popup_shadow = egui::Shadow::NONE;

    v.selection.bg_fill = Color32::from_rgba_unmultiplied(245, 158, 63, 56);
    v.selection.stroke = Stroke::new(1.0_f32, AMBER);

    v.widgets.noninteractive.bg_fill = BG_PANEL;
    v.widgets.noninteractive.weak_bg_fill = BG_BASE;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_HAIRLINE);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_SECONDARY);
    v.widgets.noninteractive.corner_radius = CornerRadius::same(4);

    v.widgets.inactive.bg_fill = BG_SURFACE;
    v.widgets.inactive.weak_bg_fill = BG_SURFACE;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    v.widgets.inactive.corner_radius = CornerRadius::same(4);

    v.widgets.hovered.bg_fill = BG_ELEVATED;
    v.widgets.hovered.weak_bg_fill = BG_ELEVATED;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BORDER_BRIGHT);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.widgets.hovered.corner_radius = CornerRadius::same(4);
    v.widgets.hovered.expansion = 0.0;

    v.widgets.active.bg_fill = Color32::from_rgb(46, 52, 66);
    v.widgets.active.weak_bg_fill = Color32::from_rgb(46, 52, 66);
    v.widgets.active.bg_stroke = Stroke::new(1.0_f32, AMBER);
    v.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.widgets.active.corner_radius = CornerRadius::same(4);
    v.widgets.active.expansion = 0.0;

    v.widgets.open.bg_fill = BG_ELEVATED;
    v.widgets.open.weak_bg_fill = BG_ELEVATED;
    v.widgets.open.bg_stroke = Stroke::new(1.0_f32, AMBER);
    v.widgets.open.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.widgets.open.corner_radius = CornerRadius::same(4);

    style.visuals = v;
    ctx.set_style(style);
}

/// Draw the iconic minimal geometric Prism emblem + crisp wordmark.
pub fn draw_prism_brand(ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(18.0, 18.0), Sense::hover());
        let p = ui.painter_at(rect);
        let c = rect.center();
        let top = Pos2::new(c.x, rect.min.y + 1.0);
        let right = Pos2::new(rect.max.x - 1.5, rect.max.y - 2.0);
        let left = Pos2::new(rect.min.x + 1.5, rect.max.y - 2.0);
        let mid_bot = Pos2::new(c.x, rect.max.y - 2.0);

        // Minimalist geometric prism triangle with subtle light refraction split
        p.add(egui::Shape::convex_polygon(
            vec![top, mid_bot, left],
            Color32::from_rgb(208, 216, 232),
            Stroke::NONE,
        ));
        p.add(egui::Shape::convex_polygon(
            vec![top, right, mid_bot],
            AMBER,
            Stroke::NONE,
        ));
        p.line_segment([top, left], Stroke::new(1.0_f32, Color32::WHITE));
        p.line_segment([top, right], Stroke::new(1.0_f32, AMBER_SOFT));

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.5;
            ui.label(
                egui::RichText::new("PRISM")
                    .strong()
                    .size(13.0)
                    .color(TEXT_PRIMARY),
            );
            ui.label(
                egui::RichText::new("DAW")
                    .size(13.0)
                    .color(TEXT_MUTED),
            );
        });
    });
}

/// Crisp restrained uppercase panel label (subtle typographic hierarchy, no neon bars).
pub fn section_header(ui: &mut egui::Ui, title: &str, dot_accent: Color32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (pip, _) = ui.allocate_exact_size(Vec2::new(5.0, 12.0), Sense::hover());
        ui.painter().circle_filled(pip.center(), 2.3, dot_accent);
        ui.label(
            egui::RichText::new(title)
                .strong()
                .size(10.5)
                .color(TEXT_SECONDARY),
        );
    });
}

/// Crisp vector Transport Play/Pause button (geometric triangle or twin bars).
pub fn transport_play_button(ui: &mut egui::Ui, playing: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(30.0, 24.0), Sense::click());
    let p = ui.painter_at(rect);
    let fill = if playing {
        EMERALD
    } else if resp.hovered() {
        BG_ELEVATED
    } else {
        BG_SURFACE
    };
    let stroke = if playing { EMERALD } else { BORDER_SUBTLE };
    p.rect_filled(rect, 4.0, fill);
    p.rect_stroke(rect, 4.0, Stroke::new(1.0_f32, stroke), egui::StrokeKind::Inside);

    let icon_col = if playing { BG_VOID } else { TEXT_PRIMARY };
    let c = rect.center();
    if playing {
        // Twin pause bars
        p.rect_filled(
            Rect::from_center_size(Pos2::new(c.x - 3.0, c.y), Vec2::new(3.0, 10.0)),
            1.0,
            icon_col,
        );
        p.rect_filled(
            Rect::from_center_size(Pos2::new(c.x + 3.0, c.y), Vec2::new(3.0, 10.0)),
            1.0,
            icon_col,
        );
    } else {
        // Crisp right-pointing Play triangle
        let pts = vec![
            Pos2::new(c.x - 3.5, c.y - 5.2),
            Pos2::new(c.x + 5.2, c.y),
            Pos2::new(c.x - 3.5, c.y + 5.2),
        ];
        p.add(egui::Shape::convex_polygon(pts, icon_col, Stroke::NONE));
    }
    resp.on_hover_text("Play / Pause (Space)")
}

/// Crisp vector Transport Stop button (geometric rounded square).
pub fn transport_stop_button(ui: &mut egui::Ui) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(28.0, 24.0), Sense::click());
    let p = ui.painter_at(rect);
    let fill = if resp.hovered() { BG_ELEVATED } else { BG_SURFACE };
    p.rect_filled(rect, 4.0, fill);
    p.rect_stroke(rect, 4.0, Stroke::new(1.0_f32, BORDER_SUBTLE), egui::StrokeKind::Inside);
    p.rect_filled(
        Rect::from_center_size(rect.center(), Vec2::splat(9.0)),
        1.5,
        if resp.hovered() { TEXT_PRIMARY } else { TEXT_SECONDARY },
    );
    resp.on_hover_text("Stop & rewind to bar 1")
}

/// Crisp vector Loop toggle button (recessed hardware toggle, glows Amber only when active).
pub fn transport_loop_button(ui: &mut egui::Ui, active: &mut bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(28.0, 24.0), Sense::click());
    let p = ui.painter_at(rect);
    let fill = if *active {
        Color32::from_rgba_unmultiplied(AMBER.r(), AMBER.g(), AMBER.b(), 34)
    } else if resp.hovered() {
        BG_ELEVATED
    } else {
        BG_SURFACE
    };
    let stroke = if *active { AMBER } else { BORDER_SUBTLE };
    p.rect_filled(rect, 4.0, fill);
    p.rect_stroke(rect, 4.0, Stroke::new(1.0_f32, stroke), egui::StrokeKind::Inside);

    let col = if *active { AMBER } else { TEXT_SECONDARY };
    let r = Rect::from_center_size(rect.center(), Vec2::new(12.0, 8.0));
    p.rect_stroke(r, 3.0, Stroke::new(1.4_f32, col), egui::StrokeKind::Inside);
    // Tiny directional arrow head on top-right
    let tip = Pos2::new(r.max.x + 1.0, r.min.y + 1.5);
    p.line_segment([Pos2::new(tip.x - 3.5, tip.y - 2.0), tip], Stroke::new(1.3_f32, col));
    p.line_segment([Pos2::new(tip.x - 3.5, tip.y + 2.0), tip], Stroke::new(1.3_f32, col));

    let clicked = resp.on_hover_text("Toggle loop playback").clicked();
    if clicked {
        *active = !*active;
    }
    clicked
}

/// Calm neutral segmented toggle button (for unified View dock & toolbars — zero neon rainbow!).
pub fn segment_toggle(
    ui: &mut egui::Ui,
    label: &str,
    active: &mut bool,
    accent_when_on: Option<Color32>,
    hover_tip: Option<&str>,
) -> bool {
    let accent = accent_when_on.unwrap_or(TEXT_PRIMARY);
    let fill = if *active { BG_ELEVATED } else { Color32::TRANSPARENT };
    let text_col = if *active { accent } else { TEXT_MUTED };
    let stroke = if *active {
        Stroke::new(0.8_f32, BORDER_DEFAULT)
    } else {
        Stroke::NONE
    };
    let btn = egui::Button::new(egui::RichText::new(label).size(11.0).color(text_col))
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(4));
    let mut resp = ui.add(btn);
    if let Some(tip) = hover_tip {
        resp = resp.on_hover_text(tip);
    }
    if resp.clicked() {
        *active = !*active;
        true
    } else {
        false
    }
}

/// Calm inline toggle pill (subtle tinted border when active, matte when off).
pub fn pill_toggle(
    ui: &mut egui::Ui,
    label: &str,
    active: &mut bool,
    accent: Color32,
    hover_tip: Option<&str>,
) -> bool {
    let fill = if *active {
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 28)
    } else {
        BG_SURFACE
    };
    let stroke = if *active {
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 155)
    } else {
        BORDER_SUBTLE
    };
    let text_col = if *active { accent } else { TEXT_MUTED };

    let btn = egui::Button::new(egui::RichText::new(label).size(10.5).strong().color(text_col))
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, stroke))
        .corner_radius(CornerRadius::same(4));
    let mut resp = ui.add(btn);
    if let Some(tip) = hover_tip {
        resp = resp.on_hover_text(tip);
    }
    if resp.clicked() {
        *active = !*active;
        true
    } else {
        false
    }
}

/// Whisper-quiet hardware micro-pad (`M`, `S`, `GUI`, `×`) — calm matte when off, crisp LED when lit.
pub fn led_pad(
    ui: &mut egui::Ui,
    label: &str,
    active: bool,
    on_color: Color32,
    min_size: Vec2,
) -> egui::Response {
    let (fill, stroke, txt) = if active {
        (on_color, on_color, BG_VOID)
    } else {
        (BG_WELL, BORDER_SUBTLE, TEXT_MUTED)
    };
    ui.add(
        egui::Button::new(egui::RichText::new(label).size(9.5).strong().color(txt))
            .min_size(min_size)
            .fill(fill)
            .stroke(Stroke::new(0.8_f32, stroke))
            .corner_radius(CornerRadius::same(3)),
    )
}

/// Ultra-clean hairline studio slider (Ableton 12 / Linear aesthetic — thin 4px track + crisp thumb).
pub fn studio_hslider(
    ui: &mut egui::Ui,
    val: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    default_val: f32,
    accent: Color32,
    width: f32,
) -> egui::Response {
    let min = *range.start();
    let max = *range.end();
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(width, 14.0), Sense::click_and_drag());

    if resp.double_clicked() {
        *val = default_val.clamp(min, max);
        resp.mark_changed();
    } else if (resp.dragged() || resp.clicked())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let t = ((pos.x - (rect.min.x + 2.0)) / (rect.width() - 4.0).max(1.0)).clamp(0.0, 1.0);
        let next = min + t * (max - min);
        if (next - *val).abs() > 1e-5 {
            *val = next;
            resp.mark_changed();
        }
    }

    let norm = ((*val - min) / (max - min).max(1e-6)).clamp(0.0, 1.0);
    let p = ui.painter_at(rect);

    let track = Rect::from_min_max(
        Pos2::new(rect.min.x, rect.center().y - 2.0),
        Pos2::new(rect.max.x, rect.center().y + 2.0),
    );
    p.rect_filled(track, 2.0, BG_VOID);

    let fill_x = track.min.x + norm * track.width();
    if fill_x > track.min.x + 1.0 {
        p.rect_filled(
            Rect::from_min_max(track.min, Pos2::new(fill_x, track.max.y)),
            2.0,
            accent,
        );
    }

    let thumb_x = fill_x.clamp(rect.min.x + 2.5, rect.max.x - 2.5);
    let thumb_col = if resp.hovered() || resp.dragged() {
        Color32::WHITE
    } else {
        Color32::from_rgb(206, 212, 224)
    };
    p.rect_filled(
        Rect::from_center_size(Pos2::new(thumb_x, rect.center().y), Vec2::new(4.5, 11.0)),
        1.5,
        thumb_col,
    );

    resp
}

/// Compact hardware rotary pan dial (centered bipolar arc — drag vertically, double-click to center!).
pub fn micro_pan_knob(ui: &mut egui::Ui, pan: &mut f32, diameter: f32) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::splat(diameter), Sense::click_and_drag());

    if resp.double_clicked() {
        *pan = 0.0;
        resp.mark_changed();
    } else if resp.dragged() {
        let delta = -resp.drag_delta().y * 0.012 + resp.drag_delta().x * 0.008;
        let next = (*pan + delta).clamp(-1.0, 1.0);
        if (next - *pan).abs() > 1e-4 {
            *pan = next;
            resp.mark_changed();
        }
    }

    let p = ui.painter_at(rect.expand(2.0));
    let c = rect.center();
    let r = diameter * 0.44;
    let top_ang = -0.5 * PI; // 12 o'clock = Center
    let max_sweep = 0.72 * PI;
    let cur_ang = top_ang + (*pan) * max_sweep;

    // Outer recessed ring
    p.circle_filled(c, r + 1.5, BG_VOID);
    p.circle_filled(
        c,
        r - 0.5,
        if resp.hovered() || resp.dragged() {
            Color32::from_rgb(56, 62, 76)
        } else {
            Color32::from_rgb(42, 47, 58)
        },
    );
    p.circle_stroke(c, r - 0.5, Stroke::new(0.8_f32, BORDER_DEFAULT));

    // Bipolar accent arc from 12 o'clock toward current pan
    if pan.abs() > 0.02 {
        let segs = 10;
        for i in 0..segs {
            let a0 = top_ang + (cur_ang - top_ang) * (i as f32 / segs as f32);
            let a1 = top_ang + (cur_ang - top_ang) * ((i + 1) as f32 / segs as f32);
            let r_arc = r + 1.5;
            p.line_segment(
                [
                    Pos2::new(c.x + a0.cos() * r_arc, c.y + a0.sin() * r_arc),
                    Pos2::new(c.x + a1.cos() * r_arc, c.y + a1.sin() * r_arc),
                ],
                Stroke::new(1.8_f32, AMBER),
            );
        }
    }

    // Precision pointer notch
    p.line_segment(
        [
            Pos2::new(c.x + cur_ang.cos() * (r * 0.2), c.y + cur_ang.sin() * (r * 0.2)),
            Pos2::new(c.x + cur_ang.cos() * (r - 2.0), c.y + cur_ang.sin() * (r - 2.0)),
        ],
        Stroke::new(1.6_f32, TEXT_PRIMARY),
    );

    let pan_txt = if pan.abs() < 0.02 {
        "Center".into()
    } else if *pan < 0.0 {
        format!("L{:.0}", -*pan * 100.0)
    } else {
        format!("R{:.0}", *pan * 100.0)
    };
    resp.on_hover_text(format!("Pan: {pan_txt} (drag, double-click to center)"))
}

/// Precision SSL-style machined hardware console fader (double-click to reset).
pub fn studio_fader(
    ui: &mut egui::Ui,
    val: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    default_val: f32,
    accent: Color32,
    height: f32,
) -> egui::Response {
    let min = *range.start();
    let max = *range.end();
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(28.0, height), Sense::click_and_drag());

    if resp.double_clicked() {
        *val = default_val.clamp(min, max);
        resp.mark_changed();
    } else if (resp.dragged() || resp.clicked())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let usable = (rect.height() - 14.0).max(1.0);
        let t = (1.0 - (pos.y - (rect.min.y + 7.0)) / usable).clamp(0.0, 1.0);
        let next = min + t * (max - min);
        if (next - *val).abs() > 1e-5 {
            *val = next;
            resp.mark_changed();
        }
    }

    let norm = ((*val - min) / (max - min).max(1e-6)).clamp(0.0, 1.0);
    let p = ui.painter_at(rect);
    let cx = rect.center().x;

    // Fine calibrated dB tick ladder
    for step in 0..=8 {
        let y = rect.min.y + 7.0 + (step as f32 / 8.0) * (rect.height() - 14.0);
        let major = step == 0 || step == 2 || step == 5 || step == 8;
        let len = if major { 5.5 } else { 3.0 };
        let col = if major { BORDER_DEFAULT } else { BORDER_HAIRLINE };
        p.line_segment([Pos2::new(cx - 5.0 - len, y), Pos2::new(cx - 5.0, y)], Stroke::new(1.0_f32, col));
        p.line_segment([Pos2::new(cx + 5.0, y), Pos2::new(cx + 5.0 + len, y)], Stroke::new(1.0_f32, col));
    }

    // Recessed matte fader slot
    let rail = Rect::from_min_max(
        Pos2::new(cx - 2.0, rect.min.y + 5.0),
        Pos2::new(cx + 2.0, rect.max.y - 5.0),
    );
    p.rect_filled(rail, 2.0, BG_VOID);

    // Subtle colored level fill inside the slot
    let thumb_y = (rect.max.y - 7.0) - norm * (rect.height() - 14.0);
    p.rect_filled(
        Rect::from_min_max(Pos2::new(cx - 1.2, thumb_y), Pos2::new(cx + 1.2, rail.max.y)),
        1.0,
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 140),
    );

    // Machined brushed-graphite fader cap with bright indicator hairline
    let cap = Rect::from_center_size(Pos2::new(cx, thumb_y), Vec2::new(22.0, 12.0));
    let cap_col = if resp.hovered() || resp.dragged() {
        Color32::from_rgb(98, 106, 122)
    } else {
        Color32::from_rgb(70, 76, 90)
    };
    p.rect_filled(cap, 2.0, cap_col);
    // Subtle machined top highlight & bottom shade
    p.line_segment(
        [Pos2::new(cap.min.x + 1.5, cap.min.y + 1.0), Pos2::new(cap.max.x - 1.5, cap.min.y + 1.0)],
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 65)),
    );
    p.line_segment(
        [Pos2::new(cap.min.x + 2.5, thumb_y), Pos2::new(cap.max.x - 2.5, thumb_y)],
        Stroke::new(1.5_f32, TEXT_PRIMARY),
    );
    p.rect_stroke(cap, 2.0, Stroke::new(0.8_f32, BG_VOID), egui::StrokeKind::Inside);

    resp
}

/// Studio-calibrated Segmented LED Stereo VU Meter.
/// Unlit segments stay calm neutral graphite (`LED_OFF`) so ONLY live audio signal lights up!
pub fn segmented_vu_meter(
    ui: &mut egui::Ui,
    peak_l: f32,
    peak_r: f32,
    size: Vec2,
    horizontal: bool,
) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 3.0, BG_VOID);
    p.rect_stroke(rect, 3.0, Stroke::new(0.8_f32, BORDER_HAIRLINE), egui::StrokeKind::Inside);

    let segs = if horizontal { 14usize } else { 18usize };
    let inner = rect.shrink(2.0);
    let l_clamped = peak_l.clamp(0.0, 1.0);
    let r_clamped = peak_r.clamp(0.0, 1.0);

    let seg_color = |frac: f32, lit: bool| -> Color32 {
        if !lit {
            return LED_OFF;
        }
        if frac > 0.88 {
            ROSE
        } else if frac > 0.70 {
            GOLD
        } else {
            EMERALD
        }
    };

    if horizontal {
        let ch_h = (inner.height() - 2.0) * 0.5;
        let seg_w = inner.width() / segs as f32;
        for i in 0..segs {
            let frac = (i as f32 + 0.5) / segs as f32;
            let x0 = inner.min.x + i as f32 * seg_w + 0.6;
            let x1 = (x0 + seg_w - 1.4).max(x0 + 1.0);
            p.rect_filled(
                Rect::from_min_max(Pos2::new(x0, inner.min.y), Pos2::new(x1, inner.min.y + ch_h)),
                0.8,
                seg_color(frac, l_clamped >= frac - 0.04 && l_clamped > 0.005),
            );
            p.rect_filled(
                Rect::from_min_max(
                    Pos2::new(x0, inner.max.y - ch_h),
                    Pos2::new(x1, inner.max.y),
                ),
                0.8,
                seg_color(frac, r_clamped >= frac - 0.04 && r_clamped > 0.005),
            );
        }
    } else {
        let ch_w = (inner.width() - 2.0) * 0.5;
        let seg_h = inner.height() / segs as f32;
        for i in 0..segs {
            let frac = (i as f32 + 0.5) / segs as f32;
            let y1 = inner.max.y - i as f32 * seg_h - 0.5;
            let y0 = (y1 - seg_h + 1.3).min(y1 - 1.0);
            p.rect_filled(
                Rect::from_min_max(Pos2::new(inner.min.x, y0), Pos2::new(inner.min.x + ch_w, y1)),
                0.8,
                seg_color(frac, l_clamped >= frac - 0.04 && l_clamped > 0.005),
            );
            p.rect_filled(
                Rect::from_min_max(Pos2::new(inner.max.x - ch_w, y0), Pos2::new(inner.max.x, y1)),
                0.8,
                seg_color(frac, r_clamped >= frac - 0.04 && r_clamped > 0.005),
            );
        }
    }
}
