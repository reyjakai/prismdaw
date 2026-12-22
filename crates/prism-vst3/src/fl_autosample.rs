use crate::kit::{KitRegion, PrismKit, detect_sustain_loop};
use anyhow::{Context, Result, anyhow};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Native FL Studio generators that can be auto-sampled cleanly via Image-Line's official
/// `FL64.exe /R /Ewav` batch rendering CLI.
pub const FL_NATIVE_GENERATORS: &[&str] = &[
    "harmor",
    "sytrus",
    "harmless",
    "flex",
    "sawer",
    "sakura",
    "ogun",
    "toxic biohazard",
    "poizone",
    "morphine",
    "gms",
    "3x osc",
    "fl keys",
    "autogun",
    "simsynth",
    "wasp",
    "kepler",
];

pub fn is_fl_native_generator(plugin_name: &str) -> bool {
    let low = plugin_name.trim().to_ascii_lowercase();
    !low.is_empty() && FL_NATIVE_GENERATORS.iter().any(|&g| low == g || low.contains(g))
}

/// Deterministic lowercase ASCII filename slug (`"Invasion of pumpkins #2"` -> `"invasion_of_pumpkins_2"`).
pub fn slugify(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_us = true;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_us = false;
        } else if !last_us {
            out.push('_');
            last_us = true;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() {
        "preset".to_string()
    } else {
        out
    }
}

/// Canonical `.prismkit` filename stem for an FL-native generator channel
/// (delegates to `prism_core::flp::canonical_kit_slug` so capture and import always match!).
pub fn fl_native_kit_slug(plugin_name: &str, channel_name: &str) -> String {
    prism_core::flp::canonical_kit_slug(plugin_name, channel_name)
}

/// Locate an installed, licensed FL Studio `FL64.exe` binary on Windows.
pub fn find_fl64_exe() -> Option<PathBuf> {
    let candidates = [
        r"C:\Program Files\Image-Line\FL Studio 2026\FL64.exe",
        r"C:\Program Files\Image-Line\FL Studio 2025\FL64.exe",
        r"C:\Program Files\Image-Line\FL Studio 2024\FL64.exe",
        r"C:\Program Files\Image-Line\FL Studio 21\FL64.exe",
        r"C:\Program Files\Image-Line\FL Studio 20\FL64.exe",
    ];
    candidates
        .into_iter()
        .map(PathBuf::from)
        .find(|p| p.exists())
}

#[derive(Debug, Clone)]
pub struct FlNativeChannelInfo {
    pub ch_idx: u16,
    pub name: String,
    pub plugin_name: String,
    pub used_notes: Vec<u8>,
    pub max_dur_beats: f64,
    pub avg_velocity: u8,
}

#[derive(Debug, Clone)]
pub struct FlpNativeScan {
    pub bpm: f64,
    pub ppq: u16,
    pub channels: Vec<FlNativeChannelInfo>,
}

fn decode_fl_string(chunk: &[u8]) -> String {
    if chunk.len() >= 2 && chunk[1] == 0 {
        let u16s: Vec<u16> = chunk
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        String::from_utf16_lossy(&u16s)
            .trim_end_matches('\0')
            .to_string()
    } else {
        String::from_utf8_lossy(chunk)
            .trim_end_matches('\0')
            .to_string()
    }
}

fn read_varint(data: &[u8], pos: &mut usize) -> usize {
    let mut len = 0usize;
    let mut shift = 0u32;
    while *pos < data.len() {
        let b = data[*pos];
        *pos += 1;
        len |= ((b & 0x7F) as usize) << shift;
        if (b & 0x80) == 0 {
            break;
        }
        shift += 7;
    }
    len
}

fn write_varint(out: &mut Vec<u8>, mut val: usize) {
    loop {
        let mut b = (val & 0x7F) as u8;
        val >>= 7;
        if val != 0 {
            b |= 0x80;
        }
        out.push(b);
        if val == 0 {
            break;
        }
    }
}

/// Inspect an `.flp` file and return all native FL Studio generator channels (Harmor, Sytrus, FLEX, etc.)
/// together with their actual pitch ranges and note durations.
pub fn inspect_flp_native_channels(flp_path: &Path) -> Result<FlpNativeScan> {
    let data = std::fs::read(flp_path)
        .with_context(|| format!("Failed to read FLP {}", flp_path.display()))?;
    if data.len() < 22 || &data[0..4] != b"FLhd" {
        return Err(anyhow!("Not a valid FL Studio .flp file"));
    }
    let ppq = u16::from_le_bytes([data[12], data[13]]).max(1);
    let dt_pos = data
        .windows(4)
        .position(|w| w == b"FLdt")
        .ok_or_else(|| anyhow!("Missing FLdt chunk"))?;
    let mut pos = dt_pos + 8;
    let end = data.len();

    let mut bpm = 140.0f64;
    let mut cur_ch: u16 = 0;
    let mut in_mixer = false;
    let mut names: HashMap<u16, String> = HashMap::new();
    let mut plugins: HashMap<u16, String> = HashMap::new();
    let mut notes_map: HashMap<u16, BTreeSet<u8>> = HashMap::new();
    let mut max_dur_map: HashMap<u16, f64> = HashMap::new();
    let mut vel_sum: HashMap<u16, (u64, u64)> = HashMap::new();

    while pos < end {
        let ev = data[pos];
        pos += 1;
        if ev < 64 {
            if pos >= end {
                break;
            }
            pos += 1;
        } else if ev < 128 {
            if pos + 2 > end {
                break;
            }
            let val = u16::from_le_bytes([data[pos], data[pos + 1]]);
            pos += 2;
            if ev == 64 && !in_mixer {
                cur_ch = val;
            }
        } else if ev < 192 {
            if pos + 4 > end {
                break;
            }
            let val = u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
            pos += 4;
            if ev == 156 && val > 0 {
                bpm = (val as f64 / 1000.0).clamp(20.0, 522.0);
            }
        } else {
            let len = read_varint(&data, &mut pos);
            if pos + len > end {
                break;
            }
            let chunk = &data[pos..pos + len];
            pos += len;

            if ev == 236 {
                in_mixer = true;
            } else if ev == 201 && !in_mixer {
                let s = decode_fl_string(chunk);
                if !s.is_empty() {
                    plugins.entry(cur_ch).or_insert(s);
                }
            } else if ev == 203 && !in_mixer {
                let s = decode_fl_string(chunk);
                if !s.is_empty() {
                    names.insert(cur_ch, s);
                }
            } else if ev == 224 {
                for rec in chunk.chunks_exact(24) {
                    let rack_ch = u16::from_le_bytes([rec[6], rec[7]]);
                    let dur_ticks = u32::from_le_bytes([rec[8], rec[9], rec[10], rec[11]]) as f64;
                    let key = u16::from_le_bytes([rec[12], rec[13]]).min(127) as u8;
                    let vel = rec[21];
                    notes_map.entry(rack_ch).or_default().insert(key);
                    let dur_beats = dur_ticks / ppq as f64;
                    let md = max_dur_map.entry(rack_ch).or_insert(0.0);
                    if dur_beats > *md {
                        *md = dur_beats;
                    }
                    let vs = vel_sum.entry(rack_ch).or_insert((0, 0));
                    vs.0 += vel as u64;
                    vs.1 += 1;
                }
            }
        }
    }

    let mut ch_ids: Vec<u16> = plugins.keys().copied().collect();
    ch_ids.sort();
    let mut channels = Vec::new();
    for ch_idx in ch_ids {
        let plugin_name = plugins.get(&ch_idx).cloned().unwrap_or_default();
        if !is_fl_native_generator(&plugin_name) {
            continue;
        }
        let name = names
            .get(&ch_idx)
            .cloned()
            .unwrap_or_else(|| format!("{plugin_name} {}", ch_idx + 1));
        let used_notes: Vec<u8> = notes_map
            .get(&ch_idx)
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default();
        let max_dur_beats = max_dur_map.get(&ch_idx).copied().unwrap_or(2.0);
        let avg_velocity = vel_sum
            .get(&ch_idx)
            .filter(|(_, c)| *c > 0)
            .map(|(s, c)| ((s / c) as u8).clamp(40, 127))
            .unwrap_or(100);
        channels.push(FlNativeChannelInfo {
            ch_idx,
            name,
            plugin_name,
            used_notes,
            max_dur_beats,
            avg_velocity,
        });
    }

    Ok(FlpNativeScan { bpm, ppq, channels })
}

/// Build the exact sorted list of MIDI notes to capture for a channel:
/// every single note actually played in the song (0 semitones shift!) plus 2-semitone fill
/// extending ±4 semitones so Piano Roll edits also sound crisp.
pub fn plan_capture_notes(ch: &FlNativeChannelInfo) -> Vec<u8> {
    let mut set = BTreeSet::new();
    for &n in &ch.used_notes {
        set.insert(n);
    }
    let (lo, hi) = if let (Some(&mn), Some(&mx)) = (set.first(), set.last()) {
        (mn.saturating_sub(4).max(24), (mx + 4).min(96))
    } else {
        (36, 84)
    };
    let mut n = lo;
    while n <= hi {
        set.insert(n);
        n = n.saturating_add(2);
    }
    set.into_iter().collect()
}

/// Surgically rewrite a source `.flp` into a solo auto-sample `.flp` for `target_ch`:
/// - Preserves the exact binary FL header, tempo (keeping Harmor's tempo-synced LFOs/delays locked!),
///   and `target_ch`'s exact binary `ev == 213` plugin state.
/// - Forces Pattern mode (`ev == 23` -> `0`) on Pattern 1 (`ev == 65` -> `1`).
/// - Normalizes `target_ch` rack pan/vol (`ev == 219`) to centered unity (`pan=6400, vol=10000`)
///   for clean full-headroom 16-bit capture.
/// - Replaces Pattern 1's `ev == 224` notes with the timed chromatic note sequence on `target_ch`
///   (and clears all other patterns' notes & playlist so only `target_ch` makes sound).
pub fn build_solo_autosample_flp(
    src_flp: &[u8],
    target_ch: u16,
    notes: &[u8],
    velocity: u8,
    hold_beats: u32,
    slot_beats: u32,
) -> Result<Vec<u8>> {
    if src_flp.len() < 22 || &src_flp[0..4] != b"FLhd" {
        return Err(anyhow!("Invalid FLP header"));
    }
    let ppq = u16::from_le_bytes([src_flp[12], src_flp[13]]).max(1) as u32;
    let dt_pos = src_flp
        .windows(4)
        .position(|w| w == b"FLdt")
        .ok_or_else(|| anyhow!("Missing FLdt chunk"))?;

    // Build Pattern 1's 24-byte note records
    let mut pat1_notes = Vec::with_capacity(notes.len() * 24);
    for (i, &key) in notes.iter().enumerate() {
        let start_ticks = (i as u32) * slot_beats * ppq;
        let dur_ticks = hold_beats * ppq;
        pat1_notes.extend_from_slice(&start_ticks.to_le_bytes()); // 0..4 pos
        pat1_notes.extend_from_slice(&16384u16.to_le_bytes()); // 4..6 flags
        pat1_notes.extend_from_slice(&target_ch.to_le_bytes()); // 6..8 rack_ch
        pat1_notes.extend_from_slice(&dur_ticks.to_le_bytes()); // 8..12 dur
        pat1_notes.extend_from_slice(&(key as u16).to_le_bytes()); // 12..14 key
        pat1_notes.extend_from_slice(&0u16.to_le_bytes()); // 14..16 group
        pat1_notes.push(120); // 16 finep (center)
        pat1_notes.push(0); // 17 u1
        pat1_notes.push(64); // 18 rel
        pat1_notes.push(0); // 19 midi ch
        pat1_notes.push(64); // 20 pan (center)
        pat1_notes.push(velocity.clamp(1, 127)); // 21 vel
        pat1_notes.push(128); // 22 modx
        pat1_notes.push(128); // 23 mody
    }

    let mut pos = dt_pos + 8;
    let end = src_flp.len();
    let mut dt_out = Vec::with_capacity(src_flp.len());

    let mut cur_ch: u16 = u16::MAX;
    let mut cur_pat: u16 = 0;
    let mut in_mixer = false;
    let mut wrote_pat1_notes = false;

    while pos < end {
        let ev = src_flp[pos];
        pos += 1;
        if ev < 64 {
            if pos >= end {
                break;
            }
            let mut val = src_flp[pos];
            pos += 1;
            if ev == 23 && !in_mixer {
                // FLP_PlayListMode -> force Pattern mode (0)
                val = 0;
            } else if ev == 0 && !in_mixer && cur_ch == target_ch {
                // Ensure target channel is enabled/unmuted
                val = 1;
            }
            dt_out.push(ev);
            dt_out.push(val);
        } else if ev < 128 {
            if pos + 2 > end {
                break;
            }
            let val = u16::from_le_bytes([src_flp[pos], src_flp[pos + 1]]);
            pos += 2;
            if ev == 64 && !in_mixer {
                cur_ch = val;
            } else if ev == 65 {
                cur_pat = val;
            }
            dt_out.push(ev);
            dt_out.extend_from_slice(&val.to_le_bytes());
        } else if ev < 192 {
            if pos + 4 > end {
                break;
            }
            let slice = &src_flp[pos..pos + 4];
            pos += 4;
            dt_out.push(ev);
            dt_out.extend_from_slice(slice);
        } else {
            let len = read_varint(src_flp, &mut pos);
            if pos + len > end {
                break;
            }
            let chunk = &src_flp[pos..pos + len];
            pos += len;

            if ev == 236 {
                in_mixer = true;
            }

            if ev == 219 && !in_mixer && cur_ch == target_ch && chunk.len() >= 8 {
                // FLP_BasicChanParams: normalize pan=6400 (center), vol=7000 (~-4.5 dB below default
                // 10000 so loud sub-bass Harmor presets NEVER clip FL64's 16-bit WAV export!)
                let mut patched = chunk.to_vec();
                patched[0..4].copy_from_slice(&6400i32.to_le_bytes());
                patched[4..8].copy_from_slice(&7000i32.to_le_bytes());
                dt_out.push(ev);
                write_varint(&mut dt_out, patched.len());
                dt_out.extend_from_slice(&patched);
            } else if ev == 224 {
                // Replace Pattern 1 notes with our auto-sample grid; clear all other patterns
                dt_out.push(ev);
                if cur_pat == 1 && !wrote_pat1_notes {
                    write_varint(&mut dt_out, pat1_notes.len());
                    dt_out.extend_from_slice(&pat1_notes);
                    wrote_pat1_notes = true;
                } else {
                    write_varint(&mut dt_out, 0);
                }
            } else if ev == 233 {
                // Clear playlist items
                dt_out.push(ev);
                write_varint(&mut dt_out, 0);
            } else {
                dt_out.push(ev);
                write_varint(&mut dt_out, chunk.len());
                dt_out.extend_from_slice(chunk);
            }
        }
    }

    if !wrote_pat1_notes {
        dt_out.push(65);
        dt_out.extend_from_slice(&1u16.to_le_bytes());
        dt_out.push(224);
        write_varint(&mut dt_out, pat1_notes.len());
        dt_out.extend_from_slice(&pat1_notes);
    }

    let mut out = Vec::with_capacity(dt_pos + 8 + dt_out.len());
    out.extend_from_slice(&src_flp[0..dt_pos]);
    out.extend_from_slice(b"FLdt");
    out.extend_from_slice(&(dt_out.len() as u32).to_le_bytes());
    out.extend_from_slice(&dt_out);
    Ok(out)
}

fn read_wav_stereo_f32(wav_path: &Path) -> Result<(u32, Vec<f32>, Vec<f32>)> {
    let raw = std::fs::read(wav_path)
        .with_context(|| format!("Failed to read rendered WAV {}", wav_path.display()))?;
    if raw.len() < 44 || &raw[0..4] != b"RIFF" || &raw[8..12] != b"WAVE" {
        return Err(anyhow!("Invalid WAV header in {}", wav_path.display()));
    }
    let mut pos = 12usize;
    let mut audio_fmt = 0u16;
    let mut num_ch = 0u16;
    let mut sr = 44100u32;
    let mut bps = 16u16;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= raw.len() {
        let cid = &raw[pos..pos + 4];
        let csz = u32::from_le_bytes([raw[pos + 4], raw[pos + 5], raw[pos + 6], raw[pos + 7]])
            as usize;
        let body_start = pos + 8;
        let body_end = (body_start + csz).min(raw.len());
        if cid == b"fmt " && body_end - body_start >= 16 {
            let b = &raw[body_start..body_end];
            audio_fmt = u16::from_le_bytes([b[0], b[1]]);
            num_ch = u16::from_le_bytes([b[2], b[3]]);
            sr = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
            bps = u16::from_le_bytes([b[14], b[15]]);
        } else if cid == b"data" {
            data_slice = Some(&raw[body_start..body_end]);
        }
        pos = body_start + csz + (csz & 1);
    }

    let data = data_slice.ok_or_else(|| anyhow!("Missing WAV data chunk"))?;
    let ch = (num_ch as usize).max(1);
    let bytes_per_sample = (bps as usize / 8).max(1);
    let stride = ch * bytes_per_sample;
    let frames = data.len() / stride;
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);

    let decode = |slice: &[u8]| -> f32 {
        match (audio_fmt, bps) {
            (1, 16) => i16::from_le_bytes([slice[0], slice[1]]) as f32 / 32768.0,
            (1, 24) => {
                let v = ((slice[0] as i32) | ((slice[1] as i32) << 8) | ((slice[2] as i32) << 16))
                    << 8
                    >> 8;
                v as f32 / 8_388_608.0
            }
            (3, 32) => f32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]),
            (1, 32) => {
                i32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]) as f32 / 2_147_483_648.0
            }
            _ => 0.0,
        }
    };

    for f in 0..frames {
        let base = f * stride;
        let l = decode(&data[base..base + bytes_per_sample]);
        let r = if ch >= 2 {
            decode(&data[base + bytes_per_sample..base + 2 * bytes_per_sample])
        } else {
            l
        };
        left.push(l);
        right.push(r);
    }
    Ok((sr, left, right))
}

/// Slice a rendered `FL64.exe /R /Ewav` chromatic note grid WAV into a zero-dependency `.prismkit`
/// with exact zero-crossing sustain loops and auto-measured natural release time!
pub fn slice_fl64_wav_to_prismkit(
    wav_path: &Path,
    kit_name: &str,
    source_plugin: &str,
    notes: &[u8],
    capture_velocity: u8,
    bpm: f64,
    hold_beats: u32,
    slot_beats: u32,
) -> Result<PrismKit> {
    let (sr, wav_l, wav_r) = read_wav_stereo_f32(wav_path)?;
    let total_wav_frames = wav_l.len();
    let frames_per_beat = (60.0 / bpm) * sr as f64;
    let hold_frames = (hold_beats as f64 * frames_per_beat).round() as usize;
    let gap_frames = ((slot_beats.saturating_sub(hold_beats)) as f64 * frames_per_beat).round() as usize;

    let mut kit = PrismKit {
        name: kit_name.to_string(),
        source_plugin: source_plugin.to_string(),
        is_drum_kit: false,
        release_secs: None,
        ref_velocity: Some((capture_velocity.clamp(1, 127) as f32) / 127.0),
        amp_model: None,
        regions: Vec::new(),
        left: Vec::new(),
        right: Vec::new(),
    };

    let mut measured_releases: Vec<f32> = Vec::new();
    struct SampledRegion {
        note: u8,
        left: Vec<f32>,
        right: Vec<f32>,
        loop_start: Option<usize>,
        loop_end: Option<usize>,
        release_offset: Option<usize>,
        free_ring: bool,
    }
    let mut sampled_slices: Vec<SampledRegion> = Vec::new();

    for (idx, &note) in notes.iter().enumerate() {
        let onset = ((idx as u32 * slot_beats) as f64 * frames_per_beat).round() as usize;
        if onset + 64 >= total_wav_frames {
            continue;
        }
        let hold_end = (onset + hold_frames).min(total_wav_frames);
        let hold_l = &wav_l[onset..hold_end];
        let hold_r = &wav_r[onset..hold_end];

        // Check peak amplitude — skip silent notes
        let peak = hold_l
            .iter()
            .zip(hold_r.iter())
            .map(|(l, r)| l.abs().max(r.abs()))
            .fold(0.0f32, f32::max);
        if peak < 1e-4 {
            continue;
        }

        // Check whether the preset decays naturally to near-silence even while held (free-ringing
        // pluck lead) vs actively sustaining up to note_off (EP, Bass, Pad).
        let (loop_start, loop_end) = detect_sustain_loop(hold_l, hold_r, sr);
        let tail_chk = (sr as usize / 6).min(hold_l.len());
        let mut end_sq = 0.0f64;
        for i in hold_l.len().saturating_sub(tail_chk)..hold_l.len() {
            end_sq += (hold_l[i] as f64).powi(2) + (hold_r[i] as f64).powi(2);
        }
        let hold_end_rms = (end_sq / (2.0 * tail_chk.max(1) as f64)).sqrt() as f32;
        let is_free_ring = loop_start.is_none() && hold_end_rms < (peak * 0.08).max(0.010);

        let slot_end = (onset + hold_frames + gap_frames).min(total_wav_frames);
        if is_free_ring {
            // Natural pluck/bell preset: keep the FULL natural ring-out
            // + Harmor reverb/delay tail all the way until it decays below -68 dB!
            let max_ring_frames = (sr as usize * 35) / 10; // up to 3.5s natural ring
            let ring_end = slot_end.min(onset + max_ring_frames);
            let mut sl = wav_l[onset..ring_end].to_vec();
            let mut sr_vec = wav_r[onset..ring_end].to_vec();

            let min_len = (sr as usize / 2).min(sl.len());
            let mut trim_end = sl.len();
            let silence_thr = (peak * 0.0004).max(3e-5); // ~ -68 dB
            while trim_end > min_len
                && sl[trim_end - 1].abs() < silence_thr
                && sr_vec[trim_end - 1].abs() < silence_thr
            {
                trim_end -= 1;
            }
            trim_end = (trim_end + (sr as usize / 10)).min(sl.len());
            sl.truncate(trim_end);
            sr_vec.truncate(trim_end);

            sampled_slices.push(SampledRegion {
                note,
                left: sl,
                right: sr_vec,
                loop_start: None,
                loop_end: None,
                release_offset: None,
                free_ring: true,
            });
        } else {
            // Sustaining preset (e.g. Electric Piano, Bass, Pad):
            // Store [0..hold_frames] (Attack + Sustain body with zero-crossing loop) FOLLOWED BY
            // the REAL post-note-off release + Reverb + Delay carryover tail from FL64!
            let mut sl = hold_l.to_vec();
            let mut sr_vec = hold_r.to_vec();
            let mut release_offset = None;

            if slot_end > hold_end + (sr as usize / 20) {
                let max_tail_frames = sr as usize * 5; // up to 5.0s real reverb/delay tail
                let tail_end = slot_end.min(hold_end + max_tail_frames);
                let tail_l = &wav_l[hold_end..tail_end];
                let tail_r = &wav_r[hold_end..tail_end];

                // Measure real release time for metadata & fallback
                let ref_win = (sr as usize / 8).min(hold_l.len());
                let mut ref_sq = 0.0f64;
                for i in hold_l.len().saturating_sub(ref_win)..hold_l.len() {
                    ref_sq += (hold_l[i] as f64).powi(2) + (hold_r[i] as f64).powi(2);
                }
                let hold_rms = (ref_sq / (2.0 * ref_win.max(1) as f64)).sqrt() as f32;
                if hold_rms > 0.005 {
                    let win = (sr as usize / 100).max(64);
                    let thresh = hold_rms * 0.04;
                    let mut rel_f = tail_l.len();
                    let mut f = 0usize;
                    while f + win <= tail_l.len() {
                        let mut sq = 0.0f64;
                        for j in 0..win {
                            sq += (tail_l[f + j] as f64).powi(2) + (tail_r[f + j] as f64).powi(2);
                        }
                        if ((sq / (2.0 * win as f64)).sqrt() as f32) < thresh {
                            rel_f = f + win / 2;
                            break;
                        }
                        f += win;
                    }
                    measured_releases.push((rel_f as f32 / sr as f32).clamp(0.05, 4.0));
                }

                // Trim tail only after it decays below -62 dB so lush reverb carryover stays intact!
                let tail_thr = (peak * 0.0008).max(4e-5);
                let mut t_len = tail_l.len();
                let min_t = (sr as usize / 4).min(t_len);
                while t_len > min_t
                    && tail_l[t_len - 1].abs() < tail_thr
                    && tail_r[t_len - 1].abs() < tail_thr
                {
                    t_len -= 1;
                }
                t_len = (t_len + (sr as usize / 12)).min(tail_l.len());

                if t_len > 256 {
                    release_offset = Some(sl.len());
                    sl.extend_from_slice(&tail_l[..t_len]);
                    sr_vec.extend_from_slice(&tail_r[..t_len]);
                    // Smooth 15ms fade-out at the very end of the recorded tail to avoid any click
                    let fade_n = (sr as usize / 66).min(t_len);
                    let total_len = sl.len();
                    for k in 0..fade_n {
                        let g = 1.0 - (k as f32 / fade_n as f32);
                        sl[total_len - fade_n + k] *= g;
                        sr_vec[total_len - fade_n + k] *= g;
                    }
                }
            }

            sampled_slices.push(SampledRegion {
                note,
                left: sl,
                right: sr_vec,
                loop_start,
                loop_end,
                release_offset,
                free_ring: false,
            });
        }
    }

    if sampled_slices.is_empty() {
        return Err(anyhow!(
            "No audible notes found in rendered WAV {}",
            wav_path.display()
        ));
    }

    // Smooth out isolated single-note amplitude spikes caused by Harmor's slow free-running
    // LFO/phaser happening to peak during one capture slot (e.g. Moonlight EP MIDI 64), while
    // preserving natural low-to-high pitch balance via a 5-note local median!
    if sampled_slices.len() >= 5 {
        let win = (sr as usize / 5).max(1024); // 200ms attack RMS
        let atk_rms: Vec<f32> = sampled_slices
            .iter()
            .map(|r| {
                let n = r.left.len().min(win);
                let mut sq = 0.0f64;
                for i in 0..n {
                    sq += (r.left[i] as f64).powi(2) + (r.right[i] as f64).powi(2);
                }
                (sq / (2.0 * n.max(1) as f64)).sqrt() as f32
            })
            .collect();
        for idx in 0..sampled_slices.len() {
            let lo = idx.saturating_sub(2);
            let hi = (idx + 3).min(sampled_slices.len());
            let mut nbrs: Vec<f32> = atk_rms[lo..hi].to_vec();
            nbrs.sort_by(|a, b| a.total_cmp(b));
            let med = nbrs[nbrs.len() / 2];
            let cur = atk_rms[idx];
            if med > 1e-4 && cur > 1e-4 {
                let ratio = cur / med;
                // Only tame genuine outlier LFO phase spikes (> ±18% away from neighbors)
                if !(0.82..=1.18).contains(&ratio) {
                    let target = med * ratio.clamp(0.88, 1.12);
                    let scale = target / cur;
                    for s in &mut sampled_slices[idx].left {
                        *s *= scale;
                    }
                    for s in &mut sampled_slices[idx].right {
                        *s *= scale;
                    }
                }
            }
        }
    }

    if !measured_releases.is_empty() {
        measured_releases.sort_by(|a, b| a.total_cmp(b));
        let med = measured_releases[measured_releases.len() / 2];
        kit.release_secs = Some(med);
    }

    let active_notes: Vec<u8> = sampled_slices.iter().map(|s| s.note).collect();
    for (pos, reg) in sampled_slices.into_iter().enumerate() {
        let note = reg.note;
        let lo_note = if pos == 0 {
            0
        } else {
            let prev = active_notes[pos - 1];
            prev + (note - prev) / 2 + 1
        };
        let hi_note = if pos + 1 >= active_notes.len() {
            127
        } else {
            let next = active_notes[pos + 1];
            note + (next - note) / 2
        };

        let frame_offset = kit.left.len();
        let frame_count = reg.left.len();
        kit.left
            .extend(reg.left.iter().map(|&s| (s.clamp(-1.0, 1.0) * 32767.0) as i16));
        kit.right
            .extend(reg.right.iter().map(|&s| (s.clamp(-1.0, 1.0) * 32767.0) as i16));

        kit.regions.push(KitRegion {
            root_note: note,
            lo_note,
            hi_note,
            lo_vel: 0.0,
            hi_vel: 1.0,
            one_shot: false,
            articulation: None,
            round_robin: 0,
            sample_rate: sr,
            frame_offset,
            frame_count,
            loop_start: reg.loop_start,
            loop_end: reg.loop_end,
            release_offset: reg.release_offset,
            free_ring: reg.free_ring,
        });
    }

    Ok(kit)
}

/// Auto-sample all FL Studio native generator channels (Harmor, Sytrus, FLEX, etc.) from an `.flp`
/// into cross-platform `.prismkit` files in `out_dir`, using Image-Line's official `FL64.exe /R /Ewav`
/// batch renderer (1 single FL64 invocation for the entire project!).
pub fn capture_flp_native_channels_to_prismkits(
    flp_path: &Path,
    out_dir: &Path,
) -> Result<Vec<(String, PathBuf)>> {
    capture_flp_native_channels_filtered(flp_path, out_dir, None)
}

fn capture_flp_native_channels_filtered(
    flp_path: &Path,
    out_dir: &Path,
    overrides: Option<&HashMap<u16, (String, Vec<u8>, f64)>>,
) -> Result<Vec<(String, PathBuf)>> {
    let fl64 = find_fl64_exe().ok_or_else(|| {
        anyhow!("Licensed FL Studio (FL64.exe) not found under C:\\Program Files\\Image-Line")
    })?;
    let scan = inspect_flp_native_channels(flp_path)?;
    if scan.channels.is_empty() {
        return Ok(Vec::new());
    }

    let src_bytes = std::fs::read(flp_path)?;
    let batch_dir = std::env::temp_dir().join(format!(
        "prismdaw_fl_autosample_{}",
        std::process::id()
    ));
    if batch_dir.exists() {
        let _ = std::fs::remove_dir_all(&batch_dir);
    }
    std::fs::create_dir_all(&batch_dir)?;
    std::fs::create_dir_all(out_dir)?;

    struct Job {
        slug: String,
        kit_name: String,
        plugin_name: String,
        notes: Vec<u8>,
        velocity: u8,
        hold_beats: u32,
        slot_beats: u32,
        flp_path: PathBuf,
        wav_path: PathBuf,
    }

    let mut jobs = Vec::new();
    for ch in &scan.channels {
        let (slug, notes, min_hold_secs) = if let Some(ov_map) = overrides {
            let Some((ov_slug, extra_notes, prev_hold_secs)) = ov_map.get(&ch.ch_idx) else {
                continue;
            };
            let mut merged: BTreeSet<u8> = plan_capture_notes(ch).into_iter().collect();
            for &n in extra_notes {
                merged.insert(n);
            }
            (ov_slug.clone(), merged.into_iter().collect(), *prev_hold_secs)
        } else {
            (
                fl_native_kit_slug(&ch.plugin_name, &ch.name),
                plan_capture_notes(ch),
                0.0,
            )
        };
        // Match hold duration closely to the channel's actual musical note durations in the song,
        // never shrinking below a previously captured shared kit's hold duration!
        let max_dur_secs = (ch.max_dur_beats * 60.0 / scan.bpm).clamp(0.30, 4.0);
        let hold_secs = (max_dur_secs + 0.15).max(min_hold_secs).clamp(0.45, 3.8);
        // Generous 5.2s silence gap after note_off so Harmor's full Reverb/Delay ring-out tail
        // is captured cleanly with zero bleed into the next note!
        let gap_secs = 5.2;
        let hold_beats = ((hold_secs * scan.bpm / 60.0).ceil() as u32).max(1);
        let gap_beats = ((gap_secs * scan.bpm / 60.0).ceil() as u32).max(4);
        let slot_beats = hold_beats + gap_beats;

        let solo_flp = batch_dir.join(format!("{slug}.flp"));
        let solo_wav = batch_dir.join(format!("{slug}.wav"));
        let patched = build_solo_autosample_flp(
            &src_bytes,
            ch.ch_idx,
            &notes,
            ch.avg_velocity,
            hold_beats,
            slot_beats,
        )?;
        std::fs::write(&solo_flp, patched)?;
        jobs.push(Job {
            slug,
            kit_name: format!("{} ({})", ch.name, ch.plugin_name),
            plugin_name: ch.plugin_name.clone(),
            notes,
            velocity: ch.avg_velocity,
            hold_beats,
            slot_beats,
            flp_path: solo_flp,
            wav_path: solo_wav,
        });
    }

    // Batch-render all solo .flp files in a single FL64.exe launch via official /R /Ewav /F"<dir>"
    let folder_arg = format!("/F{}", batch_dir.display());
    let status = Command::new(&fl64)
        .arg("/R")
        .arg("/Ewav")
        .arg(&folder_arg)
        .status()
        .with_context(|| format!("Failed to invoke {}", fl64.display()))?;

    // Fallback to per-file render if /F didn't produce all WAVs on some FL Studio versions
    if !status.success() || jobs.iter().any(|j| !j.wav_path.exists()) {
        for job in &jobs {
            if !job.wav_path.exists() {
                let st = Command::new(&fl64)
                    .arg("/R")
                    .arg("/Ewav")
                    .arg(&job.flp_path)
                    .status()
                    .with_context(|| format!("Failed to invoke {} on {}", fl64.display(), job.flp_path.display()))?;
                if !st.success() {
                    return Err(anyhow!(
                        "FL64.exe render failed for {} (exit {:?})",
                        job.slug,
                        st.code()
                    ));
                }
            }
        }
    }

    let mut results = Vec::new();
    for job in &jobs {
        let kit = slice_fl64_wav_to_prismkit(
            &job.wav_path,
            &job.kit_name,
            &job.plugin_name,
            &job.notes,
            job.velocity,
            scan.bpm,
            job.hold_beats,
            job.slot_beats,
        )?;
        let out_path = out_dir.join(format!("{}.prismkit", job.slug));
        kit.save(&out_path)?;
        results.push((job.slug.clone(), out_path));
    }

    let _ = std::fs::remove_dir_all(&batch_dir);
    Ok(results)
}

/// Unified one-click auto-sampler for ANY FL Studio `.flp` project:
/// - Auto-samples wrapped VST3 & VST2 plugins in-process using exact Fruity Wrapper `Tag 53`
///   states, song-driven note/keyswitch/velocity plans, uncorrelated round-robins for twin
///   tracks, and real recorded post-`note_off` release tails (`release_offset`).
/// - Batch-samples all FL-native generators (`Harmor`, `Sytrus`, `FLEX`, `Harmless`, etc.)
///   in a single `FL64.exe /R /Ewav` pass with duration-matched holds & real reverb tails.
/// - Skips already-captured `.prismkit` files unless `overwrite` is true.
pub fn capture_flp_all_kits(
    flp_path: &Path,
    out_dir: &Path,
    overwrite: bool,
) -> Result<Vec<(String, PathBuf)>> {
    use crate::NativeVstPlugin;
    use crate::kit::{CaptureConfig, capture_native_plugin_to_prismkit};

    let meta = prism_core::flp::inspect_flp_metadata(flp_path)?;
    std::fs::create_dir_all(out_dir)?;

    let mut results: Vec<(String, PathBuf)> = Vec::new();
    let mut plugin_instance_count: HashMap<String, u8> = HashMap::new();
    let mut pending_fl_native: HashMap<u16, (String, Vec<u8>, f64)> = HashMap::new();
    let mut trained_amps: HashMap<(String, String), crate::AmpModelParams> = HashMap::new();

    // Check if an existing `.prismkit` already covers every playable note AND hold duration used by
    // this channel. Returns `Some((existing_root_notes, existing_hold_secs))` if expansion is needed!
    let missing_coverage = |kit_path: &Path,
                            used: &[u8],
                            has_melodic_ks: bool,
                            needed_hold_secs: f64|
     -> Option<(Vec<u8>, f64)> {
        let Ok(loaded) = PrismKit::load(kit_path) else {
            return Some((Vec::new(), 0.0));
        };
        let existing: BTreeSet<u8> = loaded.regions.iter().map(|r| r.root_note).collect();
        let existing_hold_secs = loaded
            .regions
            .iter()
            .filter_map(|r| {
                let off = r.release_offset?;
                (r.sample_rate > 0).then_some(off as f64 / r.sample_rate as f64)
            })
            .fold(0.0f64, f64::max);
        let any_missing_note = used.iter().any(|&n| {
            if has_melodic_ks && n < 36 {
                false
            } else {
                !existing.contains(&n)
            }
        });
        let needs_longer_hold =
            !loaded.is_drum_kit
                && loaded.regions.iter().any(|r| r.release_offset.is_some() && r.loop_start.is_none())
                && needed_hold_secs > existing_hold_secs + 0.20;
        if any_missing_note || needs_longer_hold {
            Some((existing.into_iter().collect(), existing_hold_secs))
        } else {
            None
        }
    };

    // 1. Capture wrapped VST3 / VST2 channels in-process
    for ch in &meta.channels {
        if ch.used_notes.is_empty() {
            continue;
        }
        if let Some(w) = &ch.wrapper {
            let pname = if !w.plugin_name.is_empty() {
                w.plugin_name.clone()
            } else {
                ch.name.clone()
            };
            let slug = prism_core::flp::canonical_kit_slug_with_hash(
                &pname,
                &ch.name,
                ch.preset_hash.as_deref(),
            );
            let out_path = out_dir.join(format!("{slug}.prismkit"));
            let inst_idx = {
                let entry = plugin_instance_count
                    .entry(slugify(&pname))
                    .or_insert(0);
                let cur = *entry;
                *entry = entry.saturating_add(1);
                cur
            };

            let has_melodic = ch.used_notes.iter().any(|&n| n >= 36);
            let needed_hold = (ch.max_dur_beats * 60.0 / meta.bpm).clamp(0.4, 3.2);
            let extra_existing_notes = if !overwrite && out_path.exists() {
                match missing_coverage(&out_path, &ch.used_notes, has_melodic, needed_hold) {
                    None => {
                        results.push((slug, out_path));
                        continue;
                    }
                    Some((prev, _)) => prev,
                }
            } else {
                Vec::new()
            };
            if w.binary_path.is_empty() || !Path::new(&w.binary_path).exists() {
                continue;
            }

            let mut plugin = NativeVstPlugin::load(Path::new(&w.binary_path), 44100.0, 512)
                .with_context(|| format!("Failed to load wrapped VST '{}' at {}", pname, w.binary_path))?;
            // Detect amp-bearing guitar presets (e.g. Odin III `Amp Choice > 0`):
            // Split-capture clean linear DI strings into `.prismkit` + train a pure-Rust nonlinear
            // NeuralAmpProcessor + 512-tap Cabinet IR directly from the plugin so power chords,
            // palm-muted chugs, and sag run authentically on Linux with ZERO Wine/dependencies!
            let odin_amp_info = w
                .state_bytes
                .as_deref()
                .and_then(crate::parse_odin_amp_info);
            if let Some(st) = &w.state_bytes {
                if odin_amp_info.is_some() {
                    let di_st = make_odin_clean_di_state(st);
                    let _ = plugin.set_state(&di_st);
                } else {
                    let _ = plugin.set_state(st);
                }
            }

            let hay = format!("{} {}", pname, ch.name).to_ascii_lowercase();
            let is_drum = [
                "drum",
                "kit",
                "perc",
                "ezdrummer",
                "superior",
                "addictive",
                "getgood",
                "ssd",
                "fpc",
                "battery",
            ]
            .iter()
            .any(|kw| hay.contains(kw));

            let cfg = if is_drum {
                let mut c = CaptureConfig::drum_kit(&ch.name);
                let mut nset: BTreeSet<u8> = (35..=72).collect();
                for &n in &ch.used_notes {
                    nset.insert(n);
                }
                c.notes = nset.into_iter().collect();
                c
            } else {
                // Auto-detect keyswitches (< 36 when melodic notes >= 36 also exist!)
                let mut keyswitches: Vec<u8> = Vec::new();
                let mut playable: BTreeSet<u8> = extra_existing_notes.into_iter().collect();
                for &n in &ch.used_notes {
                    if has_melodic && n < 36 {
                        keyswitches.push(n);
                    } else {
                        playable.insert(n);
                    }
                }
                if playable.is_empty() {
                    for n in 36..=84 {
                        if n % 2 == 0 {
                            playable.insert(n);
                        }
                    }
                } else {
                    let lo = playable.first().copied().unwrap_or(36);
                    let hi = playable.last().copied().unwrap_or(84);
                    // Exact semitone fill inside active song range (up to 36 semitones), 2-st outside
                    let span = hi.saturating_sub(lo);
                    let step = if span <= 36 { 1 } else { 2 };
                    let mut n = lo;
                    while n <= hi {
                        playable.insert(n);
                        n = n.saturating_add(step);
                    }
                }

                let mut arts: Vec<Option<u8>> = vec![None];
                for ks in keyswitches {
                    if !arts.contains(&Some(ks)) {
                        arts.push(Some(ks));
                    }
                }

                let max_dur_secs = (ch.max_dur_beats * 60.0 / meta.bpm).clamp(0.4, 3.2);
                let hold_secs = (max_dur_secs + 0.35).clamp(1.6, 3.2);
                let is_bass = hay.contains("bass");
                let is_rhythm = hay.contains("chug") || hay.contains("rhythm");

                let vel_spread = ch.max_velocity.saturating_sub(ch.min_velocity);
                let velocities = if is_bass {
                    vec![0.62, 0.79]
                } else if vel_spread >= 20 {
                    vec![
                        (ch.min_velocity as f32 / 127.0).clamp(0.35, 0.75),
                        (ch.max_velocity as f32 / 127.0).clamp(0.75, 0.96),
                    ]
                } else {
                    vec![(ch.avg_velocity as f32 / 127.0).clamp(0.55, 0.92)]
                };

                let mut c = CaptureConfig::melodic(&ch.name, 48, 72, 2);
                c.notes = playable.into_iter().collect();
                c.articulations = arts;
                if odin_amp_info.is_some() && velocities.len() == 1 {
                    c.ref_velocity = Some(velocities[0]);
                }
                c.velocities = velocities;
                c.hold_seconds = hold_secs as f32;
                c.tail_seconds = 1.4;
                c.capture_release_tail = true;
                c.round_robins = if is_bass {
                    4
                } else if is_rhythm {
                    3
                } else {
                    1
                };
                // Automatically stagger round-robin take index on duplicate plugin instances
                // (e.g. twin double-tracked Lead Guitars) so they never phase-cancel!
                c.skip_initial_rr = if c.round_robins == 1 { inst_idx % 4 } else { 0 };
                c
            };

            let mut kit = capture_native_plugin_to_prismkit(&mut plugin, &cfg)?;
            if let (Some(amp_info), Some(st)) = (odin_amp_info, w.state_bytes.as_deref()) {
                let cache_key = (amp_info.amp_choice.clone(), amp_info.output_gain.clone());
                let mut amp_params = if let Some(cached) = trained_amps.get(&cache_key) {
                    cached.clone()
                } else {
                    let trained = train_odin_amp_from_vst(
                        Path::new(&w.binary_path),
                        st,
                        &amp_info,
                    )?;
                    trained_amps.insert(cache_key, trained.clone());
                    trained
                };
                // Stamp THIS track's exact Guitar 01 / Guitar 02 stereo panning!
                amp_params.pan_l = amp_info.pan_l;
                amp_params.pan_r = amp_info.pan_r;
                kit.amp_model = Some(amp_params);
            }
            kit.save(&out_path)?;
            results.push((slug, out_path));
        } else if is_fl_native_generator(&ch.native_plugin) {
            let slug = prism_core::flp::canonical_kit_slug_with_hash(
                &ch.native_plugin,
                &ch.name,
                ch.preset_hash.as_deref(),
            );
            let out_path = out_dir.join(format!("{slug}.prismkit"));
            let needed_hold = (ch.max_dur_beats * 60.0 / meta.bpm).clamp(0.30, 3.8);
            if !overwrite && out_path.exists() {
                match missing_coverage(&out_path, &ch.used_notes, false, needed_hold) {
                    None => {
                        results.push((slug, out_path));
                    }
                    Some((prev, prev_hold)) => {
                        pending_fl_native.insert(ch.ch_idx, (slug, prev, prev_hold));
                    }
                }
            } else {
                pending_fl_native.insert(ch.ch_idx, (slug, Vec::new(), 0.0));
            }
        }
    }

    // 2. Batch-capture any missing or expanded FL-native generator channels via official FL64.exe /R /Ewav
    if !pending_fl_native.is_empty() {
        let fl_kits = capture_flp_native_channels_filtered(flp_path, out_dir, Some(&pending_fl_native))?;
        for item in fl_kits {
            if !results.iter().any(|(s, _)| s == &item.0) {
                results.push(item);
            }
        }
    }

    Ok(results)
}

fn make_odin_clean_di_state(state: &[u8]) -> Vec<u8> {
    let mut s = state.to_vec();
    for (k, v) in [
        ("Amp Choice", "0.0"),
        ("Guitar 01 Pan", "-100.0"),
        ("Guitar 02 Pan", "100.0"),
    ] {
        if let Some(ns) = crate::patch_vc2_xml_param(&s, k, v) {
            s = ns;
        }
    }
    s
}

fn render_amp_training_phrase(vst_path: &Path, state: &[u8]) -> Result<Vec<f32>> {
    use crate::MidiNoteEvent;
    let sr = 44100.0;
    let block = 512usize;
    let mut p = crate::NativeVstPlugin::load_with_mode(vst_path, sr, block, true)?;
    p.set_bpm(140.0);
    p.set_state(state)?;

    // 12-second rich guitar phrase covering all nonlinear regimes:
    //  - 0..4s:  Single notes across neck (40..83) at varied velocities
    //  - 4..8s:  2-note & 3-note power chords (intermodulation + amp sag)
    //  - 8..12s: Fast palm-muted KS-32 chugs & double-stop chugs
    let total_frames = (12.0 * sr) as usize;
    let mut sched: Vec<(usize, u8, bool, f32)> = Vec::new();
    let add_note = |sched: &mut Vec<(usize, u8, bool, f32)>, t0: f64, dur: f64, pitch: u8, vel: f32| {
        let f0 = (t0 * sr) as usize;
        let f1 = ((t0 + dur) * sr) as usize;
        sched.push((f0, pitch, true, vel));
        sched.push((f1, pitch, false, 0.0));
    };

    for (t, d, n, v) in [
        (0.08, 0.42, 40u8, 0.90f32),
        (0.54, 0.36, 45, 0.65),
        (0.95, 0.44, 50, 0.85),
        (1.44, 0.40, 55, 0.52),
        (1.90, 0.45, 62, 0.92),
        (2.40, 0.45, 69, 0.78),
        (2.90, 0.50, 76, 0.88),
        (3.45, 0.45, 83, 0.80),
    ] {
        add_note(&mut sched, t, d, n, v);
    }
    for (t, d, notes, v) in [
        (4.08, 0.85, &[45u8, 52][..], 0.90f32),
        (5.02, 0.85, &[47, 54][..], 0.85),
        (5.96, 0.85, &[48, 55, 60][..], 0.88),
        (6.92, 0.90, &[52, 59][..], 0.72),
    ] {
        for &n in notes {
            add_note(&mut sched, t, d, n, v);
        }
    }
    add_note(&mut sched, 7.98, 3.85, 32, 0.80);
    for k in 0..16 {
        let t = 8.04 + k as f64 * 0.22;
        let base = if k % 4 == 3 { 47 } else { 45 };
        add_note(&mut sched, t, 0.14, base, if k % 2 == 0 { 0.92 } else { 0.72 });
        if k % 2 == 0 {
            add_note(&mut sched, t, 0.14, base + 7, 0.88);
        }
    }

    sched.sort_by_key(|&(f, n, on, _)| (f, on as u8, if n < 36 { 0u8 } else { 1u8 }, n));

    let mut out_l = vec![0.0f32; total_frames];
    let mut out_r = vec![0.0f32; total_frames];
    let mut idx = 0usize;
    let mut pos = 0usize;
    let mut evs = Vec::new();
    while pos < total_frames {
        let n = (total_frames - pos).min(block);
        let end = pos + n;
        evs.clear();
        while idx < sched.len() && sched[idx].0 < end {
            let (f, pitch, on, vel) = sched[idx];
            let off = (f - pos) as i32;
            evs.push(if on {
                MidiNoteEvent::note_on(off, pitch, vel)
            } else {
                MidiNoteEvent::note_off(off, pitch)
            });
            idx += 1;
        }
        p.process(&evs, &mut out_l[pos..end], &mut out_r[pos..end]);
        pos = end;
    }
    Ok(out_l)
}

fn train_odin_amp_from_vst(
    vst_path: &Path,
    orig_state: &[u8],
    info: &crate::OdinAmpPresetInfo,
) -> Result<crate::AmpModelParams> {
    let prep = |amp_val: &str| -> Vec<u8> {
        let mut s = orig_state.to_vec();
        for (k, v) in [
            ("Amp Choice", amp_val),
            ("Guitar 01 Pan", "-100.0"),
            ("Guitar 02 Pan", "100.0"),
            ("Humanize", "0.0"),
            ("Human Noises", "0.0"),
            ("Human Mute", "0.0"),
            ("Force Vibrato", "0.0"),
            ("Vibrato Amplitude", "0.0"),
            ("Auto Chord Delay", "0.0"),
        ] {
            if let Some(ns) = crate::patch_vc2_xml_param(&s, k, v) {
                s = ns;
            }
        }
        s
    };

    let di_mono = render_amp_training_phrase(vst_path, &prep("0.0"))?;
    let wet_mono = render_amp_training_phrase(vst_path, &prep(&info.amp_choice))?;
    let sr = 44100usize;
    let sections = [(0, 4 * sr), (4 * sr, 8 * sr), (8 * sr, 12 * sr)];
    let (params, mae) = crate::train_amp_model_from_pair(
        &di_mono,
        &wet_mono,
        44100,
        &sections,
        info.pan_l,
        info.pan_r,
    );
    eprintln!(
        "[PrismDAW] Trained pure-Rust NeuralAmp (Odin Amp {}, 512-tap Cab IR): 27-band MAE = {:.2} dB",
        info.amp_choice, mae
    );
    Ok(params)
}
