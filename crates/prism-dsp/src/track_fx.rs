use prism_core::TrackFxParams;

/// Lightweight, zero-dependency per-track channel strip FX:
/// 3-band Soundgoodizer/Maximus-style multiband exciter/compressor + Stereo Hall Reverb.
/// Runs identically on Windows & Linux with zero per-block heap allocations.
pub struct TrackFxProcessor {
    sample_rate: f32,
    // 3-band crossover filter states (L/R)
    lp_lo_l: f32,
    lp_lo_r: f32,
    lp_hi_l: f32,
    lp_hi_r: f32,
    // Extra 1-pole high-shelf shimmer state (>6 kHz)
    lp_air_l: f32,
    lp_air_r: f32,
    // Per-band RMS envelope followers
    env_lo: f32,
    env_mid: f32,
    env_hi: f32,
    // Compact 4-comb stereo reverb (allocated lazily only when reverb_mix > 0)
    rev_bufs_l: Vec<Vec<f32>>,
    rev_bufs_r: Vec<Vec<f32>>,
    rev_idx_l: [usize; 4],
    rev_idx_r: [usize; 4],
    rev_damp_l: [f32; 4],
    rev_damp_r: [f32; 4],
}

impl TrackFxProcessor {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate: sample_rate.max(22050.0),
            lp_lo_l: 0.0,
            lp_lo_r: 0.0,
            lp_hi_l: 0.0,
            lp_hi_r: 0.0,
            lp_air_l: 0.0,
            lp_air_r: 0.0,
            env_lo: 0.0,
            env_mid: 0.0,
            env_hi: 0.0,
            rev_bufs_l: Vec::new(),
            rev_bufs_r: Vec::new(),
            rev_idx_l: [0; 4],
            rev_idx_r: [0; 4],
            rev_damp_l: [0.0; 4],
            rev_damp_r: [0.0; 4],
        }
    }

    pub fn reset(&mut self) {
        self.lp_lo_l = 0.0;
        self.lp_lo_r = 0.0;
        self.lp_hi_l = 0.0;
        self.lp_hi_r = 0.0;
        self.lp_air_l = 0.0;
        self.lp_air_r = 0.0;
        self.env_lo = 0.0;
        self.env_mid = 0.0;
        self.env_hi = 0.0;
        for b in &mut self.rev_bufs_l {
            b.fill(0.0);
        }
        for b in &mut self.rev_bufs_r {
            b.fill(0.0);
        }
        self.rev_damp_l = [0.0; 4];
        self.rev_damp_r = [0.0; 4];
    }

    fn ensure_reverb_bufs(&mut self) {
        if !self.rev_bufs_l.is_empty() {
            return;
        }
        let scale = self.sample_rate / 44100.0;
        let lens_l = [1559, 1823, 2111, 2417];
        let lens_r = [1601, 1867, 2153, 2467];
        self.rev_bufs_l = lens_l
            .iter()
            .map(|&n| vec![0.0f32; ((n as f32 * scale) as usize).max(64)])
            .collect();
        self.rev_bufs_r = lens_r
            .iter()
            .map(|&n| vec![0.0f32; ((n as f32 * scale) as usize).max(64)])
            .collect();
    }

    pub fn process_in_place(&mut self, l: &mut [f32], r: &mut [f32], params: &TrackFxParams) {
        if !params.is_active() {
            return;
        }
        let n = l.len().min(r.len());
        let sr = self.sample_rate;

        let do_mb = params.multiband_punch > 0.001
            || params.low_punch_db.abs() > 0.05
            || params.high_air_db.abs() > 0.05;
        let do_rev = params.reverb_mix > 0.001;
        if do_rev {
            self.ensure_reverb_bufs();
        }

        let a_lo = 1.0 - (-2.0 * std::f32::consts::PI * 175.0 / sr).exp();
        let a_hi = 1.0 - (-2.0 * std::f32::consts::PI * 3400.0 / sr).exp();
        let a_air = 1.0 - (-2.0 * std::f32::consts::PI * 6800.0 / sr).exp();

        let att = 1.0 - (-1.0 / (0.006 * sr)).exp();
        let rel = 1.0 - (-1.0 / (0.095 * sr)).exp();

        let punch = params.multiband_punch.clamp(0.0, 1.0);
        let lo_gain = 10.0f32.powf(params.low_punch_db.clamp(-6.0, 10.0) / 20.0);
        let hi_gain = 10.0f32.powf(params.high_air_db.clamp(-6.0, 14.0) / 20.0);
        let rev_wet = params.reverb_mix.clamp(0.0, 0.75);

        for i in 0..n {
            let mut xl = l[i];
            let mut xr = r[i];

            if do_mb {
                // 3-band split: low (<175Hz), mid (175-3.4kHz), high (>3.4kHz) + air (>6.8kHz)
                self.lp_lo_l += a_lo * (xl - self.lp_lo_l);
                self.lp_lo_r += a_lo * (xr - self.lp_lo_r);
                self.lp_hi_l += a_hi * (xl - self.lp_hi_l);
                self.lp_hi_r += a_hi * (xr - self.lp_hi_r);
                self.lp_air_l += a_air * (xl - self.lp_air_l);
                self.lp_air_r += a_air * (xr - self.lp_air_r);

                let lo_l = self.lp_lo_l;
                let lo_r = self.lp_lo_r;
                let mid_l = self.lp_hi_l - lo_l;
                let mid_r = self.lp_hi_r - lo_r;
                let hi_l = xl - self.lp_hi_l;
                let hi_r = xr - self.lp_hi_r;
                let air_l = xl - self.lp_air_l;
                let air_r = xr - self.lp_air_r;

                let p_lo = lo_l.abs().max(lo_r.abs());
                let p_mid = mid_l.abs().max(mid_r.abs());
                let p_hi = hi_l.abs().max(hi_r.abs());

                self.env_lo += (if p_lo > self.env_lo { att } else { rel }) * (p_lo - self.env_lo);
                self.env_mid +=
                    (if p_mid > self.env_mid { att } else { rel }) * (p_mid - self.env_mid);
                self.env_hi += (if p_hi > self.env_hi { att } else { rel }) * (p_hi - self.env_hi);

                // Soundgoodizer/Maximus-style per-band upward/downward leveling (noise-gated below -55 dBFS)
                let g_lo = if self.env_lo > 0.002 {
                    let target = 0.24f32;
                    let ratio = (target / self.env_lo).clamp(0.55, 2.2);
                    1.0 + punch * (ratio - 1.0) * 0.55
                } else {
                    1.0
                } * lo_gain;

                let g_mid = if self.env_mid > 0.002 {
                    let target = 0.16f32;
                    let ratio = (target / self.env_mid).clamp(0.65, 1.5);
                    1.0 + punch * (ratio - 1.0) * 0.35
                } else {
                    1.0
                };

                let g_hi = if self.env_hi > 0.0015 {
                    let target = 0.14f32;
                    let ratio = (target / self.env_hi).clamp(0.7, 3.0);
                    1.0 + punch * (ratio - 1.0) * 0.65
                } else {
                    1.0
                } * hi_gain;

                // Soft-saturate low punch slightly like Soundgoodizer/Maximus, add crisp >6.8kHz shimmer
                let air_boost = (hi_gain - 1.0).max(0.0) * 0.55;
                let out_lo_l = (lo_l * g_lo).tanh();
                let out_lo_r = (lo_r * g_lo).tanh();
                xl = out_lo_l + mid_l * g_mid + hi_l * g_hi + air_l * air_boost;
                xr = out_lo_r + mid_r * g_mid + hi_r * g_hi + air_r * air_boost;
            }

            if do_rev {
                let mut wet_l = 0.0f32;
                let mut wet_r = 0.0f32;
                let fb = 0.79f32;
                let damp = 0.25f32;
                let in_l = xl * 0.25;
                let in_r = xr * 0.25;
                for c in 0..4 {
                    let bl = &mut self.rev_bufs_l[c];
                    let il = self.rev_idx_l[c];
                    let yl = bl[il];
                    self.rev_damp_l[c] = yl * (1.0 - damp) + self.rev_damp_l[c] * damp;
                    bl[il] = in_l + self.rev_damp_l[c] * fb;
                    self.rev_idx_l[c] = (il + 1) % bl.len();
                    wet_l += yl;

                    let br = &mut self.rev_bufs_r[c];
                    let ir = self.rev_idx_r[c];
                    let yr = br[ir];
                    self.rev_damp_r[c] = yr * (1.0 - damp) + self.rev_damp_r[c] * damp;
                    br[ir] = in_r + self.rev_damp_r[c] * fb;
                    self.rev_idx_r[c] = (ir + 1) % br.len();
                    wet_r += yr;
                }
                xl = xl * (1.0 - rev_wet * 0.25) + wet_l * rev_wet;
                xr = xr * (1.0 - rev_wet * 0.25) + wet_r * rev_wet;
            }

            l[i] = xl;
            r[i] = xr;
        }
    }
}
