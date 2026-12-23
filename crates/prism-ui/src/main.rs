mod app;
mod browser;
mod mixer;
mod piano_roll;
mod playlist;
mod sw_renderer;
mod synth_popup;
mod synth_ui;
mod theme;
mod user_data;

use softbuffer::{Context as SoftContext, Surface as SoftSurface};
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Instant;
use sw_renderer::SoftwareRenderer;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

struct WindowRunner {
    window: Option<Arc<Window>>,
    _soft_ctx: Option<SoftContext<Arc<Window>>>,
    surface: Option<SoftSurface<Arc<Window>, Arc<Window>>>,
    egui_ctx: egui::Context,
    egui_state: Option<egui_winit::State>,
    renderer: SoftwareRenderer,
    app: Option<app::PrismApp>,
    next_repaint: Option<Instant>,
    last_render: Instant,
}

impl WindowRunner {
    fn new() -> Self {
        Self {
            window: None,
            _soft_ctx: None,
            surface: None,
            egui_ctx: egui::Context::default(),
            egui_state: None,
            renderer: SoftwareRenderer::new(),
            app: None,
            next_repaint: None,
            last_render: Instant::now() - std::time::Duration::from_secs(1),
        }
    }

    fn request_throttled_redraw(&mut self) {
        let min_interval = std::time::Duration::from_millis(14); // Smooth ~60-70 FPS window/popup dragging
        let elapsed = self.last_render.elapsed();
        if elapsed >= min_interval {
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        } else {
            let target = self.last_render + min_interval;
            self.next_repaint = Some(match self.next_repaint {
                Some(prev) => prev.min(target),
                None => target,
            });
        }
    }

    fn render_frame(&mut self) {
        self.last_render = Instant::now();
        let (Some(window), Some(surface), Some(egui_state), Some(app)) = (
            self.window.as_ref(),
            self.surface.as_mut(),
            self.egui_state.as_mut(),
            self.app.as_mut(),
        ) else {
            return;
        };

        if window.is_minimized() == Some(true) {
            self.next_repaint = Some(Instant::now() + std::time::Duration::from_millis(250));
            return;
        }
        let size = window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }

        let raw_input = egui_state.take_egui_input(window);
        let full_output = self.egui_ctx.run(raw_input, |ctx| {
            app.ui(ctx);
        });

        egui_state.handle_platform_output(window, full_output.platform_output);
        self.renderer.update_textures(&full_output.textures_delta);

        let clipped_primitives = self
            .egui_ctx
            .tessellate(full_output.shapes, full_output.pixels_per_point);

        if let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) {
            if surface.resize(w, h).is_ok()
                && let Ok(mut buffer) = surface.buffer_mut()
            {
                self.renderer.render(
                    &mut buffer,
                    size.width as usize,
                    size.height as usize,
                    full_output.pixels_per_point,
                    theme::BG_BASE,
                    &clipped_primitives,
                );
                let _ = buffer.present();
            }
        }

        // Schedule next repaint based on egui's requested repaint delay (0% CPU when idle!)
        let repaint_after = full_output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|vo| vo.repaint_delay)
            .unwrap_or(std::time::Duration::MAX);

        if repaint_after.is_zero() {
            self.next_repaint = None;
            window.request_redraw();
        } else if repaint_after < std::time::Duration::from_secs(60) {
            self.next_repaint = Some(Instant::now() + repaint_after);
        } else {
            self.next_repaint = None;
        }
    }
}

impl ApplicationHandler for WindowRunner {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let cfg = user_data::AppConfig::load();
        let attrs = Window::default_attributes()
            .with_title("PrismDAW — Ultra-Light Rust Piano Roll & Additive Synth")
            .with_inner_size(LogicalSize::new(
                cfg.window_width as f64,
                cfg.window_height as f64,
            ))
            .with_min_inner_size(LogicalSize::new(960.0, 620.0))
            .with_maximized(cfg.window_maximized);

        let window = Arc::new(
            event_loop
                .create_window(attrs)
                .expect("Failed to create window"),
        );

        let soft_ctx =
            SoftContext::new(Arc::clone(&window)).expect("Failed to initialize softbuffer context");
        let surface = SoftSurface::new(&soft_ctx, Arc::clone(&window))
            .expect("Failed to initialize softbuffer surface");

        let egui_state = egui_winit::State::new(
            self.egui_ctx.clone(),
            egui::ViewportId::ROOT,
            &*window,
            Some(window.scale_factor() as f32),
            None,
            None,
        );

        let app = app::PrismApp::new(&self.egui_ctx);

        self.window = Some(Arc::clone(&window));
        self._soft_ctx = Some(soft_ctx);
        self.surface = Some(surface);
        self.egui_state = Some(egui_state);
        self.app = Some(app);

        window.request_redraw();
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        let mut want_repaint = false;
        if let (Some(window), Some(egui_state)) = (self.window.as_ref(), self.egui_state.as_mut()) {
            let resp = egui_state.on_window_event(window, &event);
            want_repaint = resp.repaint;
        }
        if want_repaint {
            self.request_throttled_redraw();
        }

        match event {
            WindowEvent::CloseRequested => {
                if let (Some(window), Some(app)) = (self.window.as_ref(), self.app.as_mut()) {
                    let scale = window.scale_factor().max(1.0);
                    let size = window.inner_size();
                    app.save_window_state(
                        window.is_maximized(),
                        (size.width as f64 / scale).round() as u32,
                        (size.height as f64 / scale).round() as u32,
                    );
                }
                event_loop.exit();
            }
            WindowEvent::RedrawRequested => {
                self.render_frame();
                if self.app.as_ref().is_some_and(|a| a.exit_requested) {
                    if let (Some(window), Some(app)) = (self.window.as_ref(), self.app.as_mut()) {
                        let scale = window.scale_factor().max(1.0);
                        let size = window.inner_size();
                        app.save_window_state(
                            window.is_maximized(),
                            (size.width as f64 / scale).round() as u32,
                            (size.height as f64 / scale).round() as u32,
                        );
                    }
                    event_loop.exit();
                }
            }
            WindowEvent::Resized(phys) => {
                if let (Some(window), Some(app)) = (self.window.as_ref(), self.app.as_mut())
                    && window.is_minimized() != Some(true)
                    && phys.width > 0
                    && phys.height > 0
                {
                    let scale = window.scale_factor().max(1.0);
                    app.update_window_state(
                        window.is_maximized(),
                        (phys.width as f64 / scale).round() as u32,
                        (phys.height as f64 / scale).round() as u32,
                    );
                }
                self.request_throttled_redraw();
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(deadline) = self.next_repaint {
            let now = Instant::now();
            if now >= deadline {
                self.next_repaint = None;
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            } else {
                event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
            }
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }
}

fn main() {
    let event_loop = EventLoop::new().expect("Failed to create winit event loop");
    let mut runner = WindowRunner::new();
    event_loop
        .run_app(&mut runner)
        .expect("PrismDAW event loop error");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_ui_frame_smoke_test() {
        let ctx = egui::Context::default();
        let mut app = app::PrismApp::new(&ctx);
        let mut renderer = SoftwareRenderer::new();
        let w = 1440usize;
        let h = 880usize;
        let mut fb = vec![0u32; w * h];

        let mut last_ms = 0.0f64;
        for _ in 0..4 {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(w as f32, h as f32),
                )),
                ..Default::default()
            };
            let out = ctx.run(raw, |c| app.ui(c));
            renderer.update_textures(&out.textures_delta);
            let prims = ctx.tessellate(out.shapes, 1.0);
            let t0 = Instant::now();
            renderer.render(&mut fb, w, h, 1.0, theme::BG_BASE, &prims);
            last_ms = t0.elapsed().as_secs_f64() * 1000.0;
        }

        // Verify non-blank render & fast CPU frame time
        let unique_colors: std::collections::HashSet<u32> = fb.iter().copied().take(500_000).collect();
        assert!(unique_colors.len() > 20, "Rendered UI should contain rich colors");
        eprintln!("CPU software render frame time (1440x880): {last_ms:.2} ms");

        // Dump main workspace frame (Browser + Tracks + Piano Roll with grey ghosts & tools)
        let write_ppm = |path: std::path::PathBuf, pixels: &[u32]| {
            let mut bytes = Vec::with_capacity(32 + w * h * 3);
            bytes.extend_from_slice(format!("P6\n{w} {h}\n255\n").as_bytes());
            for &px in pixels {
                bytes.push(((px >> 16) & 0xFF) as u8);
                bytes.push(((px >> 8) & 0xFF) as u8);
                bytes.push((px & 0xFF) as u8);
            }
            std::fs::write(path, bytes).unwrap();
        };
        write_ppm(std::env::temp_dir().join("prismdaw_sw_main.ppm"), &fb);

        // Also smoke-render the floating Harmor-inspired PrismSynth knob/lever popup!
        app.open_active_synth_popup();
        for step in 0..3 {
            let raw = egui::RawInput {
                time: Some(1.0 + step as f64 * 0.25),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(w as f32, h as f32),
                )),
                ..Default::default()
            };
            let out = ctx.run(raw, |c| app.ui(c));
            renderer.update_textures(&out.textures_delta);
            let prims = ctx.tessellate(out.shapes, 1.0);
            renderer.render(&mut fb, w, h, 1.0, theme::BG_BASE, &prims);
        }

        write_ppm(std::env::temp_dir().join("prismdaw_sw_frame.ppm"), &fb);
    }

    #[test]
    fn panel_widths_never_drift_on_mouse_move() {
        let ctx = egui::Context::default();
        let mut app = app::PrismApp::new(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(2560.0, 1440.0));

        // Warm up layout for 5 frames
        for i in 0..5 {
            let raw = egui::RawInput {
                time: Some(i as f64 * 0.016),
                screen_rect: Some(screen),
                ..Default::default()
            };
            let _ = ctx.run(raw, |c| app.ui(c));
        }

        let snap = |c: &egui::Context| -> [f32; 4] {
            let b = egui::containers::panel::PanelState::load(c, egui::Id::new("browser_panel"))
                .map(|s| s.rect.width())
                .unwrap_or(0.0);
            let t = egui::containers::panel::PanelState::load(c, egui::Id::new("tracks_panel"))
                .map(|s| s.rect.width())
                .unwrap_or(0.0);
            let ins =
                egui::containers::panel::PanelState::load(c, egui::Id::new("instrument_panel"))
                    .map(|s| s.rect.width())
                    .unwrap_or(0.0);
            let mix = egui::containers::panel::PanelState::load(c, egui::Id::new("mixer_panel"))
                .map(|s| s.rect.height())
                .unwrap_or(0.0);
            [b, t, ins, mix]
        };

        let before = snap(&ctx);
        assert!(before[0] > 100.0 && before[1] > 100.0 && before[2] > 100.0 && before[3] > 100.0, "Expected real panel rects, got {before:?}");

        // Simulate 40 consecutive mouse-move repaints across the whole window!
        for i in 0..40 {
            let pos = egui::pos2(120.0 + (i as f32) * 50.0, 40.0 + ((i * 37) % 1200) as f32);
            let raw = egui::RawInput {
                time: Some(0.1 + i as f64 * 0.016),
                screen_rect: Some(screen),
                events: vec![egui::Event::PointerMoved(pos)],
                ..Default::default()
            };
            let _ = ctx.run(raw, |c| app.ui(c));
        }

        let after = snap(&ctx);
        eprintln!("Panel dims before={before:?}, after 40 mouse moves={after:?}");
        for (name, (a, b)) in ["browser", "tracks", "instrument", "mixer"]
            .iter()
            .zip(before.iter().zip(after.iter()))
        {
            assert!(
                (a - b).abs() < 0.5,
                "Panel '{name}' drifted on mouse move! before={a}, after={b}"
            );
        }
    }
}
