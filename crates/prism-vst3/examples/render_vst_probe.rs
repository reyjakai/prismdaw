use anyhow::{Context, Result};
use prism_vst3::{MidiNoteEvent, NativeVstPlugin};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::time::Instant;

fn write_wav_24(path: &PathBuf, sr: u32, left: &[f32], right: &[f32]) -> Result<()> {
    let n = left.len().min(right.len());
    let data_bytes = (n * 2 * 3) as u32;
    let mut f = BufWriter::new(File::create(path)?);
    f.write_all(b"RIFF")?;
    f.write_all(&(36 + data_bytes).to_le_bytes())?;
    f.write_all(b"WAVEfmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?;
    f.write_all(&2u16.to_le_bytes())?;
    f.write_all(&sr.to_le_bytes())?;
    f.write_all(&(sr * 6).to_le_bytes())?;
    f.write_all(&6u16.to_le_bytes())?;
    f.write_all(&24u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&data_bytes.to_le_bytes())?;
    for i in 0..n {
        for s in [left[i], right[i]] {
            let v = (s.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
            f.write_all(&v.to_le_bytes()[..3])?;
        }
    }
    f.flush()?;
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        anyhow::bail!("Usage: render_vst_probe <plugin_path> <out.wav>");
    }
    let plugin_path = PathBuf::from(&args[1]);
    let out_path = PathBuf::from(&args[2]);
    let sr = 44100u32;
    let block = 1024usize;
    let total_frames = (sr * 6) as usize;

    let t0 = Instant::now();
    let mut plugin = NativeVstPlugin::load_with_mode(&plugin_path, sr as f64, block, true)
        .with_context(|| format!("Failed to load {}", plugin_path.display()))?;
    plugin.set_bpm(120.0);
    plugin.set_time_sig(4, 4);

    // Warm up 4 blocks silently
    let mut wl = vec![0.0f32; block];
    let mut wr = vec![0.0f32; block];
    for _ in 0..4 {
        plugin.process(&[], &mut wl, &mut wr);
    }

    // Play an acoustic arpeggio + chord (E3, B3, E4, G#4 -> A3, E4, A4, C#5)
    let notes: &[(f64, f64, u8, f32)] = &[
        (0.10, 1.80, 52, 0.85),
        (0.35, 1.55, 59, 0.80),
        (0.60, 1.30, 64, 0.82),
        (0.85, 1.05, 68, 0.85),
        (2.10, 1.80, 57, 0.88),
        (2.35, 1.55, 64, 0.82),
        (2.60, 1.30, 69, 0.84),
        (2.85, 1.05, 73, 0.86),
        (4.10, 1.40, 52, 0.90),
        (4.10, 1.40, 59, 0.86),
        (4.10, 1.40, 64, 0.88),
    ];

    let mut out_l = vec![0.0f32; total_frames];
    let mut out_r = vec![0.0f32; total_frames];
    let mut evs = Vec::new();

    let mut pos = 0usize;
    while pos < total_frames {
        let n = (total_frames - pos).min(block);
        evs.clear();
        for &(t_on, dur, pitch, vel) in notes {
            let f_on = (t_on * sr as f64) as usize;
            let f_off = ((t_on + dur) * sr as f64) as usize;
            if f_on >= pos && f_on < pos + n {
                evs.push(MidiNoteEvent::note_on((f_on - pos) as i32, pitch, vel));
            }
            if f_off >= pos && f_off < pos + n {
                evs.push(MidiNoteEvent::note_off((f_off - pos) as i32, pitch));
            }
        }
        plugin.process(&evs, &mut out_l[pos..pos + n], &mut out_r[pos..pos + n]);
        pos += n;
    }

    let rms = (out_l
        .iter()
        .zip(out_r.iter())
        .map(|(&l, &r)| (l as f64).powi(2) + (r as f64).powi(2))
        .sum::<f64>()
        / (2 * total_frames) as f64)
        .sqrt();
    let rms_db = 20.0 * rms.max(1e-9).log10();
    let pk = out_l
        .iter()
        .chain(out_r.iter())
        .fold(0.0f32, |m, &s| m.max(s.abs()));

    write_wav_24(&out_path, sr, &out_l, &out_r)?;
    println!(
        "[OK] '{}' rendered 6.0s in {:.2}s | rms={:.2} dBFS | peak={:.3} -> {}",
        plugin.name(),
        t0.elapsed().as_secs_f32(),
        rms_db,
        pk,
        out_path.display()
    );
    Ok(())
}
