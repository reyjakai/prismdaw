use prism_core::{InstrumentKind, flp};
use std::path::Path;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let flp_path = Path::new(&args[1]);
    let out_path = Path::new(&args[2]);
    let mut proj = flp::import_flp_file(flp_path)?;
    // Keep embedded JSON portable across Windows & Linux (drum WAVs resolve dynamically at runtime)
    for t in &mut proj.tracks {
        if let InstrumentKind::Sampler(sp) = &mut t.instrument {
            sp.sample_path = None;
        }
    }
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string(&proj)?;
    std::fs::write(out_path, &json)?;
    let total_notes: usize = proj.patterns.iter().map(|p| p.notes.len()).sum();
    println!(
        "Converted '{}' -> {} ({} tracks, {} notes, {:.1} BPM, {} KB)",
        proj.name,
        out_path.display(),
        proj.tracks.len(),
        total_notes,
        proj.bpm,
        json.len() / 1024
    );
    Ok(())
}
