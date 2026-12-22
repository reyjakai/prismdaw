use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScannedPlugin {
    pub name: String,
    pub path: PathBuf,
}

/// Resolve a `.vst3` file OR `.vst3` bundle folder to its actual loadable native dynamic library.
pub fn resolve_vst3_binary(path: &Path) -> Option<PathBuf> {
    if path.is_file() {
        #[cfg(target_os = "linux")]
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("so")) {
            return None;
        }
        return Some(path.to_path_buf());
    }
    if !path.is_dir() {
        return None;
    }

    #[cfg(target_os = "windows")]
    let arch_dir = path.join("Contents").join("x86_64-win");
    #[cfg(target_os = "linux")]
    let arch_dir = path.join("Contents").join("x86_64-linux");
    #[cfg(target_os = "macos")]
    let arch_dir = path.join("Contents").join("MacOS");

    if arch_dir.is_dir()
        && let Ok(entries) = std::fs::read_dir(&arch_dir)
    {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                #[cfg(target_os = "windows")]
                if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("vst3") || e.eq_ignore_ascii_case("dll")) {
                    return Some(p);
                }
                #[cfg(target_os = "linux")]
                if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("so")) {
                    return Some(p);
                }
                #[cfg(target_os = "macos")]
                return Some(p);
            }
        }
    }
    None
}

fn walk_vst_dir(dir: &Path, depth: usize, allow_vst2: bool, found: &mut Vec<ScannedPlugin>) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext == "vst3" {
            let loadable = resolve_vst3_binary(&p).is_some()
                || {
                    #[cfg(target_os = "linux")]
                    {
                        crate::proton_bridge::is_windows_plugin_path(&p)
                    }
                    #[cfg(not(target_os = "linux"))]
                    {
                        false
                    }
                };
            if loadable {
                let name = p
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Unknown VST3")
                    .to_string();
                found.push(ScannedPlugin { name, path: p });
            }
        } else if allow_vst2 && p.is_file() && (ext == "dll" || ext == "so") {
            #[cfg(target_os = "linux")]
            let loadable = ext == "so" || crate::proton_bridge::is_windows_plugin_path(&p);
            #[cfg(not(target_os = "linux"))]
            let loadable = ext == "dll";
            if loadable {
                let name = p
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Unknown VST2")
                    .to_string();
                found.push(ScannedPlugin { name, path: p });
            }
        } else if p.is_dir() {
            // Recurse into vendor / yabridge subfolders (e.g. ~/.vst3/yabridge/Odin III.vst3)
            walk_vst_dir(&p, depth - 1, allow_vst2, found);
        }
    }
}

/// Scan standard system VST3 & VST2 directories (including nested vendor & Linux Proton/yabridge folders).
pub fn scan_system_vst3() -> Vec<ScannedPlugin> {
    let mut dirs: Vec<(PathBuf, bool, usize)> = Vec::new();
    #[cfg(target_os = "windows")]
    {
        dirs.push((PathBuf::from(r"C:\Program Files\Common Files\VST3"), false, 4));
        dirs.push((PathBuf::from(r"C:\Program Files\VSTPlugins"), true, 2));
        dirs.push((PathBuf::from(r"C:\Program Files\Steinberg\VSTPlugins"), true, 2));
        dirs.push((PathBuf::from(r"C:\Program Files\Steinberg\VstPlugins"), true, 2));
        dirs.push((PathBuf::from(r"C:\Program Files\Common Files\VST2"), true, 2));
    }
    #[cfg(target_os = "linux")]
    {
        dirs.push((PathBuf::from("/usr/lib/vst3"), false, 4));
        dirs.push((PathBuf::from("/usr/local/lib/vst3"), false, 4));
        dirs.push((PathBuf::from("/usr/lib/vst"), true, 2));
        dirs.push((PathBuf::from("/usr/lib/lxvst"), true, 2));
        let push_drive_c = |out: &mut Vec<(PathBuf, bool, usize)>, dc: PathBuf| {
            out.push((dc.join("Program Files/Common Files/VST3"), false, 4));
            out.push((dc.join("Program Files/VSTPlugins"), true, 2));
            out.push((dc.join("Program Files/Steinberg/VSTPlugins"), true, 2));
            out.push((dc.join("Program Files/Steinberg/VstPlugins"), true, 2));
            out.push((dc.join("Program Files/Common Files/VST2"), true, 2));
        };
        if let Ok(pfx_env) = std::env::var("PRISM_PROTON_PREFIX") {
            push_drive_c(&mut dirs, PathBuf::from(pfx_env).join("drive_c"));
        }
        if let Ok(home) = std::env::var("HOME") {
            let h = PathBuf::from(home);
            push_drive_c(&mut dirs, h.join(".local/share/prism-proton/pfx/drive_c"));
            push_drive_c(&mut dirs, h.join(".wine/drive_c"));
            dirs.push((h.join(".vst3"), false, 4));
            dirs.push((h.join(".vst"), true, 2));
            dirs.push((h.join(".lxvst"), true, 2));
            dirs.push((h.join(".local/share/yabridge"), true, 3));
        }
    }

    let mut found = Vec::new();
    let mut seen_keys = std::collections::HashSet::new();
    let mut seen_vst3_names = std::collections::HashSet::new();
    for (dir, allow_vst2, max_depth) in dirs {
        let mut dir_found = Vec::new();
        walk_vst_dir(&dir, max_depth, allow_vst2, &mut dir_found);
        for mut p in dir_found {
            let is_vst3 = p
                .path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("vst3"));
            let base_low = p.name.to_lowercase();
            // Preserve priority order (native Linux -> Proton prefix -> Wine -> yabridge)
            // without duplicating symlinked or bridged plugins, while allowing both VST3 & VST2!
            if seen_keys.insert((base_low.clone(), is_vst3)) {
                if is_vst3 {
                    seen_vst3_names.insert(base_low);
                } else if seen_vst3_names.contains(&base_low) {
                    p.name = format!("{} (VST2)", p.name);
                }
                found.push(p);
            }
        }
    }
    found.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    found
}
