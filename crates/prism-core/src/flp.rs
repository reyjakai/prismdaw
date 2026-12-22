use crate::model::{
    BuiltinDrum, GlobalVstOverride, InstrumentKind, Note, Pattern, PlaylistClip, PrismSynthParams,
    Project, SamplerParams, Track, VstBackendMode, VstPluginParams,
};
use anyhow::{Context, Result, anyhow};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

const TRACK_PALETTE: [[u8; 3]; 8] = [
    [245, 118, 66],
    [74, 165, 245],
    [175, 118, 240],
    [152, 224, 96],
    [232, 76, 88],
    [242, 196, 72],
    [224, 140, 88],
    [86, 214, 158],
];

/// Deterministic lowercase ASCII filename slug (`"Lead Guitar #2"` -> `"lead_guitar_2"`).
pub fn slugify_name(s: &str) -> String {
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

/// Canonical `.prismkit` filename stem for any plugin + channel pair
/// (e.g. `("Harmor", "Synth Lead")` -> `"harmor_synth_lead"`,
/// `("Odin III", "Rhythm Chug")` -> `"odin_iii_rhythm_chug"`).
pub fn canonical_kit_slug(plugin_name: &str, channel_name: &str) -> String {
    let ps = slugify_name(plugin_name);
    let cs = slugify_name(channel_name);
    if cs == ps || cs.starts_with(&format!("{ps}_")) {
        cs
    } else {
        format!("{ps}_{cs}")
    }
}

/// Short deterministic 6-hex FNV-1a content fingerprint of a plugin preset state blob.
/// Guarantees two songs with the same channel name but different preset tweaks never collide,
/// while identical presets across songs automatically share one `.prismkit`!
pub fn preset_hash6(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{:06x}", (h ^ (h >> 24)) & 0x00ff_ffff)
}

/// Canonical `.prismkit` filename stem for a `(plugin_name, channel_name)` pair, optionally
/// qualified by a 6-hex preset content hash when available.
pub fn canonical_kit_slug_with_hash(
    plugin_name: &str,
    channel_name: &str,
    preset_hash: Option<&str>,
) -> String {
    let base = canonical_kit_slug(plugin_name, channel_name);
    if let Some(h) = preset_hash
        && !h.is_empty()
    {
        format!("{base}_{h}")
    } else {
        base
    }
}

/// Decoded metadata from FL Studio's Fruity Wrapper (`ev == 213`) TLV blob.
/// Works generically for ANY VST3 or VST2 plugin without hardcoded plugin tables!
#[derive(Debug, Clone, Default)]
pub struct FlpWrapperInfo {
    pub plugin_name: String,
    pub binary_path: String,
    pub vendor: String,
    pub is_vst3: bool,
    pub state_bytes: Option<Vec<u8>>,
}

/// Parsed per-channel metadata extracted from an `.flp` file (reused by both the importer
/// and the unified VST3/VST2/FL-native `.prismkit` auto-sampler!).
#[derive(Debug, Clone)]
pub struct FlpChannelMeta {
    pub ch_idx: u16,
    pub name: String,
    pub native_plugin: String,
    pub sample_path: Option<String>,
    pub wrapper: Option<FlpWrapperInfo>,
    pub preset_hash: Option<String>,
    pub enabled: bool,
    pub mixer_insert: u8,
    pub rack_pan_raw: i32,
    pub rack_vol_raw: i32,
    pub root_note: u8,
    pub used_notes: Vec<u8>,
    pub max_dur_beats: f64,
    pub min_velocity: u8,
    pub max_velocity: u8,
    pub avg_velocity: u8,
}

#[derive(Debug, Clone)]
pub struct FlpMetadata {
    pub bpm: f64,
    pub ppq: u16,
    pub time_sig_num: u8,
    pub time_sig_den: u8,
    pub channels: Vec<FlpChannelMeta>,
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

fn find_fl_install_root() -> Option<PathBuf> {
    let candidates = [
        r"C:\Program Files\Image-Line\FL Studio 2026",
        r"C:\Program Files\Image-Line\FL Studio 2025",
        r"C:\Program Files\Image-Line\FL Studio 2024",
        r"C:\Program Files\Image-Line\FL Studio 21",
        r"C:\Program Files\Image-Line\FL Studio 20",
    ];
    candidates.into_iter().map(PathBuf::from).find(|p| p.exists())
}

/// Resolve an FL Studio sample path (`ev == 196`), expanding `%FLStudioFactoryData%` /
/// `%FLStudioUserData%` and falling back to filename search in FL's factory packs or `<flp_dir>`.
fn resolve_fl_sample_path(
    raw_sample: Option<&str>,
    channel_name: &str,
    flp_dir: Option<&Path>,
) -> Option<String> {
    let fl_root = find_fl_install_root();
    let user_data = std::env::var("USERPROFILE")
        .ok()
        .map(|h| PathBuf::from(h).join(r"Documents\Image-Line\FL Studio"));

    if let Some(raw) = raw_sample
        && !raw.is_empty()
    {
        let mut expanded = raw.to_string();
        if let Some(root) = &fl_root {
            let root_str = root.to_string_lossy();
            expanded = expanded.replace("%FLStudioFactoryData%", &root_str);
            expanded = expanded.replace("%FLStudioData%", &root_str);
        }
        if let Some(ud) = &user_data {
            expanded = expanded.replace("%FLStudioUserData%", &ud.to_string_lossy());
        }
        let p = PathBuf::from(&expanded);
        if p.exists() {
            return Some(p.to_string_lossy().to_string());
        }
        // Check relative to the .flp directory
        if let Some(fname) = p.file_name() {
            if let Some(dir) = flp_dir {
                let rel = dir.join(fname);
                if rel.exists() {
                    return Some(rel.to_string_lossy().to_string());
                }
                let sub = dir.join("Samples").join(fname);
                if sub.exists() {
                    return Some(sub.to_string_lossy().to_string());
                }
            }
            // Fallback search across FL Studio's factory Packs\Drums subfolders by exact filename
            if let Some(root) = &fl_root {
                let drums = root.join(r"Data\Patches\Packs\Drums");
                for sub in [
                    "Kicks",
                    "Snares",
                    "Hats",
                    "Claps",
                    "Cymbals",
                    "Percussion",
                    "Toms",
                    "SFX",
                ] {
                    let cand = drums.join(sub).join(fname);
                    if cand.exists() {
                        return Some(cand.to_string_lossy().to_string());
                    }
                }
            }
        }
    }

    // Legacy fallback: match channel name inside FL Studio's factory Drums folders
    if let Some(root) = &fl_root {
        let drums = root.join(r"Data\Patches\Packs\Drums");
        for sub in [
            "Kicks",
            "Snares",
            "Hats",
            "Claps",
            "Cymbals",
            "Percussion",
        ] {
            let cand = drums.join(sub).join(format!("{channel_name}.wav"));
            if cand.exists() {
                return Some(cand.to_string_lossy().to_string());
            }
        }
    }
    None
}

/// Parse FL Studio's Fruity Wrapper `ev == 213` binary TLV chunk to generically extract
/// the wrapped VST3/VST2 plugin name, binary path, vendor, format, and raw preset state!
pub fn parse_fruity_wrapper_tlv(blob: &[u8]) -> Option<FlpWrapperInfo> {
    if blob.len() < 16 {
        return None;
    }
    let mut info = FlpWrapperInfo::default();
    let mut pos = 4usize; // skip 4-byte wrapper version
    let mut tag53: Option<&[u8]> = None;
    let mut saw_any_tlv = false;

    while pos + 12 <= blob.len() {
        let tag = u32::from_le_bytes([blob[pos], blob[pos + 1], blob[pos + 2], blob[pos + 3]]);
        let len = u64::from_le_bytes([
            blob[pos + 4],
            blob[pos + 5],
            blob[pos + 6],
            blob[pos + 7],
            blob[pos + 8],
            blob[pos + 9],
            blob[pos + 10],
            blob[pos + 11],
        ]) as usize;
        pos += 12;
        if pos + len > blob.len() {
            break;
        }
        let pay = &blob[pos..pos + len];
        pos += len;
        saw_any_tlv = true;

        match tag {
            50 if len >= 4 => {
                // Plugin format type: 8 = VST3, 4 = VST2
                let ptype = u32::from_le_bytes([pay[0], pay[1], pay[2], pay[3]]);
                info.is_vst3 = ptype == 8;
            }
            53 => tag53 = Some(pay),
            54 => {
                info.plugin_name = String::from_utf8_lossy(pay)
                    .trim_end_matches('\0')
                    .trim()
                    .to_string();
            }
            55 => {
                let raw_path = String::from_utf8_lossy(pay)
                    .trim_end_matches('\0')
                    .trim()
                    .to_string();
                info.binary_path = normalize_vst_bundle_path(&raw_path);
            }
            56 => {
                info.vendor = String::from_utf8_lossy(pay)
                    .trim_end_matches('\0')
                    .trim()
                    .to_string();
            }
            _ => {}
        }
    }

    if !saw_any_tlv && info.plugin_name.is_empty() && info.binary_path.is_empty() {
        return None;
    }

    // Extract raw VST3 IComponent state or VST2 effSetChunk state generically from Tag 53
    if let Some(pay) = tag53 {
        if info.is_vst3 && pay.len() >= 16 {
            // VST3 Tag 53: 4-byte version header followed by nested (tag: u32, len: u64, payload)
            // where inner_tag == 3 is the exact raw VST3 IComponent::setState blob!
            let mut ipos = 4usize;
            while ipos + 12 <= pay.len() {
                let itag =
                    u32::from_le_bytes([pay[ipos], pay[ipos + 1], pay[ipos + 2], pay[ipos + 3]]);
                let ilen = u64::from_le_bytes([
                    pay[ipos + 4],
                    pay[ipos + 5],
                    pay[ipos + 6],
                    pay[ipos + 7],
                    pay[ipos + 8],
                    pay[ipos + 9],
                    pay[ipos + 10],
                    pay[ipos + 11],
                ]) as usize;
                ipos += 12;
                if ipos + ilen > pay.len() {
                    break;
                }
                if itag == 3 && ilen > 0 {
                    info.state_bytes = Some(pay[ipos..ipos + ilen].to_vec());
                    break;
                }
                ipos += ilen;
            }
        } else if !info.is_vst3 && pay.len() >= 21 {
            // VST2 Tag 53: chunk length at offset 9..13, raw effSetChunk payload starts at offset 21!
            let clen = u32::from_le_bytes([pay[9], pay[10], pay[11], pay[12]]) as usize;
            if clen > 4 && 21 + clen <= pay.len() {
                info.state_bytes = Some(pay[21..21 + clen].to_vec());
            }
        }
    }

    // Legacy fallback for older FL Wrapper blobs that embed a raw JUCE `VC2!` block
    if info.state_bytes.is_none() {
        info.state_bytes = extract_vc2_fallback(blob);
    }

    if info.plugin_name.is_empty() && info.binary_path.is_empty() && info.state_bytes.is_none() {
        return None;
    }
    Some(info)
}

fn normalize_vst_bundle_path(raw: &str) -> String {
    // Normalize `...\Odin III.vst3\Contents\x86_64-win\Odin III.vst3` -> `...\Odin III.vst3`
    // when the bundle root exists, while keeping standalone `.vst3`/`.dll`/`.so` files verbatim.
    let low = raw.to_ascii_lowercase();
    if let Some(idx) = low.find(".vst3\\contents\\").or_else(|| low.find(".vst3/contents/")) {
        let bundle = &raw[..idx + 5];
        if Path::new(bundle).exists() {
            return bundle.to_string();
        }
    }
    raw.to_string()
}

fn extract_vc2_fallback(blob: &[u8]) -> Option<Vec<u8>> {
    let vc = blob.windows(4).position(|w| w == b"VC2!")?;
    if vc + 8 <= blob.len() {
        let payload_len =
            u32::from_le_bytes([blob[vc + 4], blob[vc + 5], blob[vc + 6], blob[vc + 7]]) as usize;
        if payload_len > 8 && vc + 8 + payload_len <= blob.len() {
            return Some(blob[vc..vc + 8 + payload_len].to_vec());
        }
    }
    None
}

/// Extract cross-platform filename stem from a Windows OR POSIX path string
/// (handles `C:\Program Files\Steinberg\VSTPlugins\ABPL2.dll` cleanly even when running on Linux!).
fn cross_platform_file_stem(raw_path: &str) -> String {
    let fname = raw_path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(raw_path)
        .trim();
    if let Some((stem, _)) = fname.rsplit_once('.') {
        slugify_name(stem)
    } else {
        slugify_name(fname)
    }
}

fn find_vst_in_dir_recursive(
    dir: &Path,
    depth: usize,
    file_stem: &str,
    target_slug: &str,
    allow_windows_pe: bool,
    want_vst3: Option<bool>,
) -> Option<String> {
    if depth == 0 {
        return None;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return None;
    };
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_vst3_entry = ext == "vst3";
        let is_vst2_entry = ext == "dll" || ext == "so";
        if let Some(expect_vst3) = want_vst3 {
            if expect_vst3 && !is_vst3_entry {
                if p.is_dir() && !is_vst3_entry {
                    subdirs.push(p);
                }
                continue;
            }
            if !expect_vst3 && !is_vst2_entry {
                if p.is_dir() && !is_vst3_entry {
                    subdirs.push(p);
                }
                continue;
            }
        }
        #[cfg(target_os = "linux")]
        let is_plugin_entry = if allow_windows_pe {
            ext == "vst3" || ext == "dll"
        } else {
            (ext == "vst3" && p.is_dir() && p.join("Contents/x86_64-linux").is_dir()) || ext == "so"
        };
        #[cfg(not(target_os = "linux"))]
        let is_plugin_entry = {
            let _ = allow_windows_pe;
            ext == "vst3" || ext == "dll" || ext == "so"
        };
        if is_plugin_entry {
            let stem = p
                .file_stem()
                .and_then(|s| s.to_str())
                .map(slugify_name)
                .unwrap_or_default();
            if (!file_stem.is_empty() && stem == file_stem)
                || (!target_slug.is_empty() && stem == target_slug)
            {
                return Some(p.to_string_lossy().to_string());
            }
        } else if p.is_dir() && !is_vst3_entry {
            subdirs.push(p);
        }
    }
    for sub in subdirs {
        if let Some(found) = find_vst_in_dir_recursive(
            &sub,
            depth - 1,
            file_stem,
            target_slug,
            allow_windows_pe,
            want_vst3,
        ) {
            return Some(found);
        }
    }
    None
}

/// On Linux, map a Windows absolute path stored in an `.flp` (e.g. `C:\Program Files\VSTPlugins\Opus.dll`)
/// directly into the matching relative path inside a Wine/Proton `drive_c` prefix if it exists.
#[cfg(target_os = "linux")]
fn resolve_windows_path_in_proton_prefix(win_path: &str) -> Option<String> {
    let trimmed = win_path.trim();
    if trimmed.len() < 4 || trimmed.as_bytes()[1] != b':' {
        return None;
    }
    let rel = trimmed[2..].trim_start_matches(['\\', '/']).replace('\\', "/");
    if rel.is_empty() {
        return None;
    }
    let mut prefixes: Vec<PathBuf> = Vec::new();
    if let Ok(pfx_env) = std::env::var("PRISM_PROTON_PREFIX") {
        prefixes.push(PathBuf::from(pfx_env).join("drive_c"));
    }
    if let Ok(home) = std::env::var("HOME") {
        let h = PathBuf::from(home);
        prefixes.push(h.join(".local/share/prism-proton/pfx/drive_c"));
        prefixes.push(h.join(".wine/drive_c"));
    }
    for dc in prefixes {
        let cand = dc.join(&rel);
        if cand.exists() {
            return Some(cand.to_string_lossy().to_string());
        }
    }
    None
}

/// Resolve a wrapped VST3/VST2 plugin binary path:
/// 1. Exact path from Fruity Wrapper `Tag 55` if present on this machine (or exact mirrored `drive_c`
///    path inside the Proton/Wine prefix on Linux).
/// 2. Format-matched scan (`.vst3` for VST3 states, `.dll`/`.so` for VST2 states) so plugins that
///    ship BOTH formats (e.g. `Opus.vst3` + `Opus.dll`) NEVER cross-match an incompatible state blob!
/// 3. On Linux: prefers native Linux plugins, then PrismDAW's built-in Proton prefix Windows VST3/VST2
///    (`~/.local/share/prism-proton/pfx/drive_c/...` and `~/.wine/drive_c/...`), then yabridge.
fn resolve_installed_vst_path(wrapper: &FlpWrapperInfo) -> String {
    if !wrapper.binary_path.is_empty() && Path::new(&wrapper.binary_path).exists() {
        return wrapper.binary_path.clone();
    }

    #[cfg(target_os = "linux")]
    if !wrapper.binary_path.is_empty()
        && let Some(mapped) = resolve_windows_path_in_proton_prefix(&wrapper.binary_path)
    {
        return mapped;
    }

    let target_slug = slugify_name(&wrapper.plugin_name);
    let file_stem = cross_platform_file_stem(&wrapper.binary_path);

    let mut search_dirs: Vec<(PathBuf, bool)> = Vec::new();
    #[cfg(target_os = "windows")]
    {
        if wrapper.is_vst3 {
            search_dirs.push((PathBuf::from(r"C:\Program Files\Common Files\VST3"), true));
            search_dirs.push((PathBuf::from(r"C:\Program Files\Steinberg\VstPlugins"), true));
            search_dirs.push((PathBuf::from(r"C:\Program Files\Steinberg\VSTPlugins"), true));
            search_dirs.push((PathBuf::from(r"C:\Program Files\VSTPlugins"), true));
            search_dirs.push((PathBuf::from(r"C:\Program Files\Common Files\VST2"), true));
        } else {
            search_dirs.push((PathBuf::from(r"C:\Program Files\VSTPlugins"), true));
            search_dirs.push((PathBuf::from(r"C:\Program Files\Steinberg\VSTPlugins"), true));
            search_dirs.push((PathBuf::from(r"C:\Program Files\Steinberg\VstPlugins"), true));
            search_dirs.push((PathBuf::from(r"C:\Program Files\Common Files\VST2"), true));
            search_dirs.push((PathBuf::from(r"C:\Program Files\Common Files\VST3"), true));
        }
    }
    #[cfg(target_os = "linux")]
    {
        // 1. True native Linux system plugins first
        if wrapper.is_vst3 {
            search_dirs.push((PathBuf::from("/usr/lib/vst3"), false));
            search_dirs.push((PathBuf::from("/usr/local/lib/vst3"), false));
            search_dirs.push((PathBuf::from("/usr/lib/vst"), false));
            search_dirs.push((PathBuf::from("/usr/lib/lxvst"), false));
        } else {
            search_dirs.push((PathBuf::from("/usr/lib/vst"), false));
            search_dirs.push((PathBuf::from("/usr/lib/lxvst"), false));
            search_dirs.push((PathBuf::from("/usr/lib/vst3"), false));
            search_dirs.push((PathBuf::from("/usr/local/lib/vst3"), false));
        }

        // 2. Built-in Proton bridge Windows VST3 & VST2 folders (zero yabridge required!)
        let push_drive_c = |dirs: &mut Vec<(PathBuf, bool)>, dc: PathBuf, is_vst3: bool| {
            if is_vst3 {
                dirs.push((dc.join("Program Files/Common Files/VST3"), true));
                dirs.push((dc.join("Program Files/VSTPlugins"), true));
                dirs.push((dc.join("Program Files/Steinberg/VSTPlugins"), true));
                dirs.push((dc.join("Program Files/Steinberg/VstPlugins"), true));
                dirs.push((dc.join("Program Files/Common Files/VST2"), true));
            } else {
                dirs.push((dc.join("Program Files/VSTPlugins"), true));
                dirs.push((dc.join("Program Files/Steinberg/VSTPlugins"), true));
                dirs.push((dc.join("Program Files/Steinberg/VstPlugins"), true));
                dirs.push((dc.join("Program Files/Common Files/VST2"), true));
                dirs.push((dc.join("Program Files/Common Files/VST3"), true));
            }
        };
        if let Ok(pfx_env) = std::env::var("PRISM_PROTON_PREFIX") {
            push_drive_c(&mut search_dirs, PathBuf::from(pfx_env).join("drive_c"), wrapper.is_vst3);
        }
        if let Ok(home) = std::env::var("HOME") {
            let h = PathBuf::from(&home);
            for pfx_rel in [".local/share/prism-proton/pfx/drive_c", ".wine/drive_c"] {
                push_drive_c(&mut search_dirs, h.join(pfx_rel), wrapper.is_vst3);
            }
            // 3. Fallback: user native / yabridge Linux VST folders
            search_dirs.push((h.join(".vst3"), false));
            search_dirs.push((h.join(".vst"), false));
            search_dirs.push((h.join(".lxvst"), false));
            search_dirs.push((h.join(".local/share/yabridge"), false));
        }
    }

    // Pass 1: strictly match the wrapped plugin format (VST3 vs VST2) so binary & preset state align
    for (dir, allow_win) in &search_dirs {
        if let Some(found) = find_vst_in_dir_recursive(
            dir,
            4,
            &file_stem,
            &target_slug,
            *allow_win,
            Some(wrapper.is_vst3),
        ) {
            return found;
        }
    }
    // Pass 2: fallback to any matching stem if only the other format is installed on this OS
    for (dir, allow_win) in &search_dirs {
        if let Some(found) = find_vst_in_dir_recursive(
            dir,
            4,
            &file_stem,
            &target_slug,
            *allow_win,
            None,
        ) {
            return found;
        }
    }

    wrapper.binary_path.clone()
}

fn find_local_kit(slug: &str, flp_dir: Option<&Path>) -> Option<String> {
    let fname = format!("{slug}.prismkit");
    let mut candidates: Vec<PathBuf> = vec![
        PathBuf::from("kits").join(&fname),
        PathBuf::from("crates/prism-core/assets").join(&fname),
    ];
    if let Some(dir) = flp_dir {
        candidates.push(dir.join("kits").join(&fname));
        candidates.push(dir.join(&fname));
        if let Some(parent) = dir.parent() {
            candidates.push(parent.join("kits").join(&fname));
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        candidates.push(exe_dir.join("kits").join(&fname));
        let mut anc = exe_dir;
        for _ in 0..3 {
            if let Some(p) = anc.parent() {
                candidates.push(p.join("kits").join(&fname));
                anc = p;
            }
        }
    }
    if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        let h = PathBuf::from(home);
        candidates.push(h.join(".local/share/prismdaw/kits").join(&fname));
    }
    candidates
        .into_iter()
        .find(|p| p.exists())
        .map(|p| p.to_string_lossy().to_string())
}

/// Find the best `.prismkit` for a `(plugin_name, channel_name, preset_hash)` tuple:
/// 1. Exact preset-hash match `<plugin_slug>_<channel_slug>_<hash6>.prismkit` (zero collisions!)
/// 2. Canonical `<plugin_slug>_<channel_slug>.prismkit`
/// 3. `<channel_slug>.prismkit`
/// 4. `<plugin_slug>.prismkit` / fallback kit aliases.
fn find_kit_for_channel(
    plugin_name: &str,
    channel_name: &str,
    preset_hash: Option<&str>,
    flp_dir: Option<&Path>,
) -> Option<String> {
    if let Some(h) = preset_hash {
        let hashed = canonical_kit_slug_with_hash(plugin_name, channel_name, Some(h));
        if let Some(k) = find_local_kit(&hashed, flp_dir) {
            return Some(k);
        }
    }
    let canon = canonical_kit_slug(plugin_name, channel_name);
    if let Some(k) = find_local_kit(&canon, flp_dir) {
        return Some(k);
    }
    let ch_slug = slugify_name(channel_name);
    if let Some(k) = find_local_kit(&ch_slug, flp_dir) {
        return Some(k);
    }
    let pl_slug = slugify_name(plugin_name);
    // Optional fallback aliases for common guitar/bass kit stems when no canonical kit exists
    let low_ch = channel_name.to_ascii_lowercase();
    let legacy: Option<&str> = if pl_slug == "odin_iii" {
        if low_ch.contains("solid") {
            Some("odin_iii_rhythm")
        } else if low_ch.contains("chug") {
            Some("odin_iii_chug")
        } else if low_ch.contains("#2") {
            Some("odin_iii_lead2")
        } else {
            None
        }
    } else if pl_slug.contains("ample_bass") {
        Some("ample_bass_p")
    } else {
        None
    };
    if let Some(alias) = legacy
        && let Some(k) = find_local_kit(alias, flp_dir)
    {
        return Some(k);
    }
    if !pl_slug.is_empty()
        && let Some(k) = find_local_kit(&pl_slug, flp_dir)
    {
        return Some(k);
    }
    None
}

fn looks_like_drum_plugin(plugin_name: &str, channel_name: &str) -> bool {
    let hay = format!("{} {}", plugin_name, channel_name).to_ascii_lowercase();
    [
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
        "mtpower",
    ]
    .iter()
    .any(|kw| hay.contains(kw))
}

fn default_vst_mode(vst_path: &str) -> VstBackendMode {
    if !vst_path.is_empty() && Path::new(vst_path).exists() {
        VstBackendMode::NativeVst3
    } else {
        VstBackendMode::PortableKit
    }
}

/// FL Studio channel rack volume (`ev == 219`: `0..12800`, default `10000`) uses an ~`x^1.50` taper.
/// - For live VST3/VST2 plugins (nominal 0 dB output), `10000` maps cleanly to `0.94`.
fn fl_vst_vol_to_gain(vol_raw: i32) -> f32 {
    let norm = (vol_raw.clamp(0, 12800) as f32) / 10000.0;
    (norm.powf(1.50) * 0.94).clamp(0.0, 1.45)
}

/// For FL-native `.prismkit` tracks captured by `FL64.exe` at clean `vol=7000` headroom:
/// ratio = `(vol_raw / 7000)^1.50`, scaled by `1.86` to compensate PrismDAW's `-5.2 dB` master bus.
fn fl_native_kit_vol_to_gain(vol_raw: i32) -> f32 {
    let norm = (vol_raw.clamp(0, 12800) as f32) / 7000.0;
    (norm.powf(1.50) * 1.86).clamp(0.0, 2.40)
}

/// For FL Studio Sampler channels (loaded WAV/OGG/FL-OGG-in-WAV drum & audio samples):
/// uses FL's same `x^1.50` rack taper against `10000` with FL's `-5.2 dB` default Sampler level.
fn fl_sampler_vol_to_gain(vol_raw: i32, base: f32) -> f32 {
    let norm = (vol_raw.clamp(0, 12800) as f32) / 10000.0;
    (norm.powf(1.50) * base).clamp(0.0, 1.35)
}

fn fl_rack_pan_to_pan(pan_raw: i32) -> f32 {
    ((pan_raw - 6400) as f32 / 6400.0).clamp(-1.0, 1.0)
}

fn fl_mixer_vol_mult(vol_raw: i32) -> f32 {
    // FL Mixer insert fader (`ev == 225` 0x1fc0): default 12800 (0 dB), max ~16000 (+5.6 dB)
    let norm = (vol_raw.clamp(0, 16000) as f32) / 12800.0;
    norm.powf(1.50).clamp(0.0, 1.60)
}

struct ParsedFlpRaw {
    bpm: f64,
    ppq: u16,
    time_sig_num: u8,
    time_sig_den: u8,
    playlist_mode: bool,
    channels: HashMap<u16, RawChannel>,
    mixer_fx_names: HashMap<u8, Vec<String>>,
    mixer_vol_pan: HashMap<u8, (i32, i32)>,
    /// Notes grouped by `(pattern_id, channel_idx)` -> `(start_beat, dur_beats, key, vel_byte)`
    notes_by_pat_ch: HashMap<(u16, u16), Vec<(f64, f64, u8, u8)>>,
    /// Playlist pattern placements `(start_beat, length_beats, pat_id)` when in Song mode
    playlist_clips: Vec<(f64, f64, u16)>,
}

#[derive(Default)]
struct RawChannel {
    name: String,
    native_plugin: String,
    sample_path: Option<String>,
    wrapper: Option<FlpWrapperInfo>,
    preset_hash: Option<String>,
    enabled: Option<bool>,
    mixer_insert: u8,
    rack_pan_raw: Option<i32>,
    rack_vol_raw: Option<i32>,
    root_note: Option<u8>,
}

fn parse_flp_raw(data: &[u8]) -> Result<ParsedFlpRaw> {
    if data.len() < 22 || &data[0..4] != b"FLhd" {
        return Err(anyhow!("Not a valid FL Studio .flp file"));
    }
    let ppq = u16::from_le_bytes([data[12], data[13]]).max(1);
    let ppq_f = ppq as f64;
    let dt_pos = data
        .windows(4)
        .position(|w| w == b"FLdt")
        .ok_or_else(|| anyhow!("Missing FLdt data chunk in .flp"))?;

    let mut pos = dt_pos + 8;
    let end = data.len();

    let mut bpm = 140.0f64;
    let mut time_sig_num = 4u8;
    let mut time_sig_den = 4u8;
    let mut playlist_mode = false;
    let mut cur_ch: u16 = 0;
    let mut cur_pat: u16 = 1;
    let mut cur_mixer_insert: i32 = -1;
    let mut in_mixer = false;

    let mut channels: HashMap<u16, RawChannel> = HashMap::new();
    let mut mixer_fx_names: HashMap<u8, Vec<String>> = HashMap::new();
    let mut mixer_vol_pan: HashMap<u8, (i32, i32)> = HashMap::new();
    let mut notes_by_pat_ch: HashMap<(u16, u16), Vec<(f64, f64, u8, u8)>> = HashMap::new();
    let mut playlist_clips: Vec<(f64, f64, u16)> = Vec::new();

    while pos < end {
        let ev = data[pos];
        pos += 1;
        if ev < 64 {
            if pos >= end {
                break;
            }
            let bval = data[pos];
            pos += 1;
            if !in_mixer {
                match ev {
                    0 => {
                        if let Some(ch) = channels.get_mut(&cur_ch) {
                            ch.enabled = Some(bval != 0);
                        }
                    }
                    17 if bval > 0 && bval <= 16 => time_sig_num = bval,
                    18 if bval > 0 && bval <= 16 => time_sig_den = bval,
                    22 => {
                        channels.entry(cur_ch).or_default().mixer_insert = bval;
                    }
                    23 => playlist_mode = bval != 0,
                    _ => {}
                }
            }
        } else if ev < 128 {
            if pos + 2 > end {
                break;
            }
            let val = u16::from_le_bytes([data[pos], data[pos + 1]]);
            pos += 2;
            if ev == 64 && !in_mixer {
                cur_ch = val;
                channels.entry(cur_ch).or_default();
            } else if ev == 65 {
                cur_pat = val.max(1);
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
            let len = read_varint(data, &mut pos);
            if pos + len > end {
                break;
            }
            let chunk = &data[pos..pos + len];
            pos += len;

            if ev == 236 {
                cur_mixer_insert += 1;
                in_mixer = true;
            } else if ev == 201 && in_mixer && (0..=255).contains(&cur_mixer_insert) {
                let s = decode_fl_string(chunk);
                if !s.is_empty() {
                    mixer_fx_names
                        .entry(cur_mixer_insert as u8)
                        .or_default()
                        .push(s);
                }
            } else if ev == 225 {
                // FLP_InitCtrlRec: 12-byte records (u32, u32 param_id, i32 value)
                // Mixer insert i: hi = 0x2000 + i * 0x40, lo = 0x1fc0 (VOL) / 0x1fc1 (PAN)
                for rec in chunk.chunks_exact(12) {
                    let pid = u32::from_le_bytes([rec[4], rec[5], rec[6], rec[7]]);
                    let val = i32::from_le_bytes([rec[8], rec[9], rec[10], rec[11]]);
                    let hi = (pid >> 16) & 0xFFFF;
                    let lo = pid & 0xFFFF;
                    if (0x2000..=0x3FC0).contains(&hi) && (hi - 0x2000) % 0x40 == 0 {
                        let ins = ((hi - 0x2000) / 0x40) as usize;
                        if ins <= 125 {
                            let entry = mixer_vol_pan.entry(ins as u8).or_insert((12800, 0));
                            if lo == 0x1FC0 {
                                entry.0 = val;
                            } else if lo == 0x1FC1 {
                                entry.1 = val;
                            }
                        }
                    }
                }
            } else if !in_mixer && ev == 196 {
                let s = decode_fl_string(chunk);
                if !s.is_empty() {
                    channels.entry(cur_ch).or_default().sample_path = Some(s);
                }
            } else if !in_mixer && ev == 201 {
                let s = decode_fl_string(chunk);
                if !s.is_empty() {
                    let ch = channels.entry(cur_ch).or_default();
                    if ch.native_plugin.is_empty() {
                        ch.native_plugin = s;
                    }
                }
            } else if !in_mixer && ev == 203 {
                let s = decode_fl_string(chunk);
                if !s.is_empty() {
                    channels.entry(cur_ch).or_default().name = s;
                }
            } else if !in_mixer && ev == 215 && chunk.len() >= 20 {
                // FLP_ChanParams: offset 16 stores channel root MIDI note (default 60 = C5)
                let rn = i32::from_le_bytes([chunk[16], chunk[17], chunk[18], chunk[19]]);
                if (0..=127).contains(&rn) {
                    channels.entry(cur_ch).or_default().root_note = Some(rn as u8);
                }
            } else if !in_mixer && ev == 219 && chunk.len() >= 8 {
                let pan_raw = i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                let vol_raw = i32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
                let ch = channels.entry(cur_ch).or_default();
                ch.rack_pan_raw = Some(pan_raw);
                ch.rack_vol_raw = Some(vol_raw);
            } else if !in_mixer && ev == 213 {
                let ch = channels.entry(cur_ch).or_default();
                if !chunk.is_empty() && ch.preset_hash.is_none() {
                    ch.preset_hash = Some(preset_hash6(chunk));
                }
                if ch.wrapper.is_none()
                    && (ch.native_plugin.is_empty()
                        || ch.native_plugin.eq_ignore_ascii_case("fruity wrapper"))
                    && let Some(w) = parse_fruity_wrapper_tlv(chunk)
                {
                    if let Some(st) = &w.state_bytes {
                        ch.preset_hash = Some(preset_hash6(st));
                    }
                    ch.wrapper = Some(w);
                }
            } else if ev == 224 {
                for rec in chunk.chunks_exact(24) {
                    let start_ticks = u32::from_le_bytes([rec[0], rec[1], rec[2], rec[3]]) as f64;
                    let rack_ch = u16::from_le_bytes([rec[6], rec[7]]);
                    let dur_ticks = u32::from_le_bytes([rec[8], rec[9], rec[10], rec[11]]) as f64;
                    let key = u16::from_le_bytes([rec[12], rec[13]]).min(127) as u8;
                    let vel_byte = rec[21];

                    let start_beat = start_ticks / ppq_f;
                    let dur_beats = (dur_ticks / ppq_f).max(0.125);
                    notes_by_pat_ch
                        .entry((cur_pat, rack_ch))
                        .or_default()
                        .push((start_beat, dur_beats, key, vel_byte));
                }
            } else if ev == 233 && chunk.len() >= 32 {
                // FL Studio 20+ Playlist items (32-byte records)
                for rec in chunk.chunks_exact(32) {
                    let pos_ticks = i32::from_le_bytes([rec[0], rec[1], rec[2], rec[3]]);
                    let pat_base = u16::from_le_bytes([rec[4], rec[5]]);
                    let item_idx = u16::from_le_bytes([rec[6], rec[7]]);
                    let len_ticks = i32::from_le_bytes([rec[8], rec[9], rec[10], rec[11]]);
                    let flags = u32::from_le_bytes([rec[20], rec[21], rec[22], rec[23]]);
                    let muted = (flags & 0x2000) != 0;
                    if !muted && pos_ticks >= 0 && len_ticks > 0 && item_idx >= pat_base {
                        let pat_id = (item_idx - pat_base) + 1;
                        if pat_id >= 1 && pat_id <= 999 {
                            playlist_clips.push((
                                pos_ticks as f64 / ppq_f,
                                len_ticks as f64 / ppq_f,
                                pat_id,
                            ));
                        }
                    }
                }
            }
        }
    }

    Ok(ParsedFlpRaw {
        bpm,
        ppq,
        time_sig_num,
        time_sig_den,
        playlist_mode,
        channels,
        mixer_fx_names,
        mixer_vol_pan,
        notes_by_pat_ch,
        playlist_clips,
    })
}

/// Inspect any `.flp` file and return structured channel metadata (wrapped VST3/VST2,
/// FL-native generators, Sampler channels, exact note ranges, durations, and velocities).
pub fn inspect_flp_metadata(path: &Path) -> Result<FlpMetadata> {
    let data = std::fs::read(path)
        .with_context(|| format!("Failed to read FLP file {}", path.display()))?;
    let raw = parse_flp_raw(&data)?;

    let mut ch_notes: HashMap<u16, BTreeSet<u8>> = HashMap::new();
    let mut ch_max_dur: HashMap<u16, f64> = HashMap::new();
    let mut ch_vel_stats: HashMap<u16, (u8, u8, u64, u64)> = HashMap::new();
    for ((_, ch_idx), notes) in &raw.notes_by_pat_ch {
        for &(_, dur, key, vel) in notes {
            ch_notes.entry(*ch_idx).or_default().insert(key);
            let md = ch_max_dur.entry(*ch_idx).or_insert(0.0);
            if dur > *md {
                *md = dur;
            }
            let vs = ch_vel_stats.entry(*ch_idx).or_insert((127, 0, 0, 0));
            vs.0 = vs.0.min(vel);
            vs.1 = vs.1.max(vel);
            vs.2 += vel as u64;
            vs.3 += 1;
        }
    }

    let mut ch_ids: Vec<u16> = raw.channels.keys().copied().collect();
    ch_ids.sort();
    let mut channels = Vec::new();
    for ch_idx in ch_ids {
        let rc = &raw.channels[&ch_idx];
        let name = if !rc.name.is_empty() {
            rc.name.clone()
        } else if let Some(w) = &rc.wrapper
            && !w.plugin_name.is_empty()
        {
            w.plugin_name.clone()
        } else if !rc.native_plugin.is_empty() {
            rc.native_plugin.clone()
        } else {
            format!("Channel {}", ch_idx + 1)
        };
        let used_notes: Vec<u8> = ch_notes
            .get(&ch_idx)
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default();
        let (min_v, max_v, avg_v) = ch_vel_stats
            .get(&ch_idx)
            .filter(|v| v.3 > 0)
            .map(|v| (v.0, v.1, ((v.2 / v.3) as u8).clamp(40, 127)))
            .unwrap_or((100, 100, 100));
        channels.push(FlpChannelMeta {
            ch_idx,
            name,
            native_plugin: rc.native_plugin.clone(),
            sample_path: rc.sample_path.clone(),
            wrapper: rc.wrapper.clone(),
            preset_hash: rc.preset_hash.clone(),
            enabled: rc.enabled.unwrap_or(true),
            mixer_insert: rc.mixer_insert,
            rack_pan_raw: rc.rack_pan_raw.unwrap_or(6400),
            rack_vol_raw: rc.rack_vol_raw.unwrap_or(10000),
            root_note: rc.root_note.unwrap_or(60),
            used_notes,
            max_dur_beats: ch_max_dur.get(&ch_idx).copied().unwrap_or(1.0),
            min_velocity: min_v,
            max_velocity: max_v,
            avg_velocity: avg_v,
        });
    }

    Ok(FlpMetadata {
        bpm: raw.bpm,
        ppq: raw.ppq,
        time_sig_num: raw.time_sig_num,
        time_sig_den: raw.time_sig_den,
        channels,
    })
}

fn resolve_channel_instrument(
    ch: &RawChannel,
    ch_name: &str,
    avg_pitch: f64,
    mixer_vol_mult: f32,
    mixer_pan_add: f32,
    flp_dir: Option<&Path>,
) -> (InstrumentKind, f32, f32, i32) {
    let low = ch_name.to_ascii_lowercase();
    let rack_pan = ch.rack_pan_raw.map(fl_rack_pan_to_pan).unwrap_or(0.0);
    let rack_vol = ch.rack_vol_raw.unwrap_or(10000);
    let final_pan = (rack_pan + mixer_pan_add).clamp(-1.0, 1.0);

    // 1. Wrapped VST3 / VST2 plugin (`Fruity Wrapper` TLV — 100% generic for ANY VST!)
    if let Some(wrapper) = &ch.wrapper {
        let plugin_name = if !wrapper.plugin_name.is_empty() {
            wrapper.plugin_name.clone()
        } else {
            ch_name.to_string()
        };
        let vst_path = resolve_installed_vst_path(wrapper);
        let kit = find_kit_for_channel(&plugin_name, ch_name, ch.preset_hash.as_deref(), flp_dir);
        let is_drum_kit = looks_like_drum_plugin(&plugin_name, ch_name);
        let mode = default_vst_mode(&vst_path);
        let state_hex = wrapper
            .state_bytes
            .as_deref()
            .map(VstPluginParams::encode_state_hex);
        let vol = (fl_vst_vol_to_gain(rack_vol) * mixer_vol_mult).clamp(0.0, 1.8);
        let sort_order = if is_drum_kit {
            4
        } else if low.contains("lead") {
            0
        } else if low.contains("bass") || avg_pitch < 44.0 {
            2
        } else {
            1
        };
        return (
            InstrumentKind::VstPlugin(VstPluginParams {
                plugin_name,
                vst3_path: vst_path,
                kit_path: kit,
                is_drum_kit,
                mode,
                vst3_state_hex: state_hex,
            }),
            vol,
            final_pan,
            sort_order,
        );
    }

    // 2. Native FL Studio generator (Harmor, Sytrus, FLEX, Harmless, 3x Osc, Sakura, etc.)
    if !ch.native_plugin.is_empty() && !ch.native_plugin.eq_ignore_ascii_case("fruity wrapper") {
        let np = &ch.native_plugin;
        if let Some(kit) = find_kit_for_channel(np, ch_name, ch.preset_hash.as_deref(), flp_dir) {
            let vol = (fl_native_kit_vol_to_gain(rack_vol) * mixer_vol_mult).clamp(0.0, 2.4);
            let sort_order = if low.contains("lead") {
                0
            } else if low.contains("bass") || avg_pitch < 42.0 {
                1
            } else if low.contains("ep") || low.contains("piano") || low.contains("keys") {
                2
            } else {
                3
            };
            return (
                InstrumentKind::VstPlugin(VstPluginParams {
                    plugin_name: format!("{np} ({ch_name})"),
                    vst3_path: String::new(),
                    kit_path: Some(kit),
                    is_drum_kit: false,
                    mode: VstBackendMode::PortableKit,
                    vst3_state_hex: None,
                }),
                vol,
                final_pan,
                sort_order,
            );
        }
    }

    // 3. Audio / Drum Sampler channel (`ev == 196` sample file OR drum channel name)
    let is_drum_sample = ch.sample_path.is_some()
        || low.contains("kick")
        || low.contains("snare")
        || low.contains("clap")
        || low.contains("hat")
        || low.contains("ch ")
        || low.contains("hh");
    if is_drum_sample {
        let resolved = resolve_fl_sample_path(ch.sample_path.as_deref(), ch_name, flp_dir);
        let has_real_wav = resolved.is_some();
        let (builtin, base_gain, sort_order) = if low.contains("kick") {
            (BuiltinDrum::Kick, 0.81, 4)
        } else if low.contains("snareclap") || low.contains("clap") {
            (BuiltinDrum::ClapSnare, 0.81, 5)
        } else if low.contains("snare") {
            (BuiltinDrum::Snare, 0.81, 6)
        } else if low.contains("hat") || low.contains("ch ") || low.contains("hh") {
            (
                BuiltinDrum::ClosedHat,
                if has_real_wav { 0.81 } else { 0.58 },
                7,
            )
        } else {
            (BuiltinDrum::Snare, 0.81, 6)
        };
        let mut params = SamplerParams::drum(builtin, resolved.as_deref());
        params.root_note = ch.root_note.unwrap_or(60);
        let vol = (fl_sampler_vol_to_gain(rack_vol, base_gain) * mixer_vol_mult).clamp(0.0, 1.5);
        return (InstrumentKind::Sampler(params), vol, final_pan, sort_order);
    }

    // 4. Built-in PrismSynth fallback when an FL-native synth kit hasn't been captured yet
    let (preset, base_vol, sort_order) = if low.contains("lead") {
        (PrismSynthParams::preset_truckin_lead(), 0.68, 0)
    } else if low.contains("bass") || avg_pitch < 42.0 {
        (PrismSynthParams::preset_truckin_bass(), 0.80, 1)
    } else if low.contains("moonlight") || low.contains("ep") || low.contains("piano") {
        (PrismSynthParams::preset_moonlight_ep(), 0.52, 2)
    } else if low.contains("pumpkin") || low.contains("pad") || low.contains("string") {
        (PrismSynthParams::preset_pumpkin_pad(), 0.50, 3)
    } else {
        (PrismSynthParams::preset_truckin_lead(), 0.65, 3)
    };
    (
        InstrumentKind::PrismSynth(preset),
        (base_vol * mixer_vol_mult).clamp(0.0, 1.5),
        final_pan,
        sort_order,
    )
}

/// Import any FL Studio `.flp` project file generically (tempo, time signature, wrapped VST3/VST2
/// plugins + states, FL-native `.prismkit` instruments, FL Sampler WAV/OGG/0x674f samples,
/// channel rack + mixer insert levels/pans/FX, and Pattern or Song Playlist arrangements).
pub fn import_flp_file(path: &Path) -> Result<Project> {
    let data = std::fs::read(path)
        .with_context(|| format!("Failed to read FLP file {}", path.display()))?;
    let raw = parse_flp_raw(&data)?;

    let song_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Imported FLP")
        .to_string();

    let mut project = Project {
        name: song_name,
        bpm: raw.bpm,
        time_sig_num: raw.time_sig_num,
        time_sig_den: raw.time_sig_den,
        loop_enabled: true,
        loop_start_beat: 0.0,
        loop_end_beat: 16.0,
        master_volume: 0.92,
        global_vst_mode: GlobalVstOverride::PerTrack,
        next_id: 1,
        tracks: Vec::new(),
        patterns: Vec::new(),
    };

    // Determine whether to assemble multi-pattern Song Mode clips or single Pattern notes
    let use_playlist = raw.playlist_mode
        && raw.playlist_clips.iter().any(|(_, _, pid)| {
            raw.notes_by_pat_ch
                .keys()
                .any(|(p, _)| p == pid)
        });

    // Gather all active channels that actually have notes
    let mut active_channels: BTreeSet<u16> = BTreeSet::new();
    for (&(_, ch_idx), notes) in &raw.notes_by_pat_ch {
        if !notes.is_empty() {
            active_channels.insert(ch_idx);
        }
    }

    struct BuiltTrack {
        sort_order: i32,
        ch_idx: u16,
        name: String,
        instrument: InstrumentKind,
        volume: f32,
        pan: f32,
        mute: bool,
        fx: crate::TrackFxParams,
        /// `(pattern_label, pat_notes, placements: Vec<(start_beat, length_beats)>)`
        clips_spec: Vec<(String, Vec<(f64, f64, u8, f32)>, Vec<(f64, f64)>)>,
    }

    let mut built: Vec<BuiltTrack> = Vec::new();
    let empty_ch = RawChannel::default();

    for ch_idx in active_channels {
        let rc = raw.channels.get(&ch_idx).unwrap_or(&empty_ch);
        let ch_name = if !rc.name.is_empty() {
            rc.name.clone()
        } else if let Some(w) = &rc.wrapper
            && !w.plugin_name.is_empty()
        {
            w.plugin_name.clone()
        } else if !rc.native_plugin.is_empty() {
            rc.native_plugin.clone()
        } else {
            format!("Channel {}", ch_idx + 1)
        };

        // Gather notes across patterns for pitch stats & clips
        let mut all_pitches = Vec::new();
        let mut clips_spec: Vec<(String, Vec<(f64, f64, u8, f32)>, Vec<(f64, f64)>)> = Vec::new();

        if use_playlist {
            let mut pat_ids: BTreeSet<u16> = BTreeSet::new();
            for &(p, c) in raw.notes_by_pat_ch.keys() {
                if c == ch_idx {
                    pat_ids.insert(p);
                }
            }
            for pat_id in pat_ids {
                let Some(pnotes) = raw.notes_by_pat_ch.get(&(pat_id, ch_idx)) else {
                    continue;
                };
                if pnotes.is_empty() {
                    continue;
                }
                let placements: Vec<(f64, f64)> = raw
                    .playlist_clips
                    .iter()
                    .filter(|(_, _, pid)| *pid == pat_id)
                    .map(|&(st, len, _)| (st, len))
                    .collect();
                if placements.is_empty() {
                    continue;
                }
                let mut conv: Vec<(f64, f64, u8, f32)> = pnotes
                    .iter()
                    .map(|&(s, d, k, vb)| {
                        all_pitches.push(k as f64);
                        (s, d, k, (vb as f32 / 127.0).clamp(0.05, 1.0))
                    })
                    .collect();
                conv.sort_by(|a, b| a.0.total_cmp(&b.0));
                clips_spec.push((format!("{ch_name} P{pat_id}"), conv, placements));
            }
        }

        // Pattern mode (or Song mode fallback if a channel wasn't placed in Playlist)
        if clips_spec.is_empty() {
            let mut merged: Vec<(f64, f64, u8, f32)> = Vec::new();
            for (&(_, c), pnotes) in &raw.notes_by_pat_ch {
                if c == ch_idx {
                    for &(s, d, k, vb) in pnotes {
                        all_pitches.push(k as f64);
                        merged.push((s, d, k, (vb as f32 / 127.0).clamp(0.05, 1.0)));
                    }
                }
            }
            if merged.is_empty() {
                continue;
            }
            merged.sort_by(|a, b| a.0.total_cmp(&b.0));
            let max_end = merged
                .iter()
                .map(|(s, d, _, _)| s + d)
                .fold(4.0_f64, f64::max);
            let pat_len = (max_end / 4.0).ceil().max(1.0) * 4.0;
            clips_spec.push((format!("{ch_name} Pat"), merged, vec![(0.0, pat_len)]));
        }

        let avg_pitch = if all_pitches.is_empty() {
            60.0
        } else {
            all_pitches.iter().sum::<f64>() / all_pitches.len() as f64
        };

        let (ins_vol_raw, ins_pan_raw) = raw
            .mixer_vol_pan
            .get(&rc.mixer_insert)
            .copied()
            .unwrap_or((12800, 0));
        let mixer_vol_mult = fl_mixer_vol_mult(ins_vol_raw);
        let mixer_pan_add = (ins_pan_raw as f32 / 6400.0).clamp(-1.0, 1.0);

        let (inst, vol, pan, sort_order) = resolve_channel_instrument(
            rc,
            &ch_name,
            avg_pitch,
            mixer_vol_mult,
            mixer_pan_add,
            path.parent(),
        );

        // Auto-map FL Studio native mixer insert FX (Soundgoodizer, Maximus, Compressor, Reeverb 2)
        let mut fx = crate::TrackFxParams::default();
        if let Some(fx_list) = raw.mixer_fx_names.get(&rc.mixer_insert) {
            let is_drums = matches!(&inst, InstrumentKind::VstPlugin(v) if v.is_drum_kit);
            let joined = fx_list.join(" ").to_ascii_lowercase();
            let has_sg = joined.contains("soundgoodizer");
            let has_max = joined.contains("maximus");
            let has_comp = joined.contains("compressor");
            let has_rev = joined.contains("reeverb") || joined.contains("reverb");
            if has_sg || has_max || has_comp {
                fx.multiband_punch = if is_drums {
                    0.82
                } else if has_sg && has_max {
                    0.55
                } else if has_sg || has_max {
                    0.42
                } else {
                    0.25
                };
                if is_drums {
                    fx.low_punch_db = 5.5;
                    fx.high_air_db = 7.2;
                } else if has_sg || has_max {
                    fx.low_punch_db = 1.5;
                    fx.high_air_db = 1.8;
                }
            }
            if has_rev {
                fx.reverb_mix = 0.22;
            }
        }

        built.push(BuiltTrack {
            sort_order,
            ch_idx,
            name: ch_name,
            instrument: inst,
            volume: vol,
            pan,
            mute: !rc.enabled.unwrap_or(true),
            fx,
            clips_spec,
        });
    }

    built.sort_by_key(|t| (t.sort_order, t.ch_idx));

    for (ti, bt) in built.into_iter().enumerate() {
        let mut track_clips = Vec::new();
        for (pat_label, notes, placements) in bt.clips_spec {
            let max_end = notes
                .iter()
                .map(|(s, d, _, _)| s + d)
                .fold(4.0_f64, f64::max);
            let pat_len = (max_end / 4.0).ceil().max(1.0) * 4.0;
            let pat_id = project.alloc_id();
            let mut pat = Pattern::new(pat_id, pat_label, pat_len);
            for (start_beat, duration_beats, pitch, velocity) in notes {
                let nid = project.alloc_id();
                pat.notes.push(Note {
                    id: nid,
                    pitch,
                    start_beat,
                    duration_beats,
                    velocity,
                });
            }
            project.patterns.push(pat);
            for (start_beat, length_beats) in placements {
                let clip_id = project.alloc_id();
                track_clips.push(PlaylistClip {
                    id: clip_id,
                    pattern_id: pat_id,
                    start_beat,
                    length_beats,
                });
            }
        }

        let track_id = project.alloc_id();
        project.tracks.push(Track {
            id: track_id,
            name: bt.name,
            color: TRACK_PALETTE[ti % TRACK_PALETTE.len()],
            instrument: bt.instrument,
            volume: bt.volume,
            pan: bt.pan,
            mute: bt.mute,
            solo: false,
            fx: bt.fx,
            clips: track_clips,
        });
    }

    if project.tracks.is_empty() {
        return Ok(Project::new_empty());
    }

    project.loop_end_beat = project.total_beats();
    Ok(project)
}
