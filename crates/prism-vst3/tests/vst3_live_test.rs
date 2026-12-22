use prism_vst3::{MidiNoteEvent, NativeVstPlugin, scan_system_vst3};

#[test]
fn test_scan_and_render_installed_vst3_plugins() {
    let plugins = scan_system_vst3();
    println!("Found {} system VST3 plugins:", plugins.len());
    for p in &plugins {
        println!("  - {} => {}", p.name, p.path.display());
    }

    // Test MLDrums, Odin III, and ABP if installed on this machine
    for target in ["MLDrums", "Odin III", "ABP"] {
        let Some(entry) = plugins.iter().find(|p| p.name.eq_ignore_ascii_case(target)) else {
            println!("[SKIP] {target} not installed on this machine");
            continue;
        };

        println!("\n--- Loading real VST3: {} ---", entry.name);
        let mut plugin = NativeVstPlugin::load(&entry.path, 44100.0, 512)
            .unwrap_or_else(|e| panic!("Failed to load {}: {e}", entry.name));
        println!("  Loaded COM Audio Module: '{}'", plugin.name());

        let mut buf_l = vec![0.0f32; 512];
        let mut buf_r = vec![0.0f32; 512];

        // Warm up a few blocks (sample-based plugins initialize streams)
        for _ in 0..8 {
            plugin.process(&[], &mut buf_l, &mut buf_r);
        }

        // Trigger a pitch appropriate for the plugin
        let test_pitch = match target {
            "MLDrums" => 36,   // Kick
            "Odin III" => 40,  // Low E metal guitar
            "ABP" => 40,       // Low E bass
            _ => 60,
        };

        let mut peak = 0.0f32;
        let mut sum_sq = 0.0f64;
        let mut total_samples = 0usize;

        for blk in 0..45 {
            let evs: Vec<MidiNoteEvent> = if blk == 0 {
                vec![MidiNoteEvent::note_on(0, test_pitch, 0.95)]
            } else if blk == 20 {
                vec![MidiNoteEvent::note_off(0, test_pitch)]
            } else {
                vec![]
            };
            plugin.process(&evs, &mut buf_l, &mut buf_r);
            for (&l, &r) in buf_l.iter().zip(buf_r.iter()) {
                peak = peak.max(l.abs()).max(r.abs());
                sum_sq += (l as f64) * (l as f64) + (r as f64) * (r as f64);
                total_samples += 2;
            }
        }

        let rms = (sum_sq / total_samples.max(1) as f64).sqrt();
        println!("  Audio output for {} (pitch {test_pitch}): peak={peak:.4}, rms={rms:.4}", entry.name);
    }
}
