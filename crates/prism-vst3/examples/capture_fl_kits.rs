use anyhow::Result;
use prism_vst3::capture_flp_all_kits;
use std::path::PathBuf;

/// Unified one-click auto-sampler for ANY FL Studio `.flp` project (wrapped VST3/VST2 plugins
/// in-process + FL-native generators like Harmor/Sytrus/FLEX via `FL64.exe /R /Ewav`).
///
/// Usage:
///   cargo run --release -p prism-vst3 --example capture_fl_kits -- <path/to/song.flp> [out_dir] [--overwrite]
fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let overwrite = args.iter().any(|a| a == "--overwrite");
    let pos: Vec<&str> = args
        .iter()
        .filter(|a| !a.starts_with("--"))
        .map(|s| s.as_str())
        .collect();

    let Some(flp_arg) = pos.first().copied() else {
        anyhow::bail!(
            "Usage: capture_fl_kits <path/to/song.flp> [out_dir] [--overwrite]"
        );
    };
    let flp_path = PathBuf::from(flp_arg);
    let out_dir = PathBuf::from(pos.get(1).copied().unwrap_or("kits"));

    println!("Scanning FLP: {}", flp_path.display());
    let meta = prism_core::flp::inspect_flp_metadata(&flp_path)?;
    println!(
        "BPM={:.2}, PPQ={}, TimeSig={}/{}, channels={}",
        meta.bpm,
        meta.ppq,
        meta.time_sig_num,
        meta.time_sig_den,
        meta.channels.len()
    );
    for ch in &meta.channels {
        let kind = if let Some(w) = &ch.wrapper {
            format!(
                "{} [{}]",
                if w.is_vst3 { "VST3" } else { "VST2" },
                w.plugin_name
            )
        } else if !ch.native_plugin.is_empty() {
            format!("FL-Native [{}]", ch.native_plugin)
        } else if ch.sample_path.is_some() {
            "Sampler".to_string()
        } else {
            "Other".to_string()
        };
        println!(
            "  Ch {:2}: {:28} {:28} notes={:2} max_dur={:.2}b vol={}",
            ch.ch_idx,
            ch.name,
            kind,
            ch.used_notes.len(),
            ch.max_dur_beats,
            ch.rack_vol_raw
        );
    }

    let t0 = std::time::Instant::now();
    let kits = capture_flp_all_kits(&flp_path, &out_dir, overwrite)?;
    println!(
        "\nReady: {} .prismkit files in {:.1}s:",
        kits.len(),
        t0.elapsed().as_secs_f64()
    );
    for (slug, path) in &kits {
        let sz = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        let loaded = prism_vst3::PrismKit::load(path)?;
        let looped = loaded.regions.iter().filter(|r| r.loop_start.is_some()).count();
        let rel_tails = loaded
            .regions
            .iter()
            .filter(|r| r.release_offset.is_some())
            .count();
        let free_rings = loaded.regions.iter().filter(|r| r.free_ring).count();
        let amp_tag = if loaded.amp_model.is_some() {
            ", DI+NeuralAmp"
        } else {
            ""
        };
        println!(
            "  {slug}: {} ({:.2} MB, {} regions, {} looped, {} real_tails, {} free_ring{amp_tag})",
            path.display(),
            sz as f64 / (1024.0 * 1024.0),
            loaded.regions.len(),
            looped,
            rel_tails,
            free_rings
        );
    }
    Ok(())
}
