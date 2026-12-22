use prism_core::{GlobalVstOverride, InstrumentKind, flp};
use prism_dsp::{ExportFormat, ExportOptions, export_project_audio};
use std::path::Path;
use std::time::Instant;

fn main() -> anyhow::Result<()> {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let mut pos_args: Vec<&str> = Vec::new();
    let mut mode_override = GlobalVstOverride::PerTrack;
    let mut max_beats: Option<f64> = None;
    let mut stems_dir: Option<String> = None;
    let mut i = 0;
    while i < raw_args.len() {
        match raw_args[i].as_str() {
            "--stems" => {
                stems_dir = Some(raw_args.get(i + 1).cloned().unwrap_or_else(|| "benchmarks/stems".into()));
                i += 2;
            }
            "--mode" => {
                if let Some(m) = raw_args.get(i + 1) {
                    mode_override = match m.as_str() {
                        "native" => GlobalVstOverride::ForceNativeVst3,
                        "portable" => GlobalVstOverride::ForcePortableKit,
                        _ => GlobalVstOverride::PerTrack,
                    };
                }
                i += 2;
            }
            "--max-beats" => {
                if let Some(v) = raw_args.get(i + 1) {
                    max_beats = v.parse::<f64>().ok();
                }
                i += 2;
            }
            other => {
                pos_args.push(other);
                i += 1;
            }
        }
    }

    let Some(flp_arg) = pos_args.first().copied() else {
        anyhow::bail!(
            "Usage: render_flp <path/to/song.flp> [out_stem] [--mode native|portable|per-track] [--max-beats N] [--stems dir]"
        );
    };
    let flp_path = Path::new(flp_arg);
    let default_stem = flp_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("rendered_mix");
    let out_stem = pos_args.get(1).copied().unwrap_or(default_stem);
    let out_dir = Path::new("benchmarks");
    std::fs::create_dir_all(out_dir)?;

    println!("=== 1. Loading {} ===", flp_path.display());
    let mut proj = if flp_path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
    {
        serde_json::from_str(&std::fs::read_to_string(flp_path)?)?
    } else {
        flp::import_flp_file(flp_path)?
    };
    proj.global_vst_mode = mode_override;
    if let Some(mb) = max_beats {
        for t in &mut proj.tracks {
            for c in &mut t.clips {
                c.length_beats = c.length_beats.min(mb);
            }
        }
        proj.loop_end_beat = mb;
    }
    println!(
        "Loaded '{}' @ {:.1} BPM ({} tracks, {:.1} beats / {:.1}s)",
        proj.name,
        proj.bpm,
        proj.tracks.len(),
        proj.total_beats(),
        proj.total_beats() * 60.0 / proj.bpm
    );
    for t in &proj.tracks {
        println!(
            "  - {:26} vol={:.3} pan={:+.2} => {}",
            t.name,
            t.volume,
            t.pan,
            match &t.instrument {
                InstrumentKind::VstPlugin(v) => format!(
                    "VstPlugin({}) mode={:?} kit={:?}",
                    v.plugin_name, v.mode, v.kit_path
                ),
                InstrumentKind::PrismSynth(p) => format!("PrismSynth({})", p.preset_name),
                InstrumentKind::Sampler(s) => format!(
                    "Sampler(one_shot={}, wav={:?})",
                    s.one_shot, s.sample_path
                ),
            }
        );
    }

    if let Some(stem_dir_str) = stems_dir {
        let stem_dir = Path::new(&stem_dir_str);
        std::fs::create_dir_all(stem_dir)?;
        let stem_beats = max_beats.unwrap_or(70.0);
        for trk in &proj.tracks {
            if trk.mute {
                continue;
            }
            let mut solo_proj = proj.clone();
            solo_proj.tracks = vec![trk.clone()];
            for c in &mut solo_proj.tracks[0].clips {
                c.length_beats = c.length_beats.min(stem_beats);
            }
            solo_proj.loop_end_beat = stem_beats;
            let slug: String = trk
                .name
                .to_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            let out = stem_dir.join(format!("{slug}.wav"));
            export_project_audio(
                &solo_proj,
                &out,
                ExportOptions {
                    format: ExportFormat::Wav24,
                    sample_rate: 44100,
                    tail_seconds: 2.0,
                },
            )?;
            println!("  [STEM] {} -> {}", trk.name, out.display());
        }
        return Ok(());
    }

    let t0 = Instant::now();
    let wav_out = out_dir.join(format!("{out_stem}_prismdaw.wav"));
    export_project_audio(
        &proj,
        &wav_out,
        ExportOptions {
            format: ExportFormat::Wav24,
            sample_rate: 44100,
            tail_seconds: 6.0,
        },
    )?;
    println!(
        "\n[OK] Rendered PrismDAW WAV in {:.2}s -> {} ({:.2} MB)",
        t0.elapsed().as_secs_f32(),
        wav_out.display(),
        std::fs::metadata(&wav_out)?.len() as f64 / (1024.0 * 1024.0)
    );

    let mp3_out = out_dir.join(format!("{out_stem}_prismdaw.mp3"));
    export_project_audio(
        &proj,
        &mp3_out,
        ExportOptions {
            format: ExportFormat::Mp3,
            sample_rate: 44100,
            tail_seconds: 6.0,
        },
    )?;
    println!(
        "[OK] Rendered PrismDAW MP3 -> {} ({:.2} MB)",
        mp3_out.display(),
        std::fs::metadata(&mp3_out)?.len() as f64 / (1024.0 * 1024.0)
    );
    Ok(())
}
