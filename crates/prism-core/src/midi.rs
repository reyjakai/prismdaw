use crate::model::{
    BuiltinDrum, InstrumentKind, Note, Pattern, PlaylistClip, PrismSynthParams, Project,
    SamplerParams, Track,
};
use anyhow::{Context, Result, anyhow};
use midly::{
    Format, Header, MetaMessage, MidiMessage, Smf, Timing, TrackEvent, TrackEventKind,
    num::{u4, u7, u15, u24, u28},
};
use std::collections::HashMap;
use std::path::Path;

const TRACK_PALETTE: [[u8; 3]; 8] = [
    [245, 118, 66],
    [74, 165, 245],
    [175, 118, 240],
    [86, 214, 158],
    [242, 196, 72],
    [232, 76, 88],
    [72, 208, 224],
    [236, 128, 186],
];

/// Import a Standard MIDI File (`.mid`) into a full PrismDAW Project.
/// Handles Format 0 and Format 1, extracts BPM, track names, and all notes with velocities.
pub fn import_midi_file(path: &Path) -> Result<Project> {
    let bytes = std::fs::read(path)
        .with_context(|| format!("Failed to read MIDI file {}", path.display()))?;
    let smf = Smf::parse(&bytes).map_err(|e| anyhow!("Invalid MIDI file: {e}"))?;

    let tpq: f64 = match smf.header.timing {
        Timing::Metrical(ticks) => ticks.as_int() as f64,
        Timing::Timecode(fps, sub) => (fps.as_f32() * sub as f32) as f64,
    };

    let song_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Imported MIDI")
        .to_string();

    let mut project = Project {
        name: song_name,
        bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        loop_enabled: true,
        loop_start_beat: 0.0,
        loop_end_beat: 16.0,
        master_volume: 1.0,
        global_vst_mode: crate::model::GlobalVstOverride::PerTrack,
        next_id: 1,
        tracks: Vec::new(),
        patterns: Vec::new(),
    };

    let mut found_tempo = false;
    let presets = PrismSynthParams::presets();

    for (t_idx, midi_track) in smf.tracks.iter().enumerate() {
        let mut abs_ticks: u64 = 0;
        let mut track_name: Option<String> = None;
        let mut active_notes: HashMap<(u8, u8), (u64, f32)> = HashMap::new();
        let mut notes: Vec<Note> = Vec::new();
        let mut is_percussion = false;

        for event in midi_track {
            abs_ticks += event.delta.as_int() as u64;
            match event.kind {
                TrackEventKind::Meta(MetaMessage::Tempo(us_per_beat)) => {
                    if !found_tempo {
                        let us = us_per_beat.as_int() as f64;
                        if us > 0.0 {
                            project.bpm = (60_000_000.0 / us).clamp(30.0, 300.0);
                            found_tempo = true;
                        }
                    }
                }
                TrackEventKind::Meta(MetaMessage::TimeSignature(num, den_pow, _, _)) => {
                    project.time_sig_num = num.max(1);
                    project.time_sig_den = 1u8.checked_shl(den_pow as u32).unwrap_or(4);
                }
                TrackEventKind::Meta(MetaMessage::TrackName(name_bytes)) => {
                    let s = String::from_utf8_lossy(name_bytes).trim().to_string();
                    if !s.is_empty() {
                        track_name = Some(s);
                    }
                }
                TrackEventKind::Midi { channel, message } => {
                    let ch = channel.as_int();
                    if ch == 9 {
                        is_percussion = true;
                    }
                    match message {
                        MidiMessage::NoteOn { key, vel } => {
                            let k = key.as_int();
                            let v = vel.as_int();
                            if v == 0 {
                                if let Some((start_tick, start_vel)) = active_notes.remove(&(ch, k))
                                {
                                    let start_beat = start_tick as f64 / tpq;
                                    let dur = ((abs_ticks.saturating_sub(start_tick)) as f64 / tpq)
                                        .max(0.0625);
                                    let nid = project.alloc_id();
                                    notes.push(Note {
                                        id: nid,
                                        pitch: k,
                                        start_beat,
                                        duration_beats: dur,
                                        velocity: start_vel,
                                    });
                                }
                            } else {
                                active_notes.insert((ch, k), (abs_ticks, v as f32 / 127.0));
                            }
                        }
                        MidiMessage::NoteOff { key, .. } => {
                            let k = key.as_int();
                            if let Some((start_tick, start_vel)) = active_notes.remove(&(ch, k)) {
                                let start_beat = start_tick as f64 / tpq;
                                let dur = ((abs_ticks.saturating_sub(start_tick)) as f64 / tpq)
                                    .max(0.0625);
                                let nid = project.alloc_id();
                                notes.push(Note {
                                    id: nid,
                                    pitch: k,
                                    start_beat,
                                    duration_beats: dur,
                                    velocity: start_vel,
                                });
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        // Flush any unclosed notes
        for ((_, k), (start_tick, start_vel)) in active_notes {
            let start_beat = start_tick as f64 / tpq;
            let nid = project.alloc_id();
            notes.push(Note {
                id: nid,
                pitch: k,
                start_beat,
                duration_beats: 0.5,
                velocity: start_vel,
            });
        }

        if notes.is_empty() {
            continue;
        }

        notes.sort_by(|a, b| a.start_beat.total_cmp(&b.start_beat));
        let max_end = notes
            .iter()
            .map(|n| n.start_beat + n.duration_beats)
            .fold(4.0_f64, f64::max);
        let pat_len = (max_end / 4.0).ceil().max(1.0) * 4.0;

        let display_name = track_name.unwrap_or_else(|| format!("Track {}", project.tracks.len() + 1));
        let pat_id = project.alloc_id();
        let mut pat = Pattern::new(pat_id, format!("{display_name} Pat"), pat_len);
        pat.notes = notes;
        project.patterns.push(pat);

        // Pick sensible instrument based on channel/name/average pitch
        let avg_pitch: f64 = project
            .patterns
            .last()
            .map(|pt| {
                pt.notes.iter().map(|n| n.pitch as f64).sum::<f64>() / pt.notes.len().max(1) as f64
            })
            .unwrap_or(60.0);
        let lower_name = display_name.to_lowercase();
        let instrument = if is_percussion || lower_name.contains("drum") || lower_name.contains("kick")
        {
            InstrumentKind::Sampler(SamplerParams::drum(BuiltinDrum::Kick, None))
        } else if lower_name.contains("bass") || avg_pitch < 48.0 {
            InstrumentKind::PrismSynth(PrismSynthParams::preset_truckin_bass())
        } else if lower_name.contains("pad") || lower_name.contains("string") {
            InstrumentKind::PrismSynth(PrismSynthParams::preset_pumpkin_pad())
        } else if lower_name.contains("piano") || lower_name.contains("ep") || lower_name.contains("key") {
            InstrumentKind::PrismSynth(PrismSynthParams::preset_moonlight_ep())
        } else {
            let preset = presets[t_idx % presets.len()].clone();
            InstrumentKind::PrismSynth(preset)
        };

        let color = TRACK_PALETTE[project.tracks.len() % TRACK_PALETTE.len()];
        let clip_id = project.alloc_id();
        let track_id = project.alloc_id();
        project.tracks.push(Track {
            id: track_id,
            name: display_name,
            color,
            instrument,
            volume: 0.78,
            pan: 0.0,
            mute: false,
            solo: false,
            fx: crate::TrackFxParams::default(),
            clips: vec![PlaylistClip {
                id: clip_id,
                pattern_id: pat_id,
                start_beat: 0.0,
                length_beats: pat_len,
            }],
        });
    }

    if project.tracks.is_empty() {
        return Ok(Project::new_empty());
    }

    project.loop_end_beat = project.total_beats();
    Ok(project)
}

/// Export the full Project Playlist arrangement to a Standard MIDI File (`.mid`).
pub fn export_midi_file(project: &Project, path: &Path) -> Result<()> {
    let tpq: u16 = 480;
    let mut smf = Smf::new(Header::new(
        Format::Parallel,
        Timing::Metrical(u15::new(tpq)),
    ));

    // Track 0: tempo & time signature meta track
    let us_per_beat = (60_000_000.0 / project.bpm.max(20.0)).round() as u32;
    let den_pow = (project.time_sig_den as f32).log2().round().max(0.0) as u8;
    let meta_track = vec![
        TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Meta(MetaMessage::Tempo(u24::new(us_per_beat.min(0x00FF_FFFF)))),
        },
        TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Meta(MetaMessage::TimeSignature(
                project.time_sig_num,
                den_pow,
                24,
                8,
            )),
        },
        TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
        },
    ];
    smf.tracks.push(meta_track);

    for (idx, track) in project.tracks.iter().enumerate() {
        let mut raw_events: Vec<(u64, MidiMessage)> = Vec::new();
        for clip in &track.clips {
            if let Some(pat) = project.pattern(clip.pattern_id) {
                let pat_len = pat.length_beats.max(0.25);
                let mut offset = 0.0;
                while offset < clip.length_beats - 1e-6 {
                    for note in &pat.notes {
                        let rel_start = offset + note.start_beat;
                        if rel_start >= clip.length_beats - 1e-6 {
                            continue;
                        }
                        let abs_start = clip.start_beat + rel_start;
                        let clipped_dur = note.duration_beats.min(clip.length_beats - rel_start);
                        let abs_end = abs_start + clipped_dur.max(0.01);
                        let start_tick = (abs_start * tpq as f64).round() as u64;
                        let end_tick = ((abs_end * tpq as f64).round() as u64).max(start_tick + 1);
                        let key = u7::new(note.pitch.min(127));
                        let vel = u7::new((note.velocity * 127.0).round().clamp(1.0, 127.0) as u8);
                        raw_events.push((start_tick, MidiMessage::NoteOn { key, vel }));
                        raw_events.push((end_tick, MidiMessage::NoteOff { key, vel: u7::new(0) }));
                    }
                    offset += pat_len;
                }
            }
        }

        raw_events.sort_by_key(|(tick, msg)| {
            let order = match msg {
                MidiMessage::NoteOff { .. } => 0,
                _ => 1,
            };
            (*tick, order)
        });

        let ch = match track.instrument {
            InstrumentKind::Sampler(_) => u4::new(9),
            InstrumentKind::VstPlugin(ref v) if v.is_drum_kit => u4::new(9),
            InstrumentKind::PrismSynth(_) | InstrumentKind::VstPlugin(_) => {
                let mut c = (idx % 15) as u8;
                if c >= 9 {
                    c += 1;
                }
                u4::new(c)
            }
        };

        let mut midi_track = Vec::with_capacity(raw_events.len() + 2);
        let mut last_tick = 0u64;
        for (tick, message) in raw_events {
            let delta = tick.saturating_sub(last_tick).min(0x0FFF_FFFF) as u32;
            last_tick = tick;
            midi_track.push(TrackEvent {
                delta: u28::new(delta),
                kind: TrackEventKind::Midi { channel: ch, message },
            });
        }
        midi_track.push(TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
        });
        smf.tracks.push(midi_track);
    }

    let mut out = Vec::new();
    smf.write(&mut out).map_err(|e| anyhow!("MIDI write error: {e}"))?;
    std::fs::write(path, out)
        .with_context(|| format!("Failed to write MIDI file {}", path.display()))?;
    Ok(())
}
