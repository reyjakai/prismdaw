use prism_core::{Project, midi};
use prism_dsp::{ExportFormat, ExportOptions, analyze_wav_for_resynthesis, export_project_audio};

#[test]
fn test_midi_roundtrip_and_audio_exports() {
    let tmp = std::env::temp_dir().join("prismdaw_pipeline_test");
    std::fs::create_dir_all(&tmp).unwrap();

    // Build demo project (shortened to 4 beats for fast CI test)
    let mut project = Project::demo_project();
    for track in &mut project.tracks {
        for clip in &mut track.clips {
            clip.length_beats = 4.0;
        }
    }

    // 1. Export & re-import Standard MIDI File
    let mid_path = tmp.join("demo_test.mid");
    midi::export_midi_file(&project, &mid_path).expect("MIDI export failed");
    let imported = midi::import_midi_file(&mid_path).expect("MIDI import failed");
    assert!(!imported.tracks.is_empty(), "Imported MIDI should have tracks");
    assert!((imported.bpm - 124.0).abs() < 1.0, "Imported BPM should match 124");

    // 2. Offline render to WAV (24-bit), OGG Vorbis, and MP3 (320 kbps)
    let wav_path = tmp.join("demo_test.wav");
    export_project_audio(
        &project,
        &wav_path,
        ExportOptions {
            format: ExportFormat::Wav24,
            sample_rate: 44100,
            tail_seconds: 0.4,
        },
    )
    .expect("WAV export failed");
    assert!(std::fs::metadata(&wav_path).unwrap().len() > 100_000);

    // Verify zero clipping (peak strictly below 0.92 / -0.7 dBFS even on full multi-track mix!)
    let mut reader = hound::WavReader::open(&wav_path).unwrap();
    let max_sample = reader
        .samples::<i32>()
        .map(|s| (s.unwrap() as f32 / 8_388_607.0).abs())
        .fold(0.0f32, f32::max);
    assert!(
        max_sample > 0.10 && max_sample <= 0.92,
        "Expected clean headroom (0.10..=0.92), got peak={max_sample:.4}"
    );

    let ogg_path = tmp.join("demo_test.ogg");
    export_project_audio(
        &project,
        &ogg_path,
        ExportOptions {
            format: ExportFormat::OggVorbis,
            sample_rate: 44100,
            tail_seconds: 0.4,
        },
    )
    .expect("OGG export failed");
    assert!(std::fs::metadata(&ogg_path).unwrap().len() > 5_000);

    let mp3_path = tmp.join("demo_test.mp3");
    export_project_audio(
        &project,
        &mp3_path,
        ExportOptions {
            format: ExportFormat::Mp3,
            sample_rate: 44100,
            tail_seconds: 0.4,
        },
    )
    .expect("MP3 export failed");
    assert!(std::fs::metadata(&mp3_path).unwrap().len() > 10_000);

    // 3. Test Harmor-style WAV spectral resynthesis on the exported WAV
    let partials = analyze_wav_for_resynthesis(&wav_path).expect("WAV resynthesis failed");
    assert_eq!(partials.len(), prism_core::NUM_PARTIALS);
    assert!(partials.iter().any(|&v| v > 0.5), "Spectrum should have strong peaks");
}
