use egui::{self, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Vec2};

// --- PRISM OBSIDIAN STUDIO PALETTE ---
pub const BG_VOID: Color32 = Color32::from_rgb(13, 15, 21);
pub const BG_BASE: Color32 = Color32::from_rgb(18, 21, 29);
pub const BG_PANEL: Color32 = Color32::from_rgb(23, 27, 37);
pub const BG_SURFACE: Color32 = Color32::from_rgb(30, 35, 48);
pub const BG_ELEVATED: Color32 = Color32::from_rgb(39, 46, 63);
pub const BG_WELL: Color32 = Color32::from_rgb(15, 18, 25);

pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(38, 44, 60);
pub const BORDER_DEFAULT: Color32 = Color32::from_rgb(52, 60, 80);
pub const BORDER_BRIGHT: Color32 = Color32::from_rgb(78, 90, 118);

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(236, 240, 248);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(168, 178, 198);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(112, 122, 144);

pub const AMBER: Color32 = Color32::from_rgb(255, 156, 66);
pub const AMBER_SOFT: Color32 = Color32::from_rgb(255, 192, 122);
pub const CYAN: Color32 = Color32::from_rgb(76, 201, 240);
pub const EMERALD: Color32 = Color32::from_rgb(58, 224, 155);
pub const ROSE: Color32 = Color32::from_rgb(238, 86, 104);
pub const GOLD: Color32 = Color32::from_rgb(245, 196, 67);
pub const VIOLET: Color32 = Color32::from_rgb(182, 138, 255);

/// Apply the unified Prism Obsidian Studio theme globally to the `egui::Context`.
pub fn apply_studio_theme(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(6.0, 5.0);
    style.spacing.button_padding = Vec2::new(8.0, 3.5);
    style.spacing.window_margin = egui::Margin::same(10);
    style.spacing.scroll.bar_width = 7.0;
    style.spacing.scroll.bar_inner_margin = 2.0;

    let mut v = egui::Visuals::dark();
    v.dark_mode = true;
    v.panel_fill = BG_PANEL;
    v.window_fill = BG_SURFACE;
    v.extreme_bg_color = BG_WELL;
    v.faint_bg_color = BG_BASE;
    v.code_bg_color = BG_WELL;
    v.override_text_color = Some(TEXT_PRIMARY);
    v.hyperlink_color = CYAN;

    v.window_corner_radius = CornerRadius::same(8);
    v.window_stroke = Stroke::new(1.2_f32, BORDER_BRIGHT);
    v.window_shadow = egui::Shadow::NONE;
    v.popup_shadow = egui::Shadow::NONE;

    v.selection.bg_fill = Color32::from_rgba_unmultiplied(255, 156, 66, 68);
    v.selection.stroke = Stroke::new(1.0_f32, AMBER);

    v.widgets.noninteractive.bg_fill = BG_PANEL;
    v.widgets.noninteractive.weak_bg_fill = BG_BASE;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_SECONDARY);
    v.widgets.noninteractive.corner_radius = CornerRadius::same(5);

    v.widgets.inactive.bg_fill = BG_SURFACE;
    v.widgets.inactive.weak_bg_fill = BG_SURFACE;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_DEFAULT);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    v.widgets.inactive.corner_radius = CornerRadius::same(5);

    v.widgets.hovered.bg_fill = BG_ELEVATED;
    v.widgets.hovered.weak_bg_fill = BG_ELEVATED;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BORDER_BRIGHT);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.widgets.hovered.corner_radius = CornerRadius::same(5);
    v.widgets.hovered.expansion = 0.0;

    v.widgets.active.bg_fill = Color32::from_rgb(52, 62, 86);
    v.widgets.active.weak_bg_fill = Color32::from_rgb(52, 62, 86);
    v.widgets.active.bg_stroke = Stroke::new(1.2_f32, AMBER);
    v.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.widgets.active.corner_radius = CornerRadius::same(5);
    v.widgets.active.expansion = 0.0;

    v.widgets.open.bg_fill = BG_ELEVATED;
    v.widgets.open.weak_bg_fill = BG_ELEVATED;
    v.widgets.open.bg_stroke = Stroke::new(1.0_f32, AMBER);
    v.widgets.open.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.widgets.open.corner_radius = CornerRadius::same(5);

    style.visuals = v;
    ctx.set_style(style);
}

/// Draw the crisp vector Prismatic diamond emblem + `PRISMDAW` brand mark.
pub fn draw_prism_brand(ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(20.0, 20.0), Sense::hover());
        let p = ui.painter_at(rect);
        let c = rect.center();
        let top = Pos2::new(c.x, rect.min.y + 1.5);
        let right = Pos2::new(rect.max.x - 1.5, c.y + 1.0);
        let bottom = Pos2::new(c.x, rect.max.y - 1.5);
        let left = Pos2::new(rect.min.x + 1.5, c.y + 1.0);
        // Left cyan facet, right amber facet, crisp prism highlight
        p.add(egui::Shape::convex_polygon(
            vec![top, c, bottom, left],
            Color32::from_rgb(64, 186, 232),
            Stroke::NONE,
        ));
        p.add(egui::Shape::convex_polygon(
            vec![top, right, bottom, c],
            AMBER,
            Stroke::NONE,
        ));
        p.add(egui::Shape::convex_polygon(
            vec![top, Pos2::new(c.x + 3.5, c.y - 1.0), c, Pos2::new(c.x - 3.5, c.y - 1.0)],
            Color32::from_rgba_unmultiplied(255, 255, 255, 110),
            Stroke::NONE,
        ));
        p.line_segment([top, right], Stroke::new(1.0_f32, Color32::from_rgb(255, 214, 165)));
        p.line_segment([top, left], Stroke::new(1.0_f32, Color32::from_rgb(175, 238, 255)));

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.label(
                egui::RichText::new("PRISM")
                    .strong()
                    .size(14.5)
                    .color(TEXT_PRIMARY),
            );
            ui.label(egui::RichText::new("DAW").strong().size(14.5).color(AMBER));
        });
    });
}

/// Crisp section title with an accent indicator bar.
pub fn section_header(ui: &mut egui::Ui, title: &str, accent: Color32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let (pip, _) = ui.allocate_exact_size(Vec2::new(3.0, 12.0), Sense::hover());
        ui.painter().rect_filled(pip, 1.5, accent);
        ui.label(
            egui::RichText::new(title)
                .strong()
                .size(11.5)
                .color(TEXT_PRIMARY),
        );
    });
}

/// Illuminated studio toggle pill (replaces plain checkboxes in toolbars!).
pub fn pill_toggle(
    ui: &mut egui::Ui,
    label: &str,
    active: &mut bool,
    accent: Color32,
    hover_tip: Option<&str>,
) -> bool {
    let fill = if *active {
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 44)
    } else {
        BG_SURFACE
    };
    let stroke = if *active { accent } else { BORDER_DEFAULT };
    let text_col = if *active { accent } else { TEXT_SECONDARY };

    let btn = egui::Button::new(egui::RichText::new(label).size(11.0).strong().color(text_col))
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, stroke))
        .corner_radius(CornerRadius::same(10));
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

/// Tactile LED hardware pad button (`M`, `S`, `GUI`, `×`).
pub fn led_pad(
    ui: &mut egui::Ui,
    label: &str,
    active: bool,
    on_color: Color32,
    min_size: Vec2,
) -> egui::Response {
    let (fill, stroke, txt) = if active {
        (
            on_color,
            Color32::from_rgba_unmultiplied(255, 255, 255, 160),
            Color32::from_rgb(14, 16, 22),
        )
    } else {
        (
            Color32::from_rgb(35, 40, 54),
            BORDER_DEFAULT,
            TEXT_SECONDARY,
        )
    };
    ui.add(
        egui::Button::new(egui::RichText::new(label).size(10.0).strong().color(txt))
            .min_size(min_size)
            .fill(fill)
            .stroke(Stroke::new(1.0_f32, stroke))
            .corner_radius(CornerRadius::same(4)),
    )
}

/// Sleek filled-bar horizontal studio slider (double-click to reset).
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

    // Recessed track
    let track = Rect::from_min_max(
        Pos2::new(rect.min.x, rect.center().y - 3.0),
        Pos2::new(rect.max.x, rect.center().y + 3.0),
    );
    p.rect_filled(track, 3.0, BG_WELL);
    p.rect_stroke(track, 3.0, Stroke::new(0.8_f32, BORDER_SUBTLE), egui::StrokeKind::Inside);

    // Illuminated value fill
    let fill_x = track.min.x + norm * track.width();
    if fill_x > track.min.x + 1.0 {
        p.rect_filled(
            Rect::from_min_max(track.min, Pos2::new(fill_x, track.max.y)),
            3.0,
            accent,
        );
    }

    // Crisp thumb handle
    let thumb = Rect::from_center_size(
        Pos2::new(fill_x.clamp(rect.min.x + 3.0, rect.max.x - 3.0), rect.center().y),
        Vec2::new(6.0, 12.0),
    );
    p.rect_filled(
        thumb,
        2.0,
        if resp.hovered() || resp.dragged() {
            Color32::WHITE
        } else {
            Color32::from_rgb(214, 220, 232)
        },
    );

    resp
}

/// Sculpted hardware console vertical fader (double-click to reset).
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

    // dB scale ticks along both sides
    for step in 0..=6 {
        let y = rect.min.y + 7.0 + (step as f32 / 6.0) * (rect.height() - 14.0);
        let major = step == 0 || step == 2 || step == 6;
        let len = if major { 6.0 } else { 3.5 };
        let col = if major { BORDER_BRIGHT } else { BORDER_SUBTLE };
        p.line_segment([Pos2::new(cx - 5.5 - len, y), Pos2::new(cx - 5.5, y)], Stroke::new(1.0_f32, col));
        p.line_segment([Pos2::new(cx + 5.5, y), Pos2::new(cx + 5.5 + len, y)], Stroke::new(1.0_f32, col));
    }

    // Recessed fader trough
    let rail = Rect::from_min_max(
        Pos2::new(cx - 2.5, rect.min.y + 5.0),
        Pos2::new(cx + 2.5, rect.max.y - 5.0),
    );
    p.rect_filled(rail, 2.0, BG_VOID);

    // Subtle colored level glow below cap
    let thumb_y = (rect.max.y - 7.0) - norm * (rect.height() - 14.0);
    p.rect_filled(
        Rect::from_min_max(Pos2::new(cx - 1.5, thumb_y), Pos2::new(cx + 1.5, rail.max.y)),
        1.0,
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 165),
    );

    // Sculpted metallic fader cap
    let cap = Rect::from_center_size(Pos2::new(cx, thumb_y), Vec2::new(22.0, 11.0));
    let cap_col = if resp.hovered() || resp.dragged() {
        Color32::from_rgb(138, 148, 170)
    } else {
        Color32::from_rgb(98, 106, 126)
    };
    p.rect_filled(cap, 2.5, cap_col);
    // Top specular bevel
    p.line_segment(
        [Pos2::new(cap.min.x + 2.0, cap.min.y + 1.5), Pos2::new(cap.max.x - 2.0, cap.min.y + 1.5)],
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 90)),
    );
    // Center grip hairline
    p.line_segment(
        [Pos2::new(cap.min.x + 3.0, thumb_y), Pos2::new(cap.max.x - 3.0, thumb_y)],
        Stroke::new(1.4_f32, BG_VOID),
    );
    p.rect_stroke(cap, 2.5, Stroke::new(0.8_f32, BG_VOID), egui::StrokeKind::Inside);

    resp
}

/// Segmented LED stereo VU meter (vertical for Mixer strips, horizontal for top Transport LCD).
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
    p.rect_stroke(rect, 3.0, Stroke::new(0.8_f32, BORDER_SUBTLE), egui::StrokeKind::Inside);

    let segs = if horizontal { 14usize } else { 16usize };
    let inner = rect.shrink(2.0);
    let l_clamped = peak_l.clamp(0.0, 1.0);
    let r_clamped = peak_r.clamp(0.0, 1.0);

    let seg_color = |frac: f32, lit: bool| -> Color32 {
        let base = if frac > 0.88 {
            ROSE
        } else if frac > 0.68 {
            GOLD
        } else {
            EMERALD
        };
        if lit {
            base
        } else {
            Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 26)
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
                1.0,
                seg_color(frac, l_clamped >= frac - 0.04 && l_clamped > 0.005),
            );
            p.rect_filled(
                Rect::from_min_max(
                    Pos2::new(x0, inner.max.y - ch_h),
                    Pos2::new(x1, inner.max.y),
                ),
                1.0,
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
                1.0,
                seg_color(frac, l_clamped >= frac - 0.04 && l_clamped > 0.005),
            );
            p.rect_filled(
                Rect::from_min_max(Pos2::new(inner.max.x - ch_w, y0), Pos2::new(inner.max.x, y1)),
                1.0,
                seg_color(frac, r_clamped >= frac - 0.04 && r_clamped > 0.005),
            );
        }
    }
}
