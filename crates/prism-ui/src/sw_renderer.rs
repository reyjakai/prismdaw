use egui::{
    ClippedPrimitive, Color32, ImageData, TextureId, TexturesDelta,
    epaint::{Mesh, Primitive, Vertex},
};
use std::collections::HashMap;

struct SwTexture {
    width: usize,
    height: usize,
    /// Premultiplied sRGBA pixels (`Color32`)
    pixels: Vec<Color32>,
}

impl SwTexture {
    #[inline(always)]
    fn sample_nearest(&self, u: f32, v: f32) -> Color32 {
        if self.width == 0 || self.height == 0 {
            return Color32::WHITE;
        }
        let x = ((u * self.width as f32).floor() as isize).clamp(0, self.width as isize - 1) as usize;
        let y = ((v * self.height as f32).floor() as isize).clamp(0, self.height as isize - 1) as usize;
        self.pixels[y * self.width + x]
    }
}

/// Ultra-lightweight pure-CPU software rasterizer for `egui` meshes.
/// Renders directly into a `softbuffer` `0x00RRGGBB` pixel slice with ZERO GPU/OpenGL driver overhead!
pub struct SoftwareRenderer {
    textures: HashMap<TextureId, SwTexture>,
}

impl SoftwareRenderer {
    pub fn new() -> Self {
        Self {
            textures: HashMap::new(),
        }
    }

    pub fn update_textures(&mut self, delta: &TexturesDelta) {
        for (id, image_delta) in &delta.set {
            let (w, h, pixels): (usize, usize, Vec<Color32>) = match &image_delta.image {
                ImageData::Color(color_img) => {
                    (color_img.size[0], color_img.size[1], color_img.pixels.clone())
                }
                ImageData::Font(font_img) => (
                    font_img.size[0],
                    font_img.size[1],
                    font_img.srgba_pixels(None).collect(),
                ),
            };

            if let Some(pos) = image_delta.pos {
                // Sub-region update
                if let Some(tex) = self.textures.get_mut(id) {
                    for y in 0..h {
                        let dst_y = pos[1] + y;
                        if dst_y >= tex.height {
                            continue;
                        }
                        let src_row = &pixels[y * w..(y + 1) * w];
                        let dst_start = dst_y * tex.width + pos[0];
                        let copy_w = w.min(tex.width.saturating_sub(pos[0]));
                        tex.pixels[dst_start..dst_start + copy_w]
                            .copy_from_slice(&src_row[..copy_w]);
                    }
                }
            } else {
                // Full texture upload
                self.textures.insert(
                    *id,
                    SwTexture {
                        width: w,
                        height: h,
                        pixels,
                    },
                );
            }
        }
        for id in &delta.free {
            self.textures.remove(id);
        }
    }

    /// Clear `fb` (`0x00RRGGBB`) and rasterize all `egui` clipped primitives into it.
    pub fn render(
        &self,
        fb: &mut [u32],
        fb_w: usize,
        fb_h: usize,
        pixels_per_point: f32,
        clear_color: Color32,
        primitives: &[ClippedPrimitive],
    ) {
        let clear_u32 = pack_rgb(clear_color.r(), clear_color.g(), clear_color.b());
        fb.fill(clear_u32);

        for cp in primitives {
            let Primitive::Mesh(mesh) = &cp.primitive else {
                continue;
            };
            if mesh.indices.len() < 3 {
                continue;
            }

            let clip = cp.clip_rect;
            let cx0 = ((clip.min.x * pixels_per_point).floor() as i32).clamp(0, fb_w as i32);
            let cy0 = ((clip.min.y * pixels_per_point).floor() as i32).clamp(0, fb_h as i32);
            let cx1 = ((clip.max.x * pixels_per_point).ceil() as i32).clamp(0, fb_w as i32);
            let cy1 = ((clip.max.y * pixels_per_point).ceil() as i32).clamp(0, fb_h as i32);
            if cx0 >= cx1 || cy0 >= cy1 {
                continue;
            }

            let tex = self.textures.get(&mesh.texture_id);
            self.rasterize_mesh(fb, fb_w, pixels_per_point, (cx0, cy0, cx1, cy1), mesh, tex);
        }
    }

    fn rasterize_mesh(
        &self,
        fb: &mut [u32],
        fb_w: usize,
        ppp: f32,
        clip: (i32, i32, i32, i32),
        mesh: &Mesh,
        tex: Option<&SwTexture>,
    ) {
        let verts = &mesh.vertices;
        let indices = &mesh.indices;
        let mut idx = 0;

        while idx + 2 < indices.len() {
            // Fast-path for axis-aligned quads (2 triangles = 6 indices: 0,1,2, 2,3,0 or 0,1,2, 0,2,3)
            // Most egui panels, piano-roll notes, grid lines, meters, and text glyphs are axis-aligned quads!
            if idx + 5 < indices.len() {
                let i0 = indices[idx] as usize;
                let i1 = indices[idx + 1] as usize;
                let i2 = indices[idx + 2] as usize;
                let i3 = indices[idx + 3] as usize;
                let i4 = indices[idx + 4] as usize;
                let i5 = indices[idx + 5] as usize;

                if i0 < verts.len()
                    && i1 < verts.len()
                    && i2 < verts.len()
                    && i3 < verts.len()
                    && i4 < verts.len()
                    && i5 < verts.len()
                {
                    // Check if the 6 indices reference exactly 4 corners forming an axis-aligned rect with uniform color
                    let v0 = &verts[i0];
                    let v1 = &verts[i1];
                    let v2 = &verts[i2];
                    let v3_cand = if i3 != i0 && i3 != i1 && i3 != i2 {
                        Some(&verts[i3])
                    } else if i4 != i0 && i4 != i1 && i4 != i2 {
                        Some(&verts[i4])
                    } else if i5 != i0 && i5 != i1 && i5 != i2 {
                        Some(&verts[i5])
                    } else {
                        None
                    };

                    if let Some(v3) = v3_cand {
                        let c = v0.color;
                        if v1.color == c && v2.color == c && v3.color == c {
                            let quad = [v0, v1, v2, v3];
                            if let Some((x0, y0, x1, y1, u0, v0_uv, u1, v1_uv)) =
                                detect_axis_aligned_rect(quad, ppp)
                            {
                                let is_solid =
                                    (u1 - u0).abs() < 1e-6 && (v1_uv - v0_uv).abs() < 1e-6;
                                if is_solid {
                                    let solid_col = if let Some(t) = tex {
                                        mul_color32(c, t.sample_nearest(u0, v0_uv))
                                    } else {
                                        c
                                    };
                                    fill_solid_rect(fb, fb_w, clip, x0, y0, x1, y1, solid_col);
                                } else if let Some(t) = tex {
                                    fill_textured_rect(
                                        fb, fb_w, clip, x0, y0, x1, y1, u0, v0_uv, u1, v1_uv, c, t,
                                    );
                                }
                                idx += 6;
                                continue;
                            }
                        }
                    }
                }
            }

            let i0 = indices[idx] as usize;
            let i1 = indices[idx + 1] as usize;
            let i2 = indices[idx + 2] as usize;
            idx += 3;

            if i0 >= verts.len() || i1 >= verts.len() || i2 >= verts.len() {
                continue;
            }
            rasterize_triangle(fb, fb_w, ppp, clip, &verts[i0], &verts[i1], &verts[i2], tex);
        }
    }
}

#[inline]
fn detect_axis_aligned_rect(
    q: [&Vertex; 4],
    ppp: f32,
) -> Option<(f32, f32, f32, f32, f32, f32, f32, f32)> {
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for v in q {
        let x = v.pos.x * ppp;
        let y = v.pos.y * ppp;
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    if (max_x - min_x) < 0.01 || (max_y - min_y) < 0.01 {
        return None;
    }

    // Verify all 4 vertices sit strictly on the 4 corners of the bounding box
    let eps = 0.02;
    let mut mask = 0u8;
    let mut uv_tl = None;
    let mut uv_br = None;
    for v in q {
        let x = v.pos.x * ppp;
        let y = v.pos.y * ppp;
        let left = (x - min_x).abs() < eps;
        let right = (x - max_x).abs() < eps;
        let top = (y - min_y).abs() < eps;
        let bottom = (y - max_y).abs() < eps;
        if !(left || right) || !(top || bottom) {
            return None;
        }
        let bit = (if right { 1 } else { 0 }) | (if bottom { 2 } else { 0 });
        mask |= 1 << bit;
        if left && top {
            uv_tl = Some((v.uv.x, v.uv.y));
        }
        if right && bottom {
            uv_br = Some((v.uv.x, v.uv.y));
        }
    }
    if mask != 0b1111 {
        return None;
    }
    let (u0, v0) = uv_tl?;
    let (u1, v1) = uv_br?;
    Some((min_x, min_y, max_x, max_y, u0, v0, u1, v1))
}

#[inline(always)]
fn pack_rgb(r: u8, g: u8, b: u8) -> u32 {
    ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

#[inline(always)]
fn mul_color32(a: Color32, b: Color32) -> Color32 {
    Color32::from_rgba_premultiplied(
        ((a.r() as u32 * b.r() as u32 + 127) / 255) as u8,
        ((a.g() as u32 * b.g() as u32 + 127) / 255) as u8,
        ((a.b() as u32 * b.b() as u32 + 127) / 255) as u8,
        ((a.a() as u32 * b.a() as u32 + 127) / 255) as u8,
    )
}

#[inline(always)]
fn blend_premul(dst: u32, src: Color32) -> u32 {
    let sa = src.a() as u32;
    if sa == 0 {
        return dst;
    }
    if sa == 255 {
        return pack_rgb(src.r(), src.g(), src.b());
    }
    let inv_a = 255 - sa;
    let dr = (dst >> 16) & 0xFF;
    let dg = (dst >> 8) & 0xFF;
    let db = dst & 0xFF;
    let r = (src.r() as u32 + ((dr * inv_a + 127) / 255)).min(255);
    let g = (src.g() as u32 + ((dg * inv_a + 127) / 255)).min(255);
    let b = (src.b() as u32 + ((db * inv_a + 127) / 255)).min(255);
    (r << 16) | (g << 8) | b
}

fn fill_solid_rect(
    fb: &mut [u32],
    fb_w: usize,
    (cx0, cy0, cx1, cy1): (i32, i32, i32, i32),
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    col: Color32,
) {
    if col.a() == 0 {
        return;
    }
    let ix0 = (x0.round() as i32).max(cx0);
    let iy0 = (y0.round() as i32).max(cy0);
    let ix1 = (x1.round() as i32).min(cx1);
    let iy1 = (y1.round() as i32).min(cy1);
    if ix0 >= ix1 || iy0 >= iy1 {
        return;
    }

    if col.a() == 255 {
        let packed = pack_rgb(col.r(), col.g(), col.b());
        for y in iy0..iy1 {
            let row_start = y as usize * fb_w + ix0 as usize;
            let row_end = y as usize * fb_w + ix1 as usize;
            fb[row_start..row_end].fill(packed);
        }
    } else {
        for y in iy0..iy1 {
            let row_start = y as usize * fb_w;
            for x in ix0..ix1 {
                let p = row_start + x as usize;
                fb[p] = blend_premul(fb[p], col);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_textured_rect(
    fb: &mut [u32],
    fb_w: usize,
    (cx0, cy0, cx1, cy1): (i32, i32, i32, i32),
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    u0: f32,
    v0: f32,
    u1: f32,
    v1: f32,
    tint: Color32,
    tex: &SwTexture,
) {
    let ix0 = (x0.floor() as i32).max(cx0);
    let iy0 = (y0.floor() as i32).max(cy0);
    let ix1 = (x1.ceil() as i32).min(cx1);
    let iy1 = (y1.ceil() as i32).min(cy1);
    if ix0 >= ix1 || iy0 >= iy1 {
        return;
    }

    let inv_w = 1.0 / (x1 - x0).max(1e-5);
    let inv_h = 1.0 / (y1 - y0).max(1e-5);
    let du = u1 - u0;
    let dv = v1 - v0;
    let tw = tex.width as f32;
    let th = tex.height as f32;
    let max_tx = tex.width.saturating_sub(1);
    let max_ty = tex.height.saturating_sub(1);

    for y in iy0..iy1 {
        let fy = ((y as f32 + 0.5) - y0) * inv_h;
        if !(0.0..=1.0).contains(&fy) {
            continue;
        }
        let tv = v0 + fy * dv;
        let ty = ((tv * th).floor() as isize).clamp(0, max_ty as isize) as usize;
        let tex_row = &tex.pixels[ty * tex.width..(ty + 1) * tex.width];
        let fb_row = y as usize * fb_w;

        for x in ix0..ix1 {
            let fx = ((x as f32 + 0.5) - x0) * inv_w;
            if !(0.0..=1.0).contains(&fx) {
                continue;
            }
            let tu = u0 + fx * du;
            let tx = ((tu * tw).floor() as isize).clamp(0, max_tx as isize) as usize;
            let texel = tex_row[tx];
            if texel.a() == 0 {
                continue;
            }
            let src = mul_color32(tint, texel);
            let p = fb_row + x as usize;
            fb[p] = blend_premul(fb[p], src);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn rasterize_triangle(
    fb: &mut [u32],
    fb_w: usize,
    ppp: f32,
    (cx0, cy0, cx1, cy1): (i32, i32, i32, i32),
    v0: &Vertex,
    v1: &Vertex,
    v2: &Vertex,
    tex: Option<&SwTexture>,
) {
    let x0 = v0.pos.x * ppp;
    let y0 = v0.pos.y * ppp;
    let x1 = v1.pos.x * ppp;
    let y1 = v1.pos.y * ppp;
    let x2 = v2.pos.x * ppp;
    let y2 = v2.pos.y * ppp;

    let area = (x1 - x0) * (y2 - y0) - (y1 - y0) * (x2 - x0);
    if area.abs() < 1e-4 {
        return;
    }

    // Ensure consistent winding (positive area)
    let (ax, ay, a, bx, by, b, cx, cy, c, area) = if area > 0.0 {
        (x0, y0, v0, x1, y1, v1, x2, y2, v2, area)
    } else {
        (x0, y0, v0, x2, y2, v2, x1, y1, v1, -area)
    };
    let inv_area = 1.0 / area;

    let min_x = (ax.min(bx).min(cx).floor() as i32).max(cx0);
    let max_x = (ax.max(bx).max(cx).ceil() as i32).min(cx1);
    let min_y = (ay.min(by).min(cy).floor() as i32).max(cy0);
    let max_y = (ay.max(by).max(cy).ceil() as i32).min(cy1);
    if min_x >= max_x || min_y >= max_y {
        return;
    }

    let flat_color = a.color == b.color && b.color == c.color;
    let flat_uv = (a.uv.x - b.uv.x).abs() < 1e-6
        && (b.uv.x - c.uv.x).abs() < 1e-6
        && (a.uv.y - b.uv.y).abs() < 1e-6
        && (b.uv.y - c.uv.y).abs() < 1e-6;
    let solid_col = if flat_color && flat_uv {
        Some(if let Some(t) = tex {
            mul_color32(a.color, t.sample_nearest(a.uv.x, a.uv.y))
        } else {
            a.color
        })
    } else {
        None
    };

    for py in min_y..max_y {
        let y = py as f32 + 0.5;
        let row = py as usize * fb_w;
        for px in min_x..max_x {
            let x = px as f32 + 0.5;
            let w0 = (cx - bx) * (y - by) - (cy - by) * (x - bx);
            let w1 = (ax - cx) * (y - cy) - (ay - cy) * (x - cx);
            let w2 = (bx - ax) * (y - ay) - (by - ay) * (x - ax);
            if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                continue;
            }

            let src = if let Some(sc) = solid_col {
                sc
            } else {
                let l0 = w0 * inv_area;
                let l1 = w1 * inv_area;
                let l2 = w2 * inv_area;
                let vcol = if flat_color {
                    a.color
                } else {
                    Color32::from_rgba_premultiplied(
                        (a.color.r() as f32 * l0 + b.color.r() as f32 * l1 + c.color.r() as f32 * l2)
                            .clamp(0.0, 255.0) as u8,
                        (a.color.g() as f32 * l0 + b.color.g() as f32 * l1 + c.color.g() as f32 * l2)
                            .clamp(0.0, 255.0) as u8,
                        (a.color.b() as f32 * l0 + b.color.b() as f32 * l1 + c.color.b() as f32 * l2)
                            .clamp(0.0, 255.0) as u8,
                        (a.color.a() as f32 * l0 + b.color.a() as f32 * l1 + c.color.a() as f32 * l2)
                            .clamp(0.0, 255.0) as u8,
                    )
                };
                if let Some(t) = tex {
                    let u = a.uv.x * l0 + b.uv.x * l1 + c.uv.x * l2;
                    let v = a.uv.y * l0 + b.uv.y * l1 + c.uv.y * l2;
                    mul_color32(vcol, t.sample_nearest(u, v))
                } else {
                    vcol
                }
            };

            let p = row + px as usize;
            fb[p] = blend_premul(fb[p], src);
        }
    }
}
