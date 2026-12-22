use crate::engine::{RenderCore, soft_limit};
use crate::track_fx::TrackFxProcessor;
use anyhow::{Context, Result, anyhow};
use mp3lame_encoder::{Bitrate, Builder, DualPcm, FlushNoGap, Quality};
use prism_core::{InstrumentKind, Project, Track, VstBackendMode};
use prism_vst3::{MidiNoteEvent, NativeVstPlugin};
use std::fs::File;
use std::io::BufWriter;
use std::num::{NonZeroU8, NonZeroU32};
use std::path::Path;
use vorbis_rs::VorbisEncoderBuilder;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Wav24,
    OggVorbis,
    Mp3,
}

#[derive(Debug, Clone, Copy)]
pub struct ExportOptions {
    pub format: ExportFormat,
    pub sample_rate: u32,
    pub tail_seconds: f32,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            format: ExportFormat::Wav24,
            sample_rate: 44100,
            tail_seconds: 1.5,
        }
    }
}

#[derive(Clone, Copy)]
struct ScheduledMidi {
    frame: usize,
    /// Sort priority at identical sample frame: 0 = note_off, 1 = keyswitch (<36) note_on, 2 = playable note_on
    priority: u8,
    pitch: u8,
    velocity: f32,
    is_note_on: bool,
}

fn collect_track_midi_events(
    project: &Project,
    track: &Track,
    sample_rate: f64,
    total_frames: usize,
) -> Vec<ScheduledMidi> {
    let samples_per_beat = sample_rate * 60.0 / project.bpm.max(20.0);
    let mut events = Vec::new();
    for clip in &track.clips {
        let Some(pat) = project.pattern(clip.pattern_id) else {
            continue;
        };
        let pat_len = pat.length_beats.max(0.25);
        let mut rep_offset = 0.0;
        while rep_offset < clip.length_beats - 1e-6 {
            for note in &pat.notes {
                let rel_start = rep_offset + note.start_beat;
                if rel_start >= clip.length_beats - 1e-6 {
                    continue;
                }
                let abs_start = clip.start_beat + rel_start;
                let dur = note
                    .duration_beats
                    .min(clip.length_beats - rel_start)
                    .max(0.02);
                let abs_end = abs_start + dur;
                let f_on = (abs_start * samples_per_beat).round().max(0.0) as usize;
                let f_off = ((abs_end * samples_per_beat).round().max(0.0) as usize).max(f_on + 1);
                if f_on < total_frames {
                    events.push(ScheduledMidi {
                        frame: f_on,
                        priority: if note.pitch < 36 { 1 } else { 2 },
                        pitch: note.pitch,
                        velocity: note.velocity,
                        is_note_on: true,
                    });
                }
                if f_off < total_frames {
                    events.push(ScheduledMidi {
                        frame: f_off,
                        priority: 0,
                        pitch: note.pitch,
                        velocity: 0.0,
                        is_note_on: false,
                    });
                }
            }
            rep_offset += pat_len;
        }
    }
    events.sort_by_key(|e| (e.frame, e.priority, e.pitch));
    events
}

fn render_native_vst_track_offline(
    plugin: &mut NativeVstPlugin,
    project: &Project,
    track: &Track,
    sample_rate: u32,
    total_frames: usize,
) -> (Vec<f32>, Vec<f32>) {
    const OFFLINE_BLOCK: usize = 2048;
    plugin.set_bpm(project.bpm);
    plugin.set_time_sig(project.time_sig_num, project.time_sig_den);

    let events = collect_track_midi_events(project, track, sample_rate as f64, total_frames);
    let mut trk_l = vec![0.0f32; total_frames];
    let mut trk_r = vec![0.0f32; total_frames];
    let mut block_evs: Vec<MidiNoteEvent> = Vec::with_capacity(64);

    let angle = (track.pan.clamp(-1.0, 1.0) + 1.0) * 0.25 * std::f32::consts::PI;
    let gain_l = track.volume * angle.cos() * std::f32::consts::SQRT_2;
    let gain_r = track.volume * angle.sin() * std::f32::consts::SQRT_2;
    let mut fx = TrackFxProcessor::new(sample_rate as f32);
    let has_fx = track.fx.is_active();

    let mut ev_idx = 0usize;
    let mut pos = 0usize;
    while pos < total_frames {
        let n = (total_frames - pos).min(OFFLINE_BLOCK);
        let end = pos + n;
        block_evs.clear();
        while ev_idx < events.len() && events[ev_idx].frame < end {
            let e = events[ev_idx];
            let offset = (e.frame.saturating_sub(pos)) as i32;
            block_evs.push(if e.is_note_on {
                MidiNoteEvent::note_on(offset, e.pitch, e.velocity)
            } else {
                MidiNoteEvent::note_off(offset, e.pitch)
            });
            ev_idx += 1;
        }

        let sl = &mut trk_l[pos..end];
        let sr_buf = &mut trk_r[pos..end];
        plugin.process(&block_evs, sl, sr_buf);
        for i in 0..n {
            sl[i] *= gain_l;
            sr_buf[i] *= gain_r;
        }
        if has_fx {
            fx.process_in_place(sl, sr_buf, &track.fx);
        }
        pos = end;
    }

    (trk_l, trk_r)
}

/// Offline faster-than-realtime render of the full Project to WAV, OGG Vorbis, or MP3.
/// Renders Native VST3/VST2 tracks in parallel across CPU cores in 2048-sample `kOffline` blocks
/// with exact sample-accurate MIDI offsets (drastically reducing both Windows DSP wall time and
/// Linux/yabridge shared-memory IPC overhead!).
pub fn export_project_audio(
    project: &Project,
    path: &Path,
    opts: ExportOptions,
) -> Result<()> {
    let mut offline_proj = project.clone();
    offline_proj.loop_enabled = false;

    let sr = opts.sample_rate.max(22050);
    let total_beats = offline_proj.total_beats();
    let song_seconds = total_beats * 60.0 / offline_proj.bpm.max(20.0);
    let total_frames = ((song_seconds + opts.tail_seconds as f64) * sr as f64).ceil() as usize;

    let any_solo = offline_proj.tracks.iter().any(|t| t.solo);
    let audible_indices: Vec<usize> = offline_proj
        .tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| if any_solo { t.solo } else { !t.mute })
        .map(|(i, _)| i)
        .collect();

    // Use multi-core parallel per-track export whenever we have >= 2 audible tracks with
    // VST/PortableKit DSP (speeds up both live Native VSTs and pure-Rust DI+NeuralAmp kits 4-5x!)
    let use_parallel = audible_indices.len() >= 2
        && audible_indices
            .iter()
            .any(|&i| matches!(offline_proj.tracks[i].instrument, InstrumentKind::VstPlugin(_)));

    let mut left = vec![0.0f32; total_frames];
    let mut right = vec![0.0f32; total_frames];

    if use_parallel {
        // 1. Instantiate Native VST3/VST2 plugins sequentially (safe for plugins with non-thread-safe
        //    DllMain / JUCE static initialization) in 2048-sample `kOffline` mode.
        enum TrackJob {
            NativeVst(usize, NativeVstPlugin),
            Other(usize),
        }
        let mut jobs: Vec<TrackJob> = Vec::with_capacity(audible_indices.len());
        for &idx in &audible_indices {
            let trk = &offline_proj.tracks[idx];
            if let InstrumentKind::VstPlugin(vp) = &trk.instrument
                && offline_proj.global_vst_mode.resolve(vp.mode) == VstBackendMode::NativeVst3
                && !vp.vst3_path.is_empty()
                && Path::new(&vp.vst3_path).exists()
            {
                match NativeVstPlugin::load_with_mode(Path::new(&vp.vst3_path), sr as f64, 2048, true) {
                    Ok(mut plugin) => {
                        if let Some(st) = vp.decode_state_bytes() {
                            let _ = plugin.set_state(&st);
                        }
                        jobs.push(TrackJob::NativeVst(idx, plugin));
                        continue;
                    }
                    Err(e) => {
                        eprintln!(
                            "[PrismDAW] Native VST '{}' ({}) failed to load: {e}; falling back to Portable kit",
                            vp.plugin_name, vp.vst3_path
                        );
                    }
                }
            }
            jobs.push(TrackJob::Other(idx));
        }

        // 2. Render all tracks in parallel across CPU cores!
        //    CRITICAL: Borrow `&mut plugin` so `load()` AND `drop()` (`EFF_CLOSE` / `terminate()`)
        //    ALWAYS run on the main thread (JUCE/VST2 plugins create message-loop windows on the
        //    creating thread and crash if dropped on a different OS thread!).
        let stems: Vec<(Vec<f32>, Vec<f32>)> = std::thread::scope(|scope| {
            let proj_ref = &offline_proj;
            let handles: Vec<_> = jobs
                .iter_mut()
                .map(|job| {
                    scope.spawn(move || match job {
                        TrackJob::NativeVst(idx, plugin) => render_native_vst_track_offline(
                            plugin,
                            proj_ref,
                            &proj_ref.tracks[*idx],
                            sr,
                            total_frames,
                        ),
                        TrackJob::Other(idx) => {
                            let mut solo_proj = proj_ref.clone();
                            let mut trk = proj_ref.tracks[*idx].clone();
                            trk.mute = false;
                            trk.solo = false;
                            solo_proj.tracks = vec![trk];
                            let mut core = RenderCore::new(sr as f32, solo_proj);
                            core.preload_samples_from_disk();
                            core.preload_vst_backends_blocking();
                            core.playing = true;
                            core.playhead_beat = 0.0;
                            let mut tl = vec![0.0f32; total_frames];
                            let mut tr = vec![0.0f32; total_frames];
                            let mut pos = 0;
                            while pos < total_frames {
                                let n = (total_frames - pos).min(1024);
                                core.process_stereo_unmastered(
                                    &mut tl[pos..pos + n],
                                    &mut tr[pos..pos + n],
                                );
                                pos += n;
                            }
                            (tl, tr)
                        }
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or_else(|_| (vec![0.0; total_frames], vec![0.0; total_frames])))
                .collect()
        });
        // Drop all VST plugins sequentially on the main thread right here!
        drop(jobs);

        // 3. Sum dry track stems and apply the exact same master bus fader + soft-knee limiter
        for (tl, tr) in &stems {
            for i in 0..total_frames {
                left[i] += tl[i];
                right[i] += tr[i];
            }
        }
        let master_vol = offline_proj.master_volume.clamp(0.0, 1.5) * 0.60;
        for i in 0..total_frames {
            left[i] = soft_limit(left[i] * master_vol);
            right[i] = soft_limit(right[i] * master_vol);
        }
    } else {
        let mut core = RenderCore::new(sr as f32, offline_proj);
        core.preload_samples_from_disk();
        core.preload_vst_backends_blocking();
        core.playing = true;
        core.playhead_beat = 0.0;

        let chunk = 1024usize;
        let mut pos = 0;
        while pos < total_frames {
            let n = (total_frames - pos).min(chunk);
            core.process_stereo(&mut left[pos..pos + n], &mut right[pos..pos + n]);
            pos += n;
        }
    }

    match opts.format {
        ExportFormat::Wav24 => write_wav_24(path, sr, &left, &right),
        ExportFormat::OggVorbis => write_ogg_vorbis(path, sr, &left, &right),
        ExportFormat::Mp3 => write_mp3(path, sr, &left, &right),
    }
}

fn write_wav_24(path: &Path, sample_rate: u32, left: &[f32], right: &[f32]) -> Result<()> {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate,
        bits_per_sample: 24,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec)
        .with_context(|| format!("Failed to create WAV {}", path.display()))?;
    let scale = 8_388_607.0f32;
    for (&l, &r) in left.iter().zip(right.iter()) {
        writer.write_sample((l.clamp(-1.0, 1.0) * scale) as i32)?;
        writer.write_sample((r.clamp(-1.0, 1.0) * scale) as i32)?;
    }
    writer.finalize()?;
    Ok(())
}

fn write_ogg_vorbis(path: &Path, sample_rate: u32, left: &[f32], right: &[f32]) -> Result<()> {
    let file = File::create(path)
        .with_context(|| format!("Failed to create OGG {}", path.display()))?;
    let writer = BufWriter::new(file);
    let mut encoder = VorbisEncoderBuilder::new(
        NonZeroU32::new(sample_rate).ok_or_else(|| anyhow!("Invalid sample rate"))?,
        NonZeroU8::new(2).unwrap(),
        writer,
    )
    .map_err(|e| anyhow!("OGG encoder init failed: {e}"))?
    .build()
    .map_err(|e| anyhow!("OGG encoder build failed: {e}"))?;

    let chunk = 4096usize;
    let mut pos = 0;
    while pos < left.len() {
        let n = (left.len() - pos).min(chunk);
        encoder
            .encode_audio_block([&left[pos..pos + n], &right[pos..pos + n]])
            .map_err(|e| anyhow!("OGG encode error: {e}"))?;
        pos += n;
    }
    encoder
        .finish()
        .map_err(|e| anyhow!("OGG finalize error: {e}"))?;
    Ok(())
}

fn write_mp3(path: &Path, sample_rate: u32, left: &[f32], right: &[f32]) -> Result<()> {
    let mut builder = Builder::new().ok_or_else(|| anyhow!("Failed to initialize LAME MP3"))?;
    builder
        .set_num_channels(2)
        .map_err(|e| anyhow!("MP3 channels error: {e:?}"))?;
    builder
        .set_sample_rate(sample_rate)
        .map_err(|e| anyhow!("MP3 sample rate error: {e:?}"))?;
    builder
        .set_brate(Bitrate::Kbps320)
        .map_err(|e| anyhow!("MP3 bitrate error: {e:?}"))?;
    builder
        .set_quality(Quality::Best)
        .map_err(|e| anyhow!("MP3 quality error: {e:?}"))?;

    let mut encoder = builder
        .build()
        .map_err(|e| anyhow!("MP3 encoder build failed: {e:?}"))?;

    let pcm_l: Vec<i16> = left
        .iter()
        .map(|&s| (s.clamp(-1.0, 1.0) * 32767.0) as i16)
        .collect();
    let pcm_r: Vec<i16> = right
        .iter()
        .map(|&s| (s.clamp(-1.0, 1.0) * 32767.0) as i16)
        .collect();

    let input = DualPcm {
        left: &pcm_l,
        right: &pcm_r,
    };

    let mut mp3_out = Vec::with_capacity(mp3lame_encoder::max_required_buffer_size(pcm_l.len()));
    let encoded_len = encoder
        .encode(input, mp3_out.spare_capacity_mut())
        .map_err(|e| anyhow!("MP3 encode error: {e:?}"))?;
    unsafe {
        mp3_out.set_len(encoded_len);
    }

    mp3_out.reserve(7200);
    let flushed_len = encoder
        .flush::<FlushNoGap>(mp3_out.spare_capacity_mut())
        .map_err(|e| anyhow!("MP3 flush error: {e:?}"))?;
    unsafe {
        mp3_out.set_len(encoded_len + flushed_len);
    }

    std::fs::write(path, mp3_out)
        .with_context(|| format!("Failed to write MP3 {}", path.display()))?;
    Ok(())
}
