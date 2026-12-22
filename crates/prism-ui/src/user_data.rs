use prism_core::PrismSynthParams;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Cross-platform config & user-data directory for PrismDAW:
/// - Windows: `%APPDATA%\PrismDAW`
/// - Linux: `$XDG_CONFIG_HOME/prismdaw` or `$HOME/.config/prismdaw`
/// - macOS: `$HOME/Library/Application Support/PrismDAW`
pub fn prism_config_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata).join("PrismDAW");
        }
        if let Ok(profile) = std::env::var("USERPROFILE") {
            return PathBuf::from(profile)
                .join("AppData")
                .join("Roaming")
                .join("PrismDAW");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("PrismDAW");
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            if !xdg.trim().is_empty() {
                return PathBuf::from(xdg).join("prismdaw");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(".config").join("prismdaw");
        }
    }
    std::env::temp_dir().join("prismdaw")
}

/// Cross-platform user Documents directory (for auto-discovering Projects & Samples folders).
pub fn user_documents_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        if let Ok(profile) = std::env::var("USERPROFILE") {
            let docs = PathBuf::from(profile).join("Documents");
            if docs.exists() {
                return Some(docs);
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(home) = std::env::var("HOME") {
            let docs = PathBuf::from(&home).join("Documents");
            if docs.exists() {
                return Some(docs);
            }
            return Some(PathBuf::from(home));
        }
    }
    None
}

/// Persistent app settings (window maximized/size, panel toggles, pinned browser folders).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    /// Remember whether PrismDAW was maximized (defaults to `true` so it opens full-screen-ish!).
    #[serde(default = "default_true")]
    pub window_maximized: bool,
    #[serde(default = "default_win_w")]
    pub window_width: u32,
    #[serde(default = "default_win_h")]
    pub window_height: u32,
    #[serde(default = "default_true")]
    pub show_browser: bool,
    #[serde(default = "default_true")]
    pub show_playlist: bool,
    #[serde(default = "default_true")]
    pub show_mixer: bool,
    #[serde(default)]
    pub browser_folders: Vec<PathBuf>,
}

fn default_true() -> bool {
    true
}
fn default_win_w() -> u32 {
    1600
}
fn default_win_h() -> u32 {
    960
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            window_maximized: true,
            window_width: 1600,
            window_height: 960,
            show_browser: true,
            show_playlist: true,
            show_mixer: true,
            browser_folders: Vec::new(),
        }
    }
}

impl AppConfig {
    fn config_path() -> PathBuf {
        prism_config_dir().join("config.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Ok(mut cfg) = serde_json::from_str::<Self>(&text)
        {
            cfg.window_width = cfg.window_width.clamp(960, 7680);
            cfg.window_height = cfg.window_height.clamp(620, 4320);
            return cfg;
        }
        Self::default()
    }

    pub fn save(&self) {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, json);
        }
    }
}

/// Directory storing user-saved `PrismSynth` presets (`*.json`).
pub fn user_presets_dir() -> PathBuf {
    prism_config_dir().join("presets")
}

/// Persistent cross-platform directory storing captured `.prismkit` instruments (Harmor, VSTs, etc.).
pub fn user_kits_dir() -> PathBuf {
    prism_config_dir().join("kits")
}

/// Returns `true` if `name` matches one of the built-in factory presets (always protected!).
pub fn is_builtin_preset_name(name: &str) -> bool {
    PrismSynthParams::presets()
        .iter()
        .any(|p| p.preset_name.eq_ignore_ascii_case(name.trim()))
}

fn preset_slug(name: &str) -> String {
    let mut slug: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    while slug.contains("__") {
        slug = slug.replace("__", "_");
    }
    let trimmed = slug.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "custom_preset".into()
    } else {
        trimmed
    }
}

pub fn load_user_presets() -> Vec<PrismSynthParams> {
    let dir = user_presets_dir();
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return out;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.extension()
            .and_then(|s| s.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("json"))
            && let Ok(text) = std::fs::read_to_string(&p)
            && let Ok(params) = serde_json::from_str::<PrismSynthParams>(&text)
        {
            out.push(params);
        }
    }
    out.sort_by(|a, b| a.preset_name.to_lowercase().cmp(&b.preset_name.to_lowercase()));
    out
}

pub fn save_user_preset(params: &PrismSynthParams) -> Result<PathBuf, String> {
    let name = params.preset_name.trim();
    if name.is_empty() {
        return Err("Preset name cannot be empty.".into());
    }
    if is_builtin_preset_name(name) {
        return Err(format!(
            "'{name}' is a built-in preset — choose a new name to save a custom preset."
        ));
    }
    let dir = user_presets_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not create presets dir: {e}"))?;
    let path = dir.join(format!("{}.json", preset_slug(name)));
    let json = serde_json::to_string_pretty(params)
        .map_err(|e| format!("Failed to serialize preset: {e}"))?;
    std::fs::write(&path, json).map_err(|e| format!("Failed to write preset: {e}"))?;
    Ok(path)
}

pub fn delete_user_preset(name: &str) -> Result<(), String> {
    if is_builtin_preset_name(name) {
        return Err("Built-in factory presets cannot be deleted.".into());
    }
    let dir = user_presets_dir();
    let target_slug = preset_slug(name);
    let exact = dir.join(format!("{target_slug}.json"));
    if exact.exists() {
        std::fs::remove_file(&exact).map_err(|e| format!("Failed to delete preset: {e}"))?;
        return Ok(());
    }
    // Fallback: scan directory by preset_name field
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().and_then(|s| s.to_str()) == Some("json")
                && let Ok(text) = std::fs::read_to_string(&p)
                && let Ok(pr) = serde_json::from_str::<PrismSynthParams>(&text)
                && pr.preset_name.eq_ignore_ascii_case(name)
            {
                std::fs::remove_file(&p)
                    .map_err(|e| format!("Failed to delete preset: {e}"))?;
                return Ok(());
            }
        }
    }
    Err(format!("User preset '{name}' not found on disk."))
}

/// Auto-discovered default project & sample folders shown in the FL-style Browser.
pub fn default_project_roots() -> Vec<(String, PathBuf)> {
    let mut roots = Vec::new();
    if let Some(docs) = user_documents_dir() {
        let prism_proj = docs.join("PrismDAW").join("Projects");
        if prism_proj.exists() {
            roots.push(("PrismDAW Projects".into(), prism_proj));
        }
        let fl_proj = docs.join("Image-Line").join("FL Studio").join("Projects");
        if fl_proj.exists() {
            roots.push(("FL Studio Projects".into(), fl_proj));
        }
    }
    roots
}

pub fn default_kit_roots() -> Vec<(String, PathBuf)> {
    let mut roots = Vec::new();
    let user_kits = user_kits_dir();
    if user_kits.exists() {
        roots.push(("My Captured Kits".into(), user_kits));
    }
    let local_kits = PathBuf::from("kits");
    if local_kits.exists() {
        roots.push(("Local Kits".into(), local_kits));
    }
    if let Some(docs) = user_documents_dir() {
        let doc_kits = docs.join("PrismDAW").join("Kits");
        if doc_kits.exists() {
            roots.push(("Documents Kits".into(), doc_kits));
        }
    }
    roots
}

pub fn default_sample_roots() -> Vec<(String, PathBuf)> {
    let mut roots = Vec::new();
    if let Some(docs) = user_documents_dir() {
        let prism_samples = docs.join("PrismDAW").join("Samples");
        if prism_samples.exists() {
            roots.push(("PrismDAW Samples".into(), prism_samples));
        }
        let fl_packs = docs.join("Image-Line").join("FL Studio").join("Audio");
        if fl_packs.exists() {
            roots.push(("FL Studio Audio".into(), fl_packs));
        }
    }
    // Also check any installed Image-Line FL Studio factory Packs folder on Windows (version-agnostic)
    #[cfg(target_os = "windows")]
    {
        let il_dir = Path::new(r"C:\Program Files\Image-Line");
        if let Ok(rd) = std::fs::read_dir(il_dir) {
            let mut fl_dirs: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_dir()
                        && p.file_name()
                            .and_then(|s| s.to_str())
                            .is_some_and(|n| n.starts_with("FL Studio"))
                })
                .collect();
            fl_dirs.sort();
            fl_dirs.reverse(); // Prefer newest installed version
            for d in fl_dirs {
                let packs = d.join("Data").join("Patches").join("Packs");
                if packs.exists() {
                    roots.push(("FL Packs".into(), packs));
                    break;
                }
            }
        }
    }
    roots
}
