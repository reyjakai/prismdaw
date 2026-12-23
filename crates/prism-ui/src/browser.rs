use crate::theme::{self, AMBER, BG_WELL, BORDER_SUBTLE, CYAN, EMERALD, GOLD, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, VIOLET};
use crate::user_data::{default_kit_roots, default_project_roots, default_sample_roots};
use egui::{self, Color32, CornerRadius, Sense, Stroke, Vec2};
use prism_core::{BuiltinDrum, PrismSynthParams};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserFileKind {
    Project,
    Audio,
    Kit,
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

/// Payload carried when dragging an item from the FL-style Browser onto a track card!
#[derive(Debug, Clone)]
pub enum BrowserDragPayload {
    Sample(PathBuf),
    BuiltinDrum(BuiltinDrum),
    SynthPreset(PrismSynthParams),
    Kit(PathBuf),
}

impl BrowserDragPayload {
    pub fn display_label(&self) -> String {
        match self {
            BrowserDragPayload::Sample(p) | BrowserDragPayload::Kit(p) => p
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "File".into()),
            BrowserDragPayload::BuiltinDrum(d) => d.label().to_string(),
            BrowserDragPayload::SynthPreset(pr) => pr.preset_name.clone(),
        }
    }
}

pub enum BrowserAction {
    LoadExample(&'static str),
    OpenProjectFile(PathBuf),
    CaptureFlpKits(PathBuf),
    PreviewSample(PathBuf),
    ReplaceActiveWithSample(PathBuf),
    AddSampleAsNewTrack(PathBuf),
    PreviewBuiltinDrum(BuiltinDrum),
    ReplaceActiveWithDrum(BuiltinDrum),
    AddDrumAsNewTrack(BuiltinDrum),
    ApplySynthPresetToActive(PrismSynthParams),
    AddSynthPresetAsNewTrack(PrismSynthParams),
    ReplaceActiveWithKit(PathBuf),
    AddKitAsNewTrack(PathBuf),
    StartDrag(BrowserDragPayload),
    RevealInExplorer(PathBuf),
    AddCustomFolder(PathBuf),
    RemoveCustomFolder(PathBuf),
}

pub struct BrowserState {
    pub search: String,
    pub selected_key: Option<String>,
    pub project_roots: Vec<BrowserRoot>,
    pub kit_roots: Vec<BrowserRoot>,
    pub sample_roots: Vec<BrowserRoot>,
    pub custom_roots: Vec<BrowserRoot>,
}

impl BrowserState {
    pub fn new(custom_folders: &[PathBuf]) -> Self {
        let mut st = Self {
            search: String::new(),
            selected_key: None,
            project_roots: Vec::new(),
            kit_roots: Vec::new(),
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
                let nodes = scan_folder(&path, 0, 3, true, false, false);
                BrowserRoot { label, path, nodes }
            })
            .filter(|r| !r.nodes.is_empty())
            .collect();

        self.kit_roots = default_kit_roots()
            .into_iter()
            .map(|(label, path)| {
                let nodes = scan_folder(&path, 0, 2, false, false, true);
                BrowserRoot { label, path, nodes }
            })
            .filter(|r| !r.nodes.is_empty())
            .collect();

        self.sample_roots = default_sample_roots()
            .into_iter()
            .map(|(label, path)| {
                let nodes = scan_folder(&path, 0, 3, false, true, false);
                BrowserRoot { label, path, nodes }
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
                let nodes = scan_folder(path, 0, 3, true, true, true);
                BrowserRoot { label, path: path.clone(), nodes }
            })
            .collect();
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        user_presets: &[PrismSynthParams],
    ) -> Vec<BrowserAction> {
        let mut actions = Vec::new();

        // Header bar: BROWSER + Add Folder
        ui.horizontal(|ui| {
            theme::section_header(ui, "BROWSER", TEXT_MUTED);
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

        ui.add_space(2.0);
        // Recessed Search Well (fixed max width so SidePanel never drifts wider on repaint!)
        let search_w = (ui.available_width() - 28.0).clamp(90.0, 290.0);
        egui::Frame::NONE
            .fill(BG_WELL)
            .corner_radius(CornerRadius::same(5))
            .inner_margin(egui::Margin::symmetric(6, 3))
            .stroke(Stroke::new(0.8_f32, BORDER_SUBTLE))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.search)
                            .frame(false)
                            .hint_text("Search projects, kits, samples...")
                            .desired_width(search_w),
                    );
                    if !self.search.is_empty() && ui.small_button("×").clicked() {
                        self.search.clear();
                    }
                });
            });
        ui.add_space(4.0);

        let query = self.search.trim().to_lowercase();
        let searching = !query.is_empty();

        egui::ScrollArea::vertical()
            .id_salt("fl_browser_scroll")
            .auto_shrink([true, false])
            .show(ui, |ui| {
                // 1. Example Songs (double-click or right-click -> Load so single-click never wipes work!)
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
                            .size(11.5)
                            .color(TEXT_PRIMARY),
                    )
                    .default_open(true)
                    .show(ui, |ui| {
                        for &&(label, key) in &matching_ex {
                            let sel_id = format!("ex:{key}");
                            let is_sel = self.selected_key.as_deref() == Some(sel_id.as_str());
                            let resp = ui.selectable_label(is_sel, label);
                            if resp.clicked() {
                                self.selected_key = Some(sel_id);
                            }
                            if resp.double_clicked() {
                                actions.push(BrowserAction::LoadExample(key));
                            }
                            resp.context_menu(|ui| {
                                if ui.button("Load Example Song").clicked() {
                                    actions.push(BrowserAction::LoadExample(key));
                                    ui.close_menu();
                                }
                            });
                            resp.on_hover_text("Double-click or Right-click → Load Example Song");
                        }
                    });
                }

                // 2. Built-in Drum Synth Voices (click = audition, drag onto any track to replace, right-click menu)
                let matching_drums: Vec<BuiltinDrum> = BuiltinDrum::all()
                    .iter()
                    .copied()
                    .filter(|d| !searching || d.label().to_lowercase().contains(&query))
                    .collect();
                if !matching_drums.is_empty() {
                    egui::CollapsingHeader::new(
                        egui::RichText::new("Built-in Drums")
                            .strong()
                            .size(11.5)
                            .color(TEXT_PRIMARY),
                    )
                    .default_open(true)
                    .show(ui, |ui| {
                        for drum in matching_drums {
                            let sel_id = format!("drum:{}", drum.label());
                            let is_sel = self.selected_key.as_deref() == Some(sel_id.as_str());
                            ui.horizontal(|ui| {
                                let resp = ui.add(
                                    egui::Button::new(drum.label())
                                        .frame(false)
                                        .selected(is_sel)
                                        .sense(Sense::click_and_drag()),
                                );
                                if resp.clicked() {
                                    self.selected_key = Some(sel_id);
                                    actions.push(BrowserAction::PreviewBuiltinDrum(drum));
                                }
                                if resp.drag_started() {
                                    actions.push(BrowserAction::PreviewBuiltinDrum(drum));
                                    actions.push(BrowserAction::StartDrag(
                                        BrowserDragPayload::BuiltinDrum(drum),
                                    ));
                                }
                                if resp.double_clicked() {
                                    actions.push(BrowserAction::ReplaceActiveWithDrum(drum));
                                }
                                resp.context_menu(|ui| {
                                    if ui.button("Preview").clicked() {
                                        actions.push(BrowserAction::PreviewBuiltinDrum(drum));
                                        ui.close_menu();
                                    }
                                    if ui.button("Replace Active Track").clicked() {
                                        actions.push(BrowserAction::ReplaceActiveWithDrum(drum));
                                        ui.close_menu();
                                    }
                                    if ui.button("Add as New Drum Track").clicked() {
                                        actions.push(BrowserAction::AddDrumAsNewTrack(drum));
                                        ui.close_menu();
                                    }
                                });
                                resp.on_hover_text(
                                    "Click to preview • Drag onto any track to replace • Right-click for options",
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .small_button("+")
                                            .on_hover_text("Add as new Drum track")
                                            .clicked()
                                        {
                                            actions.push(BrowserAction::AddDrumAsNewTrack(drum));
                                        }
                                    },
                                );
                            });
                        }
                    });
                }

                // 3. PrismSynth Presets (Built-in + User Saved — drag onto track, double-click, or right-click)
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
                            .size(11.5)
                            .color(TEXT_PRIMARY),
                    )
                    .default_open(searching || !matching_user.is_empty())
                    .show(ui, |ui| {
                        let render_preset_row =
                            |ui: &mut egui::Ui,
                             pr: &PrismSynthParams,
                             selected_key: &mut Option<String>,
                             actions: &mut Vec<BrowserAction>| {
                                let sel_id = format!("preset:{}", pr.preset_name);
                                let is_sel = selected_key.as_deref() == Some(sel_id.as_str());
                                let resp = ui.add(
                                    egui::Button::new(&pr.preset_name)
                                        .frame(false)
                                        .selected(is_sel)
                                        .sense(Sense::click_and_drag()),
                                );
                                if resp.clicked() {
                                    *selected_key = Some(sel_id);
                                }
                                if resp.drag_started() {
                                    actions.push(BrowserAction::StartDrag(
                                        BrowserDragPayload::SynthPreset(pr.clone()),
                                    ));
                                }
                                if resp.double_clicked() {
                                    actions.push(BrowserAction::ApplySynthPresetToActive(
                                        pr.clone(),
                                    ));
                                }
                                resp.context_menu(|ui| {
                                    if ui.button("Apply to Active Track").clicked() {
                                        actions.push(BrowserAction::ApplySynthPresetToActive(
                                            pr.clone(),
                                        ));
                                        ui.close_menu();
                                    }
                                    if ui.button("Add as New Synth Track").clicked() {
                                        actions.push(BrowserAction::AddSynthPresetAsNewTrack(
                                            pr.clone(),
                                        ));
                                        ui.close_menu();
                                    }
                                });
                                resp.on_hover_text(
                                    "Drag onto any track to replace • Double-click or Right-click to load",
                                );
                            };

                        if !matching_user.is_empty() {
                            ui.label(
                                egui::RichText::new("User Presets")
                                    .small()
                                    .strong()
                                    .color(Color32::from_rgb(130, 232, 165)),
                            );
                            for pr in matching_user {
                                render_preset_row(ui, pr, &mut self.selected_key, &mut actions);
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
                                render_preset_row(ui, pr, &mut self.selected_key, &mut actions);
                            }
                        }
                    });
                }

                // 4. Captured Portable Kits (.prismkit — Harmor, VSTs, zero-dep on Win & Linux!)
                if !self.kit_roots.is_empty() {
                    egui::CollapsingHeader::new(
                        egui::RichText::new("Captured Kits")
                            .strong()
                            .size(11.5)
                            .color(TEXT_PRIMARY),
                    )
                    .default_open(true)
                    .show(ui, |ui| {
                        for root in &self.kit_roots {
                            if !searching || nodes_match(&root.nodes, &query) {
                                egui::CollapsingHeader::new(&root.label)
                                    .id_salt(("kit_root", &root.path))
                                    .default_open(searching)
                                    .show(ui, |ui| {
                                        render_nodes(
                                            ui,
                                            &root.nodes,
                                            &query,
                                            &mut self.selected_key,
                                            &mut actions,
                                        );
                                    });
                            }
                        }
                    });
                }

                // 5. Existing Projects (PrismDAW + FL Studio projects)
                if !self.project_roots.is_empty() {
                    egui::CollapsingHeader::new(
                        egui::RichText::new("Projects")
                            .strong()
                            .size(11.5)
                            .color(TEXT_PRIMARY),
                    )
                    .default_open(true)
                    .show(ui, |ui| {
                        for root in &self.project_roots {
                            if !searching || nodes_match(&root.nodes, &query) {
                                egui::CollapsingHeader::new(&root.label)
                                    .id_salt(("proj_root", &root.path))
                                    .default_open(searching)
                                    .show(ui, |ui| {
                                        render_nodes(
                                            ui,
                                            &root.nodes,
                                            &query,
                                            &mut self.selected_key,
                                            &mut actions,
                                        );
                                    });
                            }
                        }
                    });
                }

                // 5. Samples & Packs (auto-discovered + user-pinned folders)
                egui::CollapsingHeader::new(
                    egui::RichText::new("Samples & Folders")
                        .strong()
                        .size(11.5)
                        .color(TEXT_PRIMARY),
                )
                .default_open(true)
                .show(ui, |ui| {
                    if self.sample_roots.is_empty() && self.custom_roots.is_empty() {
                        ui.label(
                            egui::RichText::new(
                                "Click '+ Folder' above to pin your samples or Lyria drum kits.",
                            )
                            .small()
                            .color(TEXT_MUTED),
                        );
                    }
                    let _ = (AMBER, CYAN, EMERALD, GOLD, VIOLET, TEXT_SECONDARY, Vec2::ZERO);
                    for root in &self.custom_roots {
                        if !searching || nodes_match(&root.nodes, &query) {
                            ui.horizontal(|ui| {
                                egui::CollapsingHeader::new(&root.label)
                                    .id_salt(("custom_root", &root.path))
                                    .default_open(true)
                                    .show(ui, |ui| {
                                        render_nodes(
                                            ui,
                                            &root.nodes,
                                            &query,
                                            &mut self.selected_key,
                                            &mut actions,
                                        );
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
                                    render_nodes(
                                        ui,
                                        &root.nodes,
                                        &query,
                                        &mut self.selected_key,
                                        &mut actions,
                                    );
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
    selected_key: &mut Option<String>,
    actions: &mut Vec<BrowserAction>,
) {
    let searching = !query.is_empty();
    for node in nodes {
        match node {
            BrowserNode::Dir { name, children } => {
                if searching
                    && !name.to_lowercase().contains(query)
                    && !nodes_match(children, query)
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
                    render_nodes(ui, children, child_query, selected_key, actions);
                });
            }
            BrowserNode::File { name, path, kind } => {
                if searching && !name.to_lowercase().contains(query) {
                    continue;
                }
                let sel_id = format!("file:{}", path.display());
                let is_sel = selected_key.as_deref() == Some(sel_id.as_str());
                match kind {
                    BrowserFileKind::Project => {
                        let resp = ui.selectable_label(
                            is_sel,
                            egui::RichText::new(name).color(Color32::from_rgb(170, 232, 198)),
                        );
                        if resp.clicked() {
                            *selected_key = Some(sel_id);
                        }
                        if resp.double_clicked() {
                            actions.push(BrowserAction::OpenProjectFile(path.clone()));
                        }
                        resp.context_menu(|ui| {
                            if ui.button("Load / Import Project").clicked() {
                                actions.push(BrowserAction::OpenProjectFile(path.clone()));
                                ui.close_menu();
                            }
                            if path
                                .extension()
                                .and_then(|s| s.to_str())
                                .is_some_and(|e| e.eq_ignore_ascii_case("flp"))
                                && ui.button("Import & Capture Harmor / FL Kits").clicked()
                            {
                                actions.push(BrowserAction::CaptureFlpKits(path.clone()));
                                ui.close_menu();
                            }
                            if ui.button("Reveal in File Explorer").clicked() {
                                actions.push(BrowserAction::RevealInExplorer(path.clone()));
                                ui.close_menu();
                            }
                        });
                        resp.on_hover_text(format!(
                            "Double-click or Right-click → Load\n{}",
                            path.display()
                        ));
                    }
                    BrowserFileKind::Audio => {
                        ui.horizontal(|ui| {
                            let resp = ui.add(
                                egui::Button::new(
                                    egui::RichText::new(name)
                                        .color(Color32::from_rgb(235, 224, 185)),
                                )
                                .frame(false)
                                .selected(is_sel)
                                .sense(Sense::click_and_drag()),
                            );
                            if resp.clicked() {
                                *selected_key = Some(sel_id);
                                actions.push(BrowserAction::PreviewSample(path.clone()));
                            }
                            if resp.drag_started() {
                                actions.push(BrowserAction::PreviewSample(path.clone()));
                                actions.push(BrowserAction::StartDrag(
                                    BrowserDragPayload::Sample(path.clone()),
                                ));
                            }
                            if resp.double_clicked() {
                                actions.push(BrowserAction::ReplaceActiveWithSample(path.clone()));
                            }
                            resp.context_menu(|ui| {
                                if ui.button("Preview Sample").clicked() {
                                    actions.push(BrowserAction::PreviewSample(path.clone()));
                                    ui.close_menu();
                                }
                                if ui.button("Replace Active Track").clicked() {
                                    actions.push(BrowserAction::ReplaceActiveWithSample(
                                        path.clone(),
                                    ));
                                    ui.close_menu();
                                }
                                if ui.button("Add as New Sampler Track").clicked() {
                                    actions.push(BrowserAction::AddSampleAsNewTrack(path.clone()));
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui.button("Reveal in File Explorer").clicked() {
                                    actions.push(BrowserAction::RevealInExplorer(path.clone()));
                                    ui.close_menu();
                                }
                            });
                            resp.on_hover_text(format!(
                                "Click to preview • Drag onto any track to replace • Right-click for options\n{}",
                                path.display()
                            ));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .small_button("+")
                                        .on_hover_text("Add as new Sampler track")
                                        .clicked()
                                    {
                                        actions.push(BrowserAction::AddSampleAsNewTrack(
                                            path.clone(),
                                        ));
                                    }
                                },
                            );
                        });
                    }
                    BrowserFileKind::Kit => {
                        let nice = name.strip_suffix(".prismkit").unwrap_or(name);
                        ui.horizontal(|ui| {
                            let resp = ui.add(
                                egui::Button::new(
                                    egui::RichText::new(nice)
                                        .color(Color32::from_rgb(142, 232, 192)),
                                )
                                .frame(false)
                                .selected(is_sel)
                                .sense(Sense::click_and_drag()),
                            );
                            if resp.clicked() {
                                *selected_key = Some(sel_id);
                            }
                            if resp.drag_started() {
                                actions.push(BrowserAction::StartDrag(
                                    BrowserDragPayload::Kit(path.clone()),
                                ));
                            }
                            if resp.double_clicked() {
                                actions.push(BrowserAction::ReplaceActiveWithKit(path.clone()));
                            }
                            resp.context_menu(|ui| {
                                if ui.button("Replace Active Track").clicked() {
                                    actions.push(BrowserAction::ReplaceActiveWithKit(path.clone()));
                                    ui.close_menu();
                                }
                                if ui.button("Add as New Kit Track").clicked() {
                                    actions.push(BrowserAction::AddKitAsNewTrack(path.clone()));
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui.button("Reveal in File Explorer").clicked() {
                                    actions.push(BrowserAction::RevealInExplorer(path.clone()));
                                    ui.close_menu();
                                }
                            });
                            resp.on_hover_text(format!(
                                "Drag onto any track to replace • Double-click or '+' to load\n{}",
                                path.display()
                            ));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .small_button("+")
                                        .on_hover_text("Add as new Portable Kit track")
                                        .clicked()
                                    {
                                        actions.push(BrowserAction::AddKitAsNewTrack(path.clone()));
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
    want_kits: bool,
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
                let children = scan_folder(
                    &path,
                    depth + 1,
                    max_depth,
                    want_projects,
                    want_audio,
                    want_kits,
                );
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
            } else if want_kits && low.ends_with(".prismkit") {
                Some(BrowserFileKind::Kit)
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
