use crate::user_data::{default_project_roots, default_sample_roots};
use egui::{self, Color32};
use prism_core::{BuiltinDrum, PrismSynthParams};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserFileKind {
    Project,
    Audio,
}

#[derive(Debug, Clone)]
pub enum BrowserNode {
    Dir {
        name: String,
        children: Vec<BrowserNode>,
    },
    File {
        name: String,
        path: PathBuf,
        kind: BrowserFileKind,
    },
}

pub struct BrowserRoot {
    pub label: String,
    pub path: PathBuf,
    pub nodes: Vec<BrowserNode>,
}

pub enum BrowserAction {
    LoadExample(&'static str),
    OpenProjectFile(PathBuf),
    PreviewSample(PathBuf),
    LoadSampleToTrack(PathBuf),
    PreviewBuiltinDrum(BuiltinDrum),
    LoadBuiltinDrumToTrack(BuiltinDrum),
    ApplySynthPreset(PrismSynthParams),
    AddCustomFolder(PathBuf),
    RemoveCustomFolder(PathBuf),
}

pub struct BrowserState {
    pub search: String,
    pub project_roots: Vec<BrowserRoot>,
    pub sample_roots: Vec<BrowserRoot>,
    pub custom_roots: Vec<BrowserRoot>,
}

impl BrowserState {
    pub fn new(custom_folders: &[PathBuf]) -> Self {
        let mut st = Self {
            search: String::new(),
            project_roots: Vec::new(),
            sample_roots: Vec::new(),
            custom_roots: Vec::new(),
        };
        st.refresh(custom_folders);
        st
    }

    pub fn refresh(&mut self, custom_folders: &[PathBuf]) {
        self.project_roots = default_project_roots()
            .into_iter()
            .map(|(label, path)| {
                let nodes = scan_folder(&path, 0, 3, true, false);
                BrowserRoot {
                    label,
                    path,
                    nodes,
                }
            })
            .filter(|r| !r.nodes.is_empty())
            .collect();

        self.sample_roots = default_sample_roots()
            .into_iter()
            .map(|(label, path)| {
                let nodes = scan_folder(&path, 0, 3, false, true);
                BrowserRoot {
                    label,
                    path,
                    nodes,
                }
            })
            .filter(|r| !r.nodes.is_empty())
            .collect();

        self.custom_roots = custom_folders
            .iter()
            .filter(|p| p.exists())
            .map(|path| {
                let label = path
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| path.display().to_string());
                let nodes = scan_folder(path, 0, 3, true, true);
                BrowserRoot {
                    label,
                    path: path.clone(),
                    nodes,
                }
            })
            .collect();
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        user_presets: &[PrismSynthParams],
    ) -> Vec<BrowserAction> {
        let mut actions = Vec::new();

        // Header bar: BROWSER + Add Folder + Refresh
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("BROWSER")
                    .strong()
                    .color(Color32::from_rgb(245, 185, 95)),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .small_button("+ Folder")
                    .on_hover_text("Pin a projects or samples folder (e.g. Lyria drums)")
                    .clicked()
                    && let Some(dir) = rfd::FileDialog::new().pick_folder()
                {
                    actions.push(BrowserAction::AddCustomFolder(dir));
                }
            });
        });

        // Search filter bar
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("Search files, samples, presets...")
                    .desired_width(ui.available_width() - 22.0),
            );
            if !self.search.is_empty() && ui.small_button("×").clicked() {
                self.search.clear();
            }
        });
        ui.separator();

        let query = self.search.trim().to_lowercase();
        let searching = !query.is_empty();

        egui::ScrollArea::vertical()
            .id_salt("fl_browser_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // 1. Example Songs (built-in)
                let examples = [
                    ("Cyberspace (DP3Softworks)", "cyberspace"),
                    ("Default Starter Beat", "starter"),
                ];
                let matching_ex: Vec<_> = examples
                    .iter()
                    .filter(|(name, _)| !searching || name.to_lowercase().contains(&query))
                    .collect();
                if !matching_ex.is_empty() {
                    egui::CollapsingHeader::new(
                        egui::RichText::new("Example Songs")
                            .strong()
                            .color(Color32::from_rgb(130, 215, 255)),
                    )
                    .default_open(true)
                    .show(ui, |ui| {
                        for &&(label, key) in &matching_ex {
                            let resp = ui.selectable_label(false, label);
                            if resp.clicked() {
                                actions.push(BrowserAction::LoadExample(key));
                            }
                            resp.on_hover_text("Click to load example project");
                        }
                    });
                }

                // 2. Built-in Drum Synth Voices (click = audition, double-click/+ = load/add track)
                let matching_drums: Vec<BuiltinDrum> = BuiltinDrum::all()
                    .iter()
                    .copied()
                    .filter(|d| !searching || d.label().to_lowercase().contains(&query))
                    .collect();
                if !matching_drums.is_empty() {
                    egui::CollapsingHeader::new(
                        egui::RichText::new("Built-in Drums")
                            .strong()
                            .color(Color32::from_rgb(245, 168, 92)),
                    )
                    .default_open(true)
                    .show(ui, |ui| {
                        for drum in matching_drums {
                            ui.horizontal(|ui| {
                                let resp = ui.selectable_label(false, drum.label());
                                if resp.clicked() {
                                    actions.push(BrowserAction::PreviewBuiltinDrum(drum));
                                }
                                if resp.double_clicked() {
                                    actions.push(BrowserAction::LoadBuiltinDrumToTrack(drum));
                                }
                                resp.on_hover_text("Click to audition • Double-click or '+' to load");
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .small_button("+")
                                            .on_hover_text("Assign to active Sampler or add Drum track")
                                            .clicked()
                                        {
                                            actions.push(BrowserAction::LoadBuiltinDrumToTrack(drum));
                                        }
                                    },
                                );
                            });
                        }
                    });
                }

                // 3. PrismSynth Presets (Built-in + User Saved)
                let builtins = PrismSynthParams::presets();
                let matching_builtin: Vec<_> = builtins
                    .iter()
                    .filter(|p| !searching || p.preset_name.to_lowercase().contains(&query))
                    .collect();
                let matching_user: Vec<_> = user_presets
                    .iter()
                    .filter(|p| !searching || p.preset_name.to_lowercase().contains(&query))
                    .collect();

                if !matching_builtin.is_empty() || !matching_user.is_empty() {
                    egui::CollapsingHeader::new(
                        egui::RichText::new("Synth Presets")
                            .strong()
                            .color(Color32::from_rgb(225, 138, 228)),
                    )
                    .default_open(searching || !matching_user.is_empty())
                    .show(ui, |ui| {
                        if !matching_user.is_empty() {
                            ui.label(
                                egui::RichText::new("User Presets")
                                    .small()
                                    .strong()
                                    .color(Color32::from_rgb(130, 232, 165)),
                            );
                            for pr in matching_user {
                                let resp = ui.selectable_label(false, &pr.preset_name);
                                if resp.clicked() {
                                    actions.push(BrowserAction::ApplySynthPreset(pr.clone()));
                                }
                                resp.on_hover_text("Click to apply to active Synth (or add Synth track)");
                            }
                            ui.add_space(3.0);
                        }
                        if !matching_builtin.is_empty() {
                            ui.label(
                                egui::RichText::new("Built-in Presets")
                                    .small()
                                    .strong()
                                    .color(Color32::from_gray(165)),
                            );
                            for pr in matching_builtin {
                                let resp = ui.selectable_label(false, &pr.preset_name);
                                if resp.clicked() {
                                    actions.push(BrowserAction::ApplySynthPreset(pr.clone()));
                                }
                                resp.on_hover_text("Click to apply to active Synth (or add Synth track)");
                            }
                        }
                    });
                }

                // 4. Existing Projects (PrismDAW + FL Studio projects)
                if !self.project_roots.is_empty() {
                    egui::CollapsingHeader::new(
                        egui::RichText::new("Projects")
                            .strong()
                            .color(Color32::from_rgb(122, 232, 168)),
                    )
                    .default_open(true)
                    .show(ui, |ui| {
                        for root in &self.project_roots {
                            if !searching || nodes_match(&root.nodes, &query) {
                                egui::CollapsingHeader::new(&root.label)
                                    .id_salt(("proj_root", &root.path))
                                    .default_open(searching)
                                    .show(ui, |ui| {
                                        render_nodes(ui, &root.nodes, &query, &mut actions);
                                    });
                            }
                        }
                    });
                }

                // 5. Samples & Packs (auto-discovered + user-pinned folders)
                egui::CollapsingHeader::new(
                    egui::RichText::new("Samples & Folders")
                        .strong()
                        .color(Color32::from_rgb(245, 208, 102)),
                )
                .default_open(true)
                .show(ui, |ui| {
                    if self.sample_roots.is_empty() && self.custom_roots.is_empty() {
                        ui.label(
                            egui::RichText::new("Click '+ Folder' above to pin your samples or Lyria drum kits.")
                                .small()
                                .color(Color32::from_gray(150)),
                        );
                    }
                    for root in &self.custom_roots {
                        if !searching || nodes_match(&root.nodes, &query) {
                            ui.horizontal(|ui| {
                                egui::CollapsingHeader::new(&root.label)
                                    .id_salt(("custom_root", &root.path))
                                    .default_open(true)
                                    .show(ui, |ui| {
                                        render_nodes(ui, &root.nodes, &query, &mut actions);
                                    });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::TOP),
                                    |ui| {
                                        if ui
                                            .small_button("×")
                                            .on_hover_text("Unpin folder")
                                            .clicked()
                                        {
                                            actions.push(BrowserAction::RemoveCustomFolder(
                                                root.path.clone(),
                                            ));
                                        }
                                    },
                                );
                            });
                        }
                    }
                    for root in &self.sample_roots {
                        if !searching || nodes_match(&root.nodes, &query) {
                            egui::CollapsingHeader::new(&root.label)
                                .id_salt(("sample_root", &root.path))
                                .default_open(searching)
                                .show(ui, |ui| {
                                    render_nodes(ui, &root.nodes, &query, &mut actions);
                                });
                        }
                    }
                });
            });

        actions
    }
}

fn nodes_match(nodes: &[BrowserNode], query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    for n in nodes {
        match n {
            BrowserNode::File { name, .. } => {
                if name.to_lowercase().contains(query) {
                    return true;
                }
            }
            BrowserNode::Dir { name, children } => {
                if name.to_lowercase().contains(query) || nodes_match(children, query) {
                    return true;
                }
            }
        }
    }
    false
}

fn render_nodes(
    ui: &mut egui::Ui,
    nodes: &[BrowserNode],
    query: &str,
    actions: &mut Vec<BrowserAction>,
) {
    let searching = !query.is_empty();
    for node in nodes {
        match node {
            BrowserNode::Dir { name, children } => {
                if searching && !name.to_lowercase().contains(query) && !nodes_match(children, query)
                {
                    continue;
                }
                let child_query = if name.to_lowercase().contains(query) {
                    ""
                } else {
                    query
                };
                egui::CollapsingHeader::new(
                    egui::RichText::new(name).color(Color32::from_gray(208)),
                )
                .default_open(searching)
                .show(ui, |ui| {
                    render_nodes(ui, children, child_query, actions);
                });
            }
            BrowserNode::File { name, path, kind } => {
                if searching && !name.to_lowercase().contains(query) {
                    continue;
                }
                match kind {
                    BrowserFileKind::Project => {
                        let resp = ui.selectable_label(
                            false,
                            egui::RichText::new(name).color(Color32::from_rgb(170, 232, 198)),
                        );
                        if resp.clicked() {
                            actions.push(BrowserAction::OpenProjectFile(path.clone()));
                        }
                        resp.on_hover_text(format!("Click to open/import\n{}", path.display()));
                    }
                    BrowserFileKind::Audio => {
                        ui.horizontal(|ui| {
                            let resp = ui.selectable_label(
                                false,
                                egui::RichText::new(name).color(Color32::from_rgb(235, 224, 185)),
                            );
                            if resp.clicked() {
                                actions.push(BrowserAction::PreviewSample(path.clone()));
                            }
                            if resp.double_clicked() {
                                actions.push(BrowserAction::LoadSampleToTrack(path.clone()));
                            }
                            resp.on_hover_text(format!(
                                "Click to preview • Double-click or '+' to load\n{}",
                                path.display()
                            ));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .small_button("+")
                                        .on_hover_text("Load sample into active Sampler or new Drum track")
                                        .clicked()
                                    {
                                        actions.push(BrowserAction::LoadSampleToTrack(path.clone()));
                                    }
                                },
                            );
                        });
                    }
                }
            }
        }
    }
}

fn scan_folder(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    want_projects: bool,
    want_audio: bool,
) -> Vec<BrowserNode> {
    if depth > max_depth {
        return Vec::new();
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    let mut files = Vec::new();

    for entry in rd.flatten().take(240) {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            if depth < max_depth {
                let children = scan_folder(&path, depth + 1, max_depth, want_projects, want_audio);
                if !children.is_empty() {
                    dirs.push(BrowserNode::Dir { name, children });
                }
            }
        } else {
            let low = name.to_ascii_lowercase();
            let kind = if want_projects
                && (low.ends_with(".prism.json") || low.ends_with(".flp") || low.ends_with(".mid"))
            {
                Some(BrowserFileKind::Project)
            } else if want_audio
                && (low.ends_with(".wav") || low.ends_with(".ogg") || low.ends_with(".mp3"))
            {
                Some(BrowserFileKind::Audio)
            } else {
                None
            };
            if let Some(kind) = kind {
                files.push(BrowserNode::File { name, path, kind });
            }
        }
    }

    dirs.sort_by(|a, b| {
        let an = match a {
            BrowserNode::Dir { name, .. } => name.to_lowercase(),
            _ => String::new(),
        };
        let bn = match b {
            BrowserNode::Dir { name, .. } => name.to_lowercase(),
            _ => String::new(),
        };
        an.cmp(&bn)
    });
    files.sort_by(|a, b| {
        let an = match a {
            BrowserNode::File { name, .. } => name.to_lowercase(),
            _ => String::new(),
        };
        let bn = match b {
            BrowserNode::File { name, .. } => name.to_lowercase(),
            _ => String::new(),
        };
        an.cmp(&bn)
    });

    dirs.extend(files);
    dirs
}
