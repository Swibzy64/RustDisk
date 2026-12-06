#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod integration;
mod ntfs;
mod scanner;
mod treemap;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::Instant;

use eframe::egui;
use egui::{Color32, CornerRadius, RichText, Stroke};

use integration::{
    check_for_updates, install_explorer_menu, is_explorer_menu_installed, open_url,
    remove_explorer_menu, AppSettings, UpdateInfo, APP_VERSION,
};
use ntfs::{is_elevated, relaunch_as_admin};
use scanner::{
    breadcrumbs, file_name, find_duplicates, human_size, list_drives, scan, DriveInfo,
    DuplicateGroup, FileEntry, Progress, ScanResult,
};
use treemap::{draw_treemap, truncate_label, TreemapAction};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn open_in_explorer(path: &Path) {
    let arg = if path.is_dir() {
        path.display().to_string()
    } else {
        format!("/select,{}", path.display())
    };
    let _ = Command::new("explorer").arg(arg).spawn();
}

fn usage_colour(fraction: f32) -> Color32 {
    if fraction < 0.70 {
        Color32::from_rgb(66, 152, 124)
    } else if fraction < 0.90 {
        Color32::from_rgb(196, 138, 58)
    } else {
        Color32::from_rgb(198, 78, 88)
    }
}

fn configure_style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_corner_radius = CornerRadius::same(6);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(4);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(4);
    visuals.widgets.active.corner_radius = CornerRadius::same(4);
    visuals.selection.bg_fill = Color32::from_rgb(52, 96, 154);
    visuals.selection.stroke = Stroke::new(1.0, Color32::from_rgb(110, 170, 245));
    ctx.set_visuals(visuals);
}

// ---------------------------------------------------------------------------
// GUI State
// ---------------------------------------------------------------------------

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Folders,
    Largest,
    Types,
    Duplicates,
    EmptyFolders,
    Search,
}

enum Action {
    Scan(String),
    CancelScan,
    Back,
    Forward,
    Up,
    Home,
    RefreshDrives,
    Select(PathBuf),
    Highlight(PathBuf, u64, bool),
    ToggleCheck(PathBuf, bool),
    OpenExplorer(PathBuf),
    CopyPath(PathBuf),
    DeleteOne(PathBuf, u64, bool, bool),
    DeleteChecked(bool),
    ClearChecked,
    Export,
    Browse,
    Search,
    ClearSearch,
    StartDuplicates,
    CancelDuplicates,
    SelectDuplicateCopies,
    SelectAllEmpty,
    RelaunchAdmin,
}

struct DeleteDone {
    scan_id: u64,
    items: Vec<(PathBuf, bool)>,
    outcome: Result<(), String>,
}

enum ConfirmTarget {
    Single(PathBuf, u64, bool),
    Bulk(Vec<(PathBuf, bool)>, u64),
}

struct App {
    settings: AppSettings,
    elevated: bool,
    explorer_menu_installed: bool,
    show_settings: bool,

    path_input: String,
    result: Option<ScanResult>,
    scanning: bool,
    scan_id: u64,
    progress: Arc<Progress>,
    cancel_flag: Option<Arc<AtomicBool>>,
    rx: Option<Receiver<(u64, Option<ScanResult>)>>,

    selected: Option<PathBuf>,
    history_back: Vec<PathBuf>,
    history_forward: Vec<PathBuf>,
    tab: Tab,
    started: Option<Instant>,
    message: String,
    message_is_error: bool,

    search_query: String,
    search_results: Option<Vec<(PathBuf, u64, bool)>>,
    highlight: Option<(PathBuf, u64, bool)>,
    checked: HashSet<PathBuf>,
    size_lookup: HashMap<PathBuf, (u64, bool)>,

    empty_folders: Vec<PathBuf>,

    dup_min_size: u64,
    dup_scanning: bool,
    dup_checked: Arc<AtomicU64>,
    dup_cancel: Option<Arc<AtomicBool>>,
    dup_rx: Option<Receiver<Vec<DuplicateGroup>>>,
    dup_groups: Option<Vec<DuplicateGroup>>,

    confirm_delete: Option<ConfirmTarget>,
    deleting_count: usize,
    delete_rx: Option<Receiver<DeleteDone>>,
    delete_tx: Option<Sender<DeleteDone>>,

    update_checking: bool,
    update_info: Option<UpdateInfo>,
    update_status: String,
    update_rx: Option<Receiver<Result<Option<UpdateInfo>, String>>>,

    drives: Vec<DriveInfo>,
    first_frame: bool,
    focus_search: bool,
}

impl App {
    fn new(settings: AppSettings, initial_path: Option<String>) -> Self {
        let (delete_tx, delete_rx) = channel();
        let path_input = initial_path.unwrap_or_else(|| {
            if Path::new(&settings.last_path).exists() {
                settings.last_path.clone()
            } else {
                let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
                format!("{drive}\\")
            }
        });
        Self {
            elevated: is_elevated(),
            explorer_menu_installed: is_explorer_menu_installed(),
            show_settings: false,
            settings,
            path_input,
            result: None,
            scanning: false,
            scan_id: 0,
            progress: Arc::new(Progress::default()),
            cancel_flag: None,
            rx: None,
            selected: None,
            history_back: Vec::new(),
            history_forward: Vec::new(),
            tab: Tab::Folders,
            started: None,
            message: String::new(),
            message_is_error: false,
            search_query: String::new(),
            search_results: None,
            highlight: None,
            checked: HashSet::new(),
            size_lookup: HashMap::new(),
            empty_folders: Vec::new(),
            dup_min_size: 1024 * 1024,
            dup_scanning: false,
            dup_checked: Arc::new(AtomicU64::new(0)),
            dup_cancel: None,
            dup_rx: None,
            dup_groups: None,
            confirm_delete: None,
            deleting_count: 0,
            delete_rx: Some(delete_rx),
            delete_tx: Some(delete_tx),
            update_checking: false,
            update_info: None,
            update_status: String::new(),
            update_rx: None,
            drives: Vec::new(),
            first_frame: true,
            focus_search: false,
        }
    }

    fn set_status(&mut self, msg: impl Into<String>, is_error: bool) {
        self.message = msg.into();
        self.message_is_error = is_error;
    }

    fn rebuild_caches(&mut self) {
        self.size_lookup.clear();
        if let Some(res) = &self.result {
            for list in res.children.values() {
                for c in list {
                    self.size_lookup.insert(c.path.clone(), (c.size, c.is_dir));
                }
            }
            self.empty_folders = res.empty_folders();
        } else {
            self.empty_folders.clear();
        }
        self.checked.retain(|p| {
            self.size_lookup.contains_key(p) || self.empty_folders.binary_search(p).is_ok()
        });
    }

    fn cancel_scan(&mut self) {
        if let Some(flag) = &self.cancel_flag {
            flag.store(true, Ordering::Relaxed);
        }
        self.cancel_flag = None;
        self.scanning = false;
        self.rx = None;
        self.started = None;
        self.set_status("Scan cancelled.", false);
    }

    fn start_scan(&mut self) {
        let trimmed = self.path_input.trim().trim_matches('"');
        let normalized = if trimmed.len() == 2 && trimmed.ends_with(':') {
            format!("{trimmed}\\")
        } else {
            trimmed.to_string()
        };
        let root = PathBuf::from(&normalized);
        if !root.exists() {
            self.set_status(format!("Not found: {}", root.display()), true);
            return;
        }
        self.path_input = normalized.clone();
        self.settings.last_path = normalized;
        self.settings.save();

        if let Some(flag) = &self.cancel_flag {
            flag.store(true, Ordering::Relaxed);
        }
        if let Some(flag) = &self.dup_cancel {
            flag.store(true, Ordering::Relaxed);
        }
        self.dup_scanning = false;
        self.dup_rx = None;
        self.dup_groups = None;

        self.scan_id = self.scan_id.wrapping_add(1);
        let current_scan_id = self.scan_id;

        self.message.clear();
        self.message_is_error = false;
        self.result = None;
        self.selected = None;
        self.history_back.clear();
        self.history_forward.clear();
        self.highlight = None;
        self.checked.clear();
        self.size_lookup.clear();
        self.empty_folders.clear();
        self.search_results = None;
        self.confirm_delete = None;
        self.scanning = true;
        self.progress = Arc::new(Progress::default());
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(cancel.clone());
        self.started = Some(Instant::now());
        self.drives = list_drives();

        let (tx, rx) = channel();
        self.rx = Some(rx);

        let progress = self.progress.clone();
        let prefer_mft = self.settings.prefer_mft;
        std::thread::spawn(move || {
            let result = scan(&root, progress, cancel, prefer_mft);
            let _ = tx.send((current_scan_id, result));
        });
    }

    fn start_duplicates_scan(&mut self) {
        let Some(res) = &self.result else {
            return;
        };
        if let Some(flag) = &self.dup_cancel {
            flag.store(true, Ordering::Relaxed);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let checked = Arc::new(AtomicU64::new(0));
        self.dup_cancel = Some(cancel.clone());
        self.dup_checked = checked.clone();
        self.dup_scanning = true;
        self.dup_groups = None;

        let files = res.files.clone();
        let min_size = self.dup_min_size;
        let (tx, rx) = channel();
        self.dup_rx = Some(rx);

        std::thread::spawn(move || {
            let groups = find_duplicates(&files, min_size, &cancel, &checked);
            let _ = tx.send(groups);
        });
    }

    fn start_update_check(&mut self, manual: bool) {
        if self.update_checking {
            return;
        }
        self.update_checking = true;
        if manual {
            self.update_status = "Checking GitHub Releases…".to_string();
        }
        let (tx, rx) = channel();
        self.update_rx = Some(rx);
        std::thread::spawn(move || {
            let res = check_for_updates(APP_VERSION);
            let _ = tx.send(res);
        });
    }

    fn poll(&mut self) {
        let mut finished: Option<(u64, Option<ScanResult>)> = None;
        if let Some(rx) = &self.rx {
            while let Ok(msg) = rx.try_recv() {
                finished = Some(msg);
            }
        }
        if let Some((id, maybe_result)) = finished {
            if id == self.scan_id {
                self.scanning = false;
                self.rx = None;
                self.cancel_flag = None;
                self.started = None;
                if let Some(result) = maybe_result {
                    self.selected = Some(result.root.clone());
                    self.result = Some(result);
                    self.rebuild_caches();
                }
            }
        }

        if let Some(rx) = &self.dup_rx {
            if let Ok(groups) = rx.try_recv() {
                self.dup_scanning = false;
                self.dup_rx = None;
                self.dup_cancel = None;
                self.dup_groups = Some(groups);
            }
        }

        if let Some(rx) = &self.update_rx {
            if let Ok(outcome) = rx.try_recv() {
                self.update_checking = false;
                self.update_rx = None;
                match outcome {
                    Ok(Some(info)) => {
                        self.update_status = format!("Update available: {}", info.tag);
                        self.update_info = Some(info);
                    }
                    Ok(None) => {
                        self.update_status = format!("Up to date (v{APP_VERSION})");
                    }
                    Err(e) => {
                        self.update_status = e;
                    }
                }
            }
        }

        let mut completed_deletes = Vec::new();
        if let Some(rx) = &self.delete_rx {
            while let Ok(done) = rx.try_recv() {
                completed_deletes.push(done);
            }
        }
        for done in completed_deletes {
            self.deleting_count = self.deleting_count.saturating_sub(1);
            match done.outcome {
                Ok(()) => {
                    let count = done.items.len();
                    if count == 1 {
                        self.set_status(
                            format!("Moved to Recycle Bin: {}", done.items[0].0.display()),
                            false,
                        );
                    } else {
                        self.set_status(format!("Moved {count} items to Recycle Bin."), false);
                    }
                    if done.scan_id == self.scan_id {
                        for (path, is_dir) in &done.items {
                            if let Some(result) = &mut self.result {
                                result.remove_path(path, *is_dir);
                                if let Some(sel) = &self.selected {
                                    if sel.starts_with(path) {
                                        let fallback = path
                                            .parent()
                                            .filter(|p| p.starts_with(&result.root))
                                            .map(Path::to_path_buf)
                                            .unwrap_or_else(|| result.root.clone());
                                        self.selected = Some(fallback);
                                    }
                                }
                            }
                            if let Some(hits) = &mut self.search_results {
                                hits.retain(|hit| !hit.0.starts_with(path));
                            }
                            if let Some(groups) = &mut self.dup_groups {
                                for g in groups.iter_mut() {
                                    g.files.retain(|f| !f.starts_with(path));
                                    g.wasted_bytes = if g.files.len() >= 2 {
                                        g.size * (g.files.len() as u64 - 1)
                                    } else {
                                        0
                                    };
                                }
                                groups.retain(|g| g.files.len() >= 2);
                            }
                            if self
                                .highlight
                                .as_ref()
                                .is_some_and(|h| h.0.starts_with(path))
                            {
                                self.highlight = None;
                            }
                            self.checked.retain(|c| !c.starts_with(path));
                        }
                        self.rebuild_caches();
                    }
                    self.drives = list_drives();
                }
                Err(error) => {
                    self.set_status(format!("Delete failed: {error}"), true);
                }
            }
        }
    }

    fn navigate_to(&mut self, target: PathBuf) {
        if let Some(current) = self.selected.clone() {
            if current != target {
                self.history_back.push(current);
                self.history_forward.clear();
            }
        }
        self.selected = Some(target);
        self.highlight = None;
    }

    fn go_back(&mut self) {
        while let Some(prev) = self.history_back.pop() {
            if self
                .result
                .as_ref()
                .is_some_and(|r| r.children.contains_key(&prev))
            {
                if let Some(current) = self.selected.take() {
                    self.history_forward.push(current);
                }
                self.selected = Some(prev);
                self.highlight = None;
                return;
            }
        }
    }

    fn go_forward(&mut self) {
        while let Some(next) = self.history_forward.pop() {
            if self
                .result
                .as_ref()
                .is_some_and(|r| r.children.contains_key(&next))
            {
                if let Some(current) = self.selected.take() {
                    self.history_back.push(current);
                }
                self.selected = Some(next);
                self.highlight = None;
                return;
            }
        }
    }

    fn go_home(&mut self) {
        if let Some(flag) = &self.cancel_flag {
            flag.store(true, Ordering::Relaxed);
        }
        if let Some(flag) = &self.dup_cancel {
            flag.store(true, Ordering::Relaxed);
        }
        self.cancel_flag = None;
        self.scanning = false;
        self.rx = None;
        self.started = None;
        self.result = None;
        self.selected = None;
        self.history_back.clear();
        self.history_forward.clear();
        self.highlight = None;
        self.checked.clear();
        self.size_lookup.clear();
        self.empty_folders.clear();
        self.dup_groups = None;
        self.dup_scanning = false;
        self.search_results = None;
        self.confirm_delete = None;
        self.message.clear();
        self.drives = list_drives();
    }

    fn go_up(&mut self) {
        let Some(result) = &self.result else {
            return;
        };
        let Some(current) = &self.selected else {
            return;
        };
        if current == &result.root {
            return;
        }
        if let Some(parent) = current.parent() {
            if parent.starts_with(&result.root) {
                self.navigate_to(parent.to_path_buf());
            }
        }
    }

    fn run_search(&mut self) {
        let Some(result) = &self.result else {
            return;
        };
        let needle = self.search_query.trim().to_lowercase();
        if needle.is_empty() {
            self.search_results = None;
            return;
        }

        let mut entries: Vec<(PathBuf, u64, bool)> = Vec::new();
        for file in &result.files {
            if file.path.to_string_lossy().to_lowercase().contains(&needle) {
                entries.push((file.path.clone(), file.size, false));
            }
        }
        for (dir, list) in &result.children {
            if dir.to_string_lossy().to_lowercase().contains(&needle) {
                let size: u64 = list.iter().map(|child| child.size).sum();
                entries.push((dir.clone(), size, true));
            }
        }
        entries.sort_unstable_by_key(|a| std::cmp::Reverse(a.1));
        entries.truncate(2000);

        self.search_results = Some(entries);
        self.tab = Tab::Search;
    }

    fn queue_delete_items(&mut self, items: Vec<(PathBuf, bool)>) {
        self.confirm_delete = None;
        if items.is_empty() {
            return;
        }
        let Some(tx) = self.delete_tx.clone() else {
            return;
        };
        self.deleting_count += 1;
        if items.len() == 1 {
            self.set_status(
                format!("Moving to Recycle Bin: {}…", file_name(&items[0].0)),
                false,
            );
        } else {
            self.set_status(
                format!("Moving {} items to Recycle Bin…", items.len()),
                false,
            );
        }
        let scan_id = self.scan_id;
        std::thread::spawn(move || {
            let paths: Vec<&Path> = items.iter().map(|(p, _)| p.as_path()).collect();
            let outcome = trash::delete_all(paths).map_err(|e| e.to_string());
            let _ = tx.send(DeleteDone {
                scan_id,
                items,
                outcome,
            });
        });
    }

    fn request_delete_one(&mut self, path: PathBuf, size: u64, is_dir: bool, force_fast: bool) {
        if self.settings.fast_delete || force_fast {
            self.queue_delete_items(vec![(path, is_dir)]);
        } else {
            self.confirm_delete = Some(ConfirmTarget::Single(path, size, is_dir));
        }
    }

    fn request_delete_checked(&mut self, force_fast: bool) {
        if self.checked.is_empty() {
            return;
        }
        let mut raw: Vec<(PathBuf, u64, bool)> = Vec::with_capacity(self.checked.len());
        for p in &self.checked {
            if let Some(&(sz, is_dir)) = self.size_lookup.get(p) {
                raw.push((p.clone(), sz, is_dir));
            } else if self.empty_folders.binary_search(p).is_ok() {
                raw.push((p.clone(), 0, true));
            }
        }
        // Sort shallowest first and prune descendants of already-selected directories
        // so trash::delete_all doesn't fail trying to delete a child twice.
        raw.sort_by_key(|(p, _, _)| p.components().count());
        let mut items: Vec<(PathBuf, bool)> = Vec::with_capacity(raw.len());
        let mut selected_dirs: Vec<PathBuf> = Vec::new();
        let mut total_bytes: u64 = 0;
        for (path, sz, is_dir) in raw {
            if selected_dirs.iter().any(|d| path.starts_with(d)) {
                continue;
            }
            if is_dir {
                selected_dirs.push(path.clone());
            }
            total_bytes += sz;
            items.push((path, is_dir));
        }
        if items.is_empty() {
            return;
        }
        if self.settings.fast_delete || force_fast {
            self.queue_delete_items(items);
        } else {
            self.confirm_delete = Some(ConfirmTarget::Bulk(items, total_bytes));
        }
    }

    fn export_csv(&mut self) {
        let Some(result) = &self.result else {
            return;
        };
        let Some(path) = rfd::FileDialog::new()
            .set_file_name("rustdisk-scan.csv")
            .save_file()
        else {
            return;
        };

        let mut out = String::from("path,size_bytes\n");
        for file in &result.files {
            let escaped = file.path.display().to_string().replace('"', "\"\"");
            out.push_str(&format!("\"{escaped}\",{}\n", file.size));
        }
        match std::fs::write(&path, out) {
            Ok(()) => self.set_status(format!("Exported {}", path.display()), false),
            Err(error) => self.set_status(format!("Export failed: {error}"), true),
        }
    }
}

fn draw_home(ui: &mut egui::Ui, drives: &[DriveInfo]) -> Option<Action> {
    let mut action = None;

    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.heading("This PC");
        ui.add_space(8.0);
        if ui.button("↻ Refresh drives").clicked() {
            action = Some(Action::RefreshDrives);
        }
        if ui.button("Browse folder…").clicked() {
            action = Some(Action::Browse);
        }
    });
    ui.weak("Click any drive to scan its disk usage immediately.");
    ui.add_space(10.0);

    egui::ScrollArea::vertical().show(ui, |ui| {
        for drive in drives {
            let used = drive.total.saturating_sub(drive.free);
            let fraction = used as f32 / drive.total.max(1) as f32;
            let colour = usage_colour(fraction);

            egui::Frame::group(ui.style())
                .inner_margin(12.0)
                .corner_radius(CornerRadius::same(6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.heading(&drive.letter);
                        let title = if drive.label.trim().is_empty() {
                            if drive.removable {
                                "Removable Drive"
                            } else {
                                "Local Disk"
                            }
                        } else {
                            drive.label.as_str()
                        };
                        ui.label(RichText::new(title).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Scan").clicked() {
                                action = Some(Action::Scan(drive.root.clone()));
                            }
                        });
                    });
                    ui.add_space(6.0);
                    let response = ui
                        .add(egui::ProgressBar::new(fraction).fill(colour).text(format!(
                            "{} used of {}  ·  {} free ({:.0}%)",
                            human_size(used),
                            human_size(drive.total),
                            human_size(drive.free),
                            fraction * 100.0
                        )))
                        .on_hover_text("Click to scan this drive");
                    if response.clicked() {
                        action = Some(Action::Scan(drive.root.clone()));
                    }
                });
            ui.add_space(8.0);
        }
    });

    action
}

fn row_context_menu(
    response: &egui::Response,
    path: &Path,
    size: u64,
    is_dir: bool,
    action: &mut Option<Action>,
) {
    response.context_menu(|ui| {
        ui.weak(file_name(path));
        ui.separator();
        if is_dir && ui.button("Open folder").clicked() {
            *action = Some(Action::Select(path.to_path_buf()));
            ui.close();
        }
        if ui.button("Reveal in Explorer").clicked() {
            *action = Some(Action::OpenExplorer(path.to_path_buf()));
            ui.close();
        }
        if ui.button("Copy path").clicked() {
            *action = Some(Action::CopyPath(path.to_path_buf()));
            ui.close();
        }
        ui.separator();
        if ui
            .button(RichText::new("Delete to Recycle Bin").color(Color32::LIGHT_RED))
            .clicked()
        {
            *action = Some(Action::DeleteOne(path.to_path_buf(), size, is_dir, false));
            ui.close();
        }
    });
}

impl eframe::App for App {
    fn on_exit(&mut self) {
        self.settings.save();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if self.first_frame {
            self.first_frame = false;
            configure_style(ui.ctx());
            self.drives = list_drives();
            self.start_scan();
            if self.settings.auto_check_updates {
                self.start_update_check(false);
            }
        }
        self.poll();

        // Track window size in settings cleanly
        let rect = ui.ctx().content_rect();
        if rect.width() >= 800.0 && rect.height() >= 540.0 {
            self.settings.window_width = rect.width();
            self.settings.window_height = rect.height();
        }

        if self.scanning || self.dup_scanning || self.deleting_count > 0 || self.update_checking {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(50));
        }

        let typing = ui.memory(|memory| memory.focused().is_some());
        let shift_down = ui.input(|i| i.modifiers.shift);

        if ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::F)) {
            self.focus_search = true;
        }

        if !typing && self.confirm_delete.is_none() && !self.show_settings {
            if ui.input(|i| i.modifiers.alt && i.key_pressed(egui::Key::ArrowLeft)) {
                self.go_back();
            } else if ui.input(|i| i.modifiers.alt && i.key_pressed(egui::Key::ArrowRight)) {
                self.go_forward();
            } else if ui.input(|i| i.key_pressed(egui::Key::Backspace)) {
                self.go_up();
            }
            if ui.input(|i| i.key_pressed(egui::Key::F5)) {
                self.start_scan();
            }
            if ui.input(|i| i.key_pressed(egui::Key::Delete)) {
                if !self.checked.is_empty() {
                    self.request_delete_checked(shift_down);
                } else if let Some((path, size, is_dir)) = self.highlight.clone() {
                    self.request_delete_one(path, size, is_dir, shift_down);
                }
            }
        }

        let mut action: Option<Action> = None;
        let mut tab = self.tab;
        let scanning = self.scanning;
        let progress_files = self.progress.files.load(Ordering::Relaxed);
        let progress_bytes = self.progress.bytes.load(Ordering::Relaxed);
        let progress_seconds = self
            .started
            .map(|started| started.elapsed().as_secs_f64())
            .unwrap_or(0.0);
        let highlight = self.highlight.clone();
        let selected = self.selected.clone();

        // -------------------------------------------------------------------
        // Top Toolbar + Drive Switcher
        // -------------------------------------------------------------------
        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.heading(RichText::new("RustDisk").strong());

                if ui
                    .button("⌂")
                    .on_hover_text("This PC — drive overview")
                    .clicked()
                {
                    action = Some(Action::Home);
                }
                if ui
                    .add_enabled(!self.history_back.is_empty(), egui::Button::new("←"))
                    .on_hover_text("Back (Alt+Left)")
                    .clicked()
                {
                    action = Some(Action::Back);
                }
                if ui
                    .add_enabled(!self.history_forward.is_empty(), egui::Button::new("→"))
                    .on_hover_text("Forward (Alt+Right)")
                    .clicked()
                {
                    action = Some(Action::Forward);
                }

                let can_up = self
                    .result
                    .as_ref()
                    .zip(self.selected.as_ref())
                    .is_some_and(|(r, s)| s != &r.root);
                if ui
                    .add_enabled(can_up, egui::Button::new("↑"))
                    .on_hover_text("Up one folder (Backspace)")
                    .clicked()
                {
                    action = Some(Action::Up);
                }

                ui.separator();

                let edit = ui.add(
                    egui::TextEdit::singleline(&mut self.path_input)
                        .desired_width(250.0)
                        .hint_text("folder or drive to scan"),
                );
                let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if scanning {
                    if ui
                        .button(RichText::new("Cancel").color(Color32::LIGHT_RED))
                        .clicked()
                    {
                        action = Some(Action::CancelScan);
                    }
                } else if enter || ui.button("Scan").clicked() {
                    action = Some(Action::Scan(self.path_input.clone()));
                }
                if ui.button("↻").on_hover_text("Rescan (F5)").clicked() {
                    action = Some(Action::Scan(self.path_input.clone()));
                }
                if ui.button("Browse…").clicked() {
                    action = Some(Action::Browse);
                }

                if self.result.is_some() {
                    if ui.button("Export CSV").clicked() {
                        action = Some(Action::Export);
                    }
                    ui.separator();
                    let search = ui.add(
                        egui::TextEdit::singleline(&mut self.search_query)
                            .desired_width(145.0)
                            .hint_text("find by name… (Ctrl+F)"),
                    );
                    if self.focus_search {
                        search.request_focus();
                        self.focus_search = false;
                    }
                    let find =
                        search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if find || ui.button("Find").clicked() {
                        action = Some(Action::Search);
                    }
                    if !self.search_query.is_empty() && ui.small_button("×").clicked() {
                        action = Some(Action::ClearSearch);
                    }
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .button("Settings")
                        .on_hover_text("Explorer context menu, updates & preferences")
                        .clicked()
                    {
                        self.show_settings = true;
                    }

                    if let Some(update) = &self.update_info {
                        if ui
                            .button(
                                RichText::new(format!("Update {}", update.tag))
                                    .color(Color32::from_rgb(110, 230, 150)),
                            )
                            .on_hover_text("Open latest release on GitHub")
                            .clicked()
                        {
                            open_url(&update.url);
                        }
                    }

                    if !self.elevated
                        && self.settings.prefer_mft
                        && ui
                            .button(
                                RichText::new("MFT Admin")
                                    .color(Color32::from_rgb(140, 200, 255)),
                            )
                            .on_hover_text(
                                "Restart RustDisk as Administrator to read the NTFS $MFT directly (1–3s full drive scans)",
                            )
                            .clicked()
                    {
                        action = Some(Action::RelaunchAdmin);
                    }

                    let fast_btn = egui::Button::new(
                        RichText::new(if self.settings.fast_delete {
                            "Fast delete: ON"
                        } else {
                            "Fast delete"
                        })
                        .color(if self.settings.fast_delete {
                            Color32::from_rgb(255, 200, 95)
                        } else {
                            Color32::GRAY
                        }),
                    )
                    .selected(self.settings.fast_delete);

                    if ui
                        .add(fast_btn)
                        .on_hover_text(
                            "Skip confirmation modal when deleting (always moves to Recycle Bin).\nTip: Shift+Del also fast-deletes anytime.",
                        )
                        .clicked()
                    {
                        self.settings.fast_delete = !self.settings.fast_delete;
                        self.settings.save();
                    }
                });
            });

            // Drive switcher strip
            if !self.drives.is_empty() {
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    ui.weak("Drives:");
                    let active_root = self
                        .result
                        .as_ref()
                        .map(|r| r.root.to_string_lossy().to_uppercase())
                        .unwrap_or_else(|| self.path_input.to_uppercase());

                    for drive in &self.drives {
                        let used = drive.total.saturating_sub(drive.free);
                        let fraction = used as f32 / drive.total.max(1) as f32;
                        let is_active = active_root.starts_with(&drive.letter.to_uppercase());

                        let text = if drive.label.trim().is_empty() {
                            format!("{} {} free", drive.letter, human_size(drive.free))
                        } else {
                            format!(
                                "{} ({}) {} free",
                                drive.letter,
                                truncate_label(drive.label.trim(), 12),
                                human_size(drive.free)
                            )
                        };

                        let btn = egui::Button::new(RichText::new(text).monospace().size(11.5))
                            .selected(is_active);
                        let response = ui.add(btn).on_hover_text(format!(
                            "{} · {} used of {} ({:.0}% full)\nClick to switch and scan",
                            if drive.label.trim().is_empty() {
                                "Drive"
                            } else {
                                drive.label.as_str()
                            },
                            human_size(used),
                            human_size(drive.total),
                            fraction * 100.0
                        ));
                        ui.add(
                            egui::ProgressBar::new(fraction)
                                .desired_width(34.0)
                                .fill(usage_colour(fraction)),
                        );

                        if response.clicked() {
                            action = Some(Action::Scan(drive.root.clone()));
                        }
                        ui.add_space(6.0);
                    }
                });
            }

            // Status / Progress row
            ui.horizontal(|ui| {
                if scanning {
                    ui.add(egui::Spinner::new().size(14.0));
                    ui.label(format!(
                        "Scanning {} — {} files · {} · {:.1}s",
                        self.path_input,
                        progress_files,
                        human_size(progress_bytes),
                        progress_seconds
                    ));
                } else if let Some(result) = &self.result {
                    let mode_color = if result.scan_mode == "NTFS MFT" {
                        Color32::from_rgb(100, 220, 150)
                    } else {
                        Color32::from_rgb(130, 190, 255)
                    };
                    ui.label(RichText::new(format!("[{}]", result.scan_mode)).color(mode_color));
                    ui.label(format!(
                        "{} in {:.2}s · {} files · {} folders · {} total{}",
                        result.root.display(),
                        result.elapsed.as_secs_f64(),
                        result.file_count,
                        result.dir_count,
                        human_size(result.total_bytes),
                        if result.errors > 0 {
                            format!(" · {} skipped", result.errors)
                        } else {
                            String::new()
                        }
                    ));
                }

                if self.deleting_count > 0 {
                    ui.separator();
                    ui.add(egui::Spinner::new().size(13.0));
                    ui.weak(format!("Deleting ({})…", self.deleting_count));
                }

                if !self.message.is_empty() {
                    ui.separator();
                    let color = if self.message_is_error {
                        Color32::LIGHT_RED
                    } else {
                        Color32::LIGHT_GREEN
                    };
                    ui.label(RichText::new(&self.message).color(color));
                }
            });
            ui.add_space(4.0);
        });

        let result_ref = self.result.as_ref();

        // -------------------------------------------------------------------
        // Left Panel: Breadcrumbs, Tabs, Bulk Bar, Lists, Details
        // -------------------------------------------------------------------
        egui::Panel::left("list")
            .resizable(true)
            .min_size(400.0)
            .default_size(510.0)
            .show(ui, |ui| {
                let Some(result) = result_ref else {
                    ui.add_space(16.0);
                    ui.weak(if scanning {
                        "Scanning… folder breakdown will appear here."
                    } else {
                        "Select a drive above or in This PC to scan."
                    });
                    return;
                };
                let current = selected.clone().unwrap_or_else(|| result.root.clone());

                egui::Panel::bottom("details").show(ui, |ui| {
                    ui.add_space(3.0);
                    if !self.checked.is_empty() {
                        let sel_bytes: u64 = self
                            .checked
                            .iter()
                            .filter_map(|p| self.size_lookup.get(p).map(|v| v.0))
                            .sum();
                        ui.horizontal(|ui| {
                            ui.strong(format!(
                                "{} selected ({})",
                                self.checked.len(),
                                human_size(sel_bytes)
                            ));
                            if ui
                                .small_button(
                                    RichText::new("Delete selected").color(Color32::LIGHT_RED),
                                )
                                .clicked()
                            {
                                action = Some(Action::DeleteChecked(shift_down));
                            }
                            if ui.small_button("Clear").clicked() {
                                action = Some(Action::ClearChecked);
                            }
                        });
                        ui.separator();
                    }
                    match highlight.as_ref() {
                        None => {
                            ui.weak("Click item to select · Check boxes to bulk delete · Del to trash");
                        }
                        Some((path, size, is_dir)) => {
                            ui.horizontal_wrapped(|ui| {
                                ui.monospace(truncate_label(&path.display().to_string(), 86));
                            });
                            ui.horizontal(|ui| {
                                ui.label(format!(
                                    "{} · {}",
                                    human_size(*size),
                                    if *is_dir { "folder" } else { "file" }
                                ));
                                if *is_dir
                                    && selected.as_ref() != Some(path)
                                    && result.children.contains_key(path)
                                    && ui.small_button("Drill in").clicked()
                                {
                                    action = Some(Action::Select(path.clone()));
                                }
                                if ui.small_button("Open").clicked() {
                                    action = Some(Action::OpenExplorer(path.clone()));
                                }
                                if ui.small_button("Copy path").clicked() {
                                    action = Some(Action::CopyPath(path.clone()));
                                }
                                if ui
                                    .small_button(RichText::new("Delete").color(Color32::LIGHT_RED))
                                    .on_hover_text("Move to Recycle Bin (Del / Shift+Del)")
                                    .clicked()
                                {
                                    action = Some(Action::DeleteOne(
                                        path.clone(),
                                        *size,
                                        *is_dir,
                                        shift_down,
                                    ));
                                }
                            });
                        }
                    }
                    ui.add_space(3.0);
                });

                // Breadcrumbs
                ui.horizontal_wrapped(|ui| {
                    for (index, crumb) in breadcrumbs(&result.root, &current).iter().enumerate() {
                        if index > 0 {
                            ui.label("›");
                        }
                        let name = if index == 0 {
                            crumb.display().to_string()
                        } else {
                            file_name(crumb)
                        };
                        if crumb == &current {
                            ui.strong(name);
                        } else if ui.link(name).clicked() {
                            action = Some(Action::Select(crumb.clone()));
                        }
                    }
                });

                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    ui.selectable_value(&mut tab, Tab::Folders, "Folders");
                    ui.selectable_value(&mut tab, Tab::Largest, "Largest");
                    ui.selectable_value(&mut tab, Tab::Types, "Types");
                    let dup_label = if let Some(groups) = &self.dup_groups {
                        format!("Duplicates ({})", groups.len())
                    } else {
                        "Duplicates".to_string()
                    };
                    ui.selectable_value(&mut tab, Tab::Duplicates, dup_label);
                    let empty_label = format!("Empty ({})", self.empty_folders.len());
                    ui.selectable_value(&mut tab, Tab::EmptyFolders, empty_label);
                    let search_label = if let Some(hits) = &self.search_results {
                        format!("Search ({})", hits.len())
                    } else {
                        "Search".to_string()
                    };
                    ui.selectable_value(&mut tab, Tab::Search, search_label);
                });
                ui.separator();

                ui.spacing_mut().item_spacing.y = 2.0;

                match tab {
                    Tab::Folders => {
                        let list = result.children.get(&current);
                        let count = list.map(|l| l.len()).unwrap_or(0);
                        let total = list
                            .map(|l| l.iter().map(|c| c.size).sum::<u64>())
                            .unwrap_or(0)
                            .max(1);

                        if count == 0 {
                            ui.weak("Empty folder.");
                        } else {
                            let list = list.unwrap();
                            egui::ScrollArea::vertical()
                                .auto_shrink([false, false])
                                .show_rows(ui, 22.0, count, |ui, range| {
                                    for index in range {
                                        let child = &list[index];
                                        let fraction = child.size as f32 / total as f32;
                                        let chosen =
                                            highlight.as_ref().is_some_and(|h| h.0 == child.path);
                                        let mut is_checked = self.checked.contains(&child.path);

                                        let row = ui.horizontal(|ui| {
                                            if ui.checkbox(&mut is_checked, "").changed() {
                                                action = Some(Action::ToggleCheck(
                                                    child.path.clone(),
                                                    is_checked,
                                                ));
                                            }
                                            ui.add_sized(
                                                [68.0, 19.0],
                                                egui::Label::new(
                                                    RichText::new(human_size(child.size))
                                                        .monospace(),
                                                ),
                                            );
                                            ui.add(
                                                egui::ProgressBar::new(fraction)
                                                    .desired_width(44.0),
                                            );

                                            let name_text = if child.is_dir {
                                                RichText::new(format!("{}/", file_name(&child.path)))
                                                    .color(Color32::from_rgb(155, 205, 255))
                                            } else {
                                                RichText::new(file_name(&child.path))
                                            };

                                            let del_reserve = if chosen { 38.0 } else { 8.0 };
                                            let btn_w = (ui.available_width() - del_reserve).max(80.0);
                                            let resp = ui.add_sized(
                                                [btn_w, 19.0],
                                                egui::Button::new(name_text)
                                                    .selected(chosen)
                                                    .frame(chosen)
                                                    .truncate(),
                                            );
                                            if chosen
                                                && ui
                                                    .small_button(
                                                        RichText::new("Del")
                                                            .color(Color32::LIGHT_RED),
                                                    )
                                                    .clicked()
                                            {
                                                action = Some(Action::DeleteOne(
                                                    child.path.clone(),
                                                    child.size,
                                                    child.is_dir,
                                                    shift_down,
                                                ));
                                            }
                                            resp
                                        });
                                        let response = row.inner;
                                        row_context_menu(
                                            &response,
                                            &child.path,
                                            child.size,
                                            child.is_dir,
                                            &mut action,
                                        );
                                        if response.clicked() {
                                            action = Some(Action::Highlight(
                                                child.path.clone(),
                                                child.size,
                                                child.is_dir,
                                            ));
                                        }
                                        if response.double_clicked() {
                                            if child.is_dir {
                                                action = Some(Action::Select(child.path.clone()));
                                            } else {
                                                action =
                                                    Some(Action::OpenExplorer(child.path.clone()));
                                            }
                                        }
                                    }
                                });
                        }
                    }
                    Tab::Largest => {
                        let count = result.files.len().min(500);
                        if count == 0 {
                            ui.weak("No files.");
                        } else {
                            egui::ScrollArea::vertical()
                                .auto_shrink([false, false])
                                .show_rows(ui, 22.0, count, |ui, range| {
                                    for index in range {
                                        let file = &result.files[index];
                                        let chosen =
                                            highlight.as_ref().is_some_and(|h| h.0 == file.path);
                                        let mut is_checked = self.checked.contains(&file.path);

                                        let row = ui.horizontal(|ui| {
                                            if ui.checkbox(&mut is_checked, "").changed() {
                                                action = Some(Action::ToggleCheck(
                                                    file.path.clone(),
                                                    is_checked,
                                                ));
                                            }
                                            ui.add_sized(
                                                [68.0, 19.0],
                                                egui::Label::new(
                                                    RichText::new(human_size(file.size)).monospace(),
                                                ),
                                            );
                                            let del_reserve = if chosen { 38.0 } else { 8.0 };
                                            let btn_w = (ui.available_width() - del_reserve).max(80.0);
                                            let resp = ui.add_sized(
                                                [btn_w, 19.0],
                                                egui::Button::new(file.path.display().to_string())
                                                    .selected(chosen)
                                                    .frame(chosen)
                                                    .truncate(),
                                            );
                                            if chosen
                                                && ui
                                                    .small_button(
                                                        RichText::new("Del")
                                                            .color(Color32::LIGHT_RED),
                                                    )
                                                    .clicked()
                                            {
                                                action = Some(Action::DeleteOne(
                                                    file.path.clone(),
                                                    file.size,
                                                    false,
                                                    shift_down,
                                                ));
                                            }
                                            resp
                                        });
                                        let response = row.inner;
                                        row_context_menu(
                                            &response,
                                            &file.path,
                                            file.size,
                                            false,
                                            &mut action,
                                        );
                                        if response.clicked() {
                                            action = Some(Action::Highlight(
                                                file.path.clone(),
                                                file.size,
                                                false,
                                            ));
                                        }
                                        if response.double_clicked() {
                                            action =
                                                Some(Action::OpenExplorer(file.path.clone()));
                                        }
                                    }
                                });
                        }
                    }
                    Tab::Types => {
                        let count = result.ext_stats.len().min(200);
                        if count == 0 {
                            ui.weak("No files.");
                        } else {
                            let total = result.total_bytes.max(1);
                            egui::ScrollArea::vertical()
                                .auto_shrink([false, false])
                                .show_rows(ui, 22.0, count, |ui, range| {
                                    for index in range {
                                        let (ext, bytes, files) = &result.ext_stats[index];
                                        let fraction = *bytes as f32 / total as f32;
                                        ui.horizontal(|ui| {
                                            ui.add_sized(
                                                [70.0, 19.0],
                                                egui::Label::new(
                                                    RichText::new(human_size(*bytes)).monospace(),
                                                ),
                                            );
                                            ui.add(
                                                egui::ProgressBar::new(fraction)
                                                    .desired_width(52.0),
                                            );
                                            ui.label(format!(".{ext}"));
                                            ui.weak(format!("{files} files"));
                                        });
                                    }
                                });
                        }
                    }
                    Tab::Duplicates => {
                        ui.horizontal(|ui| {
                            ui.weak("Min size:");
                            egui::ComboBox::from_id_salt("dup_min")
                                .selected_text(human_size(self.dup_min_size))
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut self.dup_min_size, 1024, "1.0 KB");
                                    ui.selectable_value(
                                        &mut self.dup_min_size,
                                        100 * 1024,
                                        "100 KB",
                                    );
                                    ui.selectable_value(
                                        &mut self.dup_min_size,
                                        1024 * 1024,
                                        "1.0 MB",
                                    );
                                    ui.selectable_value(
                                        &mut self.dup_min_size,
                                        10 * 1024 * 1024,
                                        "10 MB",
                                    );
                                });
                            if self.dup_scanning {
                                if ui.button("Cancel").clicked() {
                                    action = Some(Action::CancelDuplicates);
                                }
                                ui.add(egui::Spinner::new().size(13.0));
                                ui.weak(format!(
                                    "{} checked",
                                    self.dup_checked.load(Ordering::Relaxed)
                                ));
                            } else if ui.button("Find duplicates").clicked() {
                                action = Some(Action::StartDuplicates);
                            }
                        });
                        ui.separator();

                        if let Some(groups) = &self.dup_groups {
                            if groups.is_empty() {
                                ui.weak("No duplicate files found at this minimum size.");
                            } else {
                                let total_wasted: u64 =
                                    groups.iter().map(|g| g.wasted_bytes).sum();
                                ui.horizontal(|ui| {
                                    ui.label(format!(
                                        "{} groups · {} recoverable",
                                        groups.len(),
                                        human_size(total_wasted)
                                    ));
                                    if ui
                                        .small_button("Select extra copies")
                                        .on_hover_text("Keeps the first file in each group and checks all duplicate copies")
                                        .clicked()
                                    {
                                        action = Some(Action::SelectDuplicateCopies);
                                    }
                                });
                                ui.separator();

                                egui::ScrollArea::vertical()
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        for group in groups.iter().take(250) {
                                            egui::Frame::group(ui.style())
                                                .inner_margin(6.0)
                                                .show(ui, |ui| {
                                                    ui.horizontal(|ui| {
                                                        ui.strong(human_size(group.size));
                                                        ui.weak(format!(
                                                            "× {} copies ({} wasted)",
                                                            group.files.len(),
                                                            human_size(group.wasted_bytes)
                                                        ));
                                                    });
                                                    for path in &group.files {
                                                        let mut is_checked =
                                                            self.checked.contains(path);
                                                        let chosen = highlight
                                                            .as_ref()
                                                            .is_some_and(|h| &h.0 == path);
                                                        let row = ui.horizontal(|ui| {
                                                            if ui
                                                                .checkbox(&mut is_checked, "")
                                                                .changed()
                                                            {
                                                                action = Some(Action::ToggleCheck(
                                                                    path.clone(),
                                                                    is_checked,
                                                                ));
                                                            }
                                                            let btn_w =
                                                                (ui.available_width() - 8.0)
                                                                    .max(80.0);
                                                            ui.add_sized(
                                                                [btn_w, 19.0],
                                                                egui::Button::new(
                                                                    path.display().to_string(),
                                                                )
                                                                .selected(chosen)
                                                                .frame(chosen)
                                                                .truncate(),
                                                            )
                                                        });
                                                        let resp = row.inner;
                                                        row_context_menu(
                                                            &resp,
                                                            path,
                                                            group.size,
                                                            false,
                                                            &mut action,
                                                        );
                                                        if resp.clicked() {
                                                            action = Some(Action::Highlight(
                                                                path.clone(),
                                                                group.size,
                                                                false,
                                                            ));
                                                        }
                                                        if resp.double_clicked() {
                                                            action = Some(Action::OpenExplorer(
                                                                path.clone(),
                                                            ));
                                                        }
                                                    }
                                                });
                                            ui.add_space(4.0);
                                        }
                                    });
                            }
                        } else if !self.dup_scanning {
                            ui.weak("Click 'Find duplicates' to scan by size + content hash.");
                        }
                    }
                    Tab::EmptyFolders => {
                        if self.empty_folders.is_empty() {
                            ui.weak("No empty folders found.");
                        } else {
                            ui.horizontal(|ui| {
                                ui.weak(format!("{} empty folders", self.empty_folders.len()));
                                if ui.small_button("Select all").clicked() {
                                    action = Some(Action::SelectAllEmpty);
                                }
                            });
                            ui.separator();
                            let count = self.empty_folders.len();
                            egui::ScrollArea::vertical()
                                .auto_shrink([false, false])
                                .show_rows(ui, 22.0, count, |ui, range| {
                                    for index in range {
                                        let dir = &self.empty_folders[index];
                                        let mut is_checked = self.checked.contains(dir);
                                        let chosen =
                                            highlight.as_ref().is_some_and(|h| &h.0 == dir);

                                        let row = ui.horizontal(|ui| {
                                            if ui.checkbox(&mut is_checked, "").changed() {
                                                action = Some(Action::ToggleCheck(
                                                    dir.clone(),
                                                    is_checked,
                                                ));
                                            }
                                            let del_reserve = if chosen { 38.0 } else { 8.0 };
                                            let btn_w =
                                                (ui.available_width() - del_reserve).max(90.0);
                                            let resp = ui.add_sized(
                                                [btn_w, 19.0],
                                                egui::Button::new(dir.display().to_string())
                                                    .selected(chosen)
                                                    .frame(chosen)
                                                    .truncate(),
                                            );
                                            if chosen
                                                && ui
                                                    .small_button(
                                                        RichText::new("Del")
                                                            .color(Color32::LIGHT_RED),
                                                    )
                                                    .clicked()
                                            {
                                                action = Some(Action::DeleteOne(
                                                    dir.clone(),
                                                    0,
                                                    true,
                                                    shift_down,
                                                ));
                                            }
                                            resp
                                        });
                                        let response = row.inner;
                                        row_context_menu(&response, dir, 0, true, &mut action);
                                        if response.clicked() {
                                            action =
                                                Some(Action::Highlight(dir.clone(), 0, true));
                                        }
                                        if response.double_clicked() {
                                            action = Some(Action::OpenExplorer(dir.clone()));
                                        }
                                    }
                                });
                        }
                    }
                    Tab::Search => {
                        let matches = self.search_results.as_deref().unwrap_or(&[]);
                        if matches.is_empty() {
                            ui.weak(if self.search_query.trim().is_empty() {
                                "Type part of a name above (Ctrl+F), then press Enter or Find."
                            } else {
                                "No matches. Try a shorter query."
                            });
                        } else {
                            ui.weak(format!(
                                "{} matches (largest first, max 2000)",
                                matches.len()
                            ));
                            egui::ScrollArea::vertical()
                                .auto_shrink([false, false])
                                .show_rows(ui, 22.0, matches.len(), |ui, range| {
                                    for index in range {
                                        let (path, size, is_dir) = &matches[index];
                                        let chosen =
                                            highlight.as_ref().is_some_and(|h| &h.0 == path);
                                        let mut is_checked = self.checked.contains(path);

                                        let row = ui.horizontal(|ui| {
                                            if ui.checkbox(&mut is_checked, "").changed() {
                                                action = Some(Action::ToggleCheck(
                                                    path.clone(),
                                                    is_checked,
                                                ));
                                            }
                                            ui.add_sized(
                                                [68.0, 19.0],
                                                egui::Label::new(
                                                    RichText::new(human_size(*size)).monospace(),
                                                ),
                                            );
                                            let label = if *is_dir {
                                                RichText::new(format!("{}/", path.display()))
                                                    .color(Color32::from_rgb(155, 205, 255))
                                            } else {
                                                RichText::new(path.display().to_string())
                                            };
                                            let del_reserve = if chosen { 38.0 } else { 8.0 };
                                            let btn_w = (ui.available_width() - del_reserve).max(80.0);
                                            let resp = ui.add_sized(
                                                [btn_w, 19.0],
                                                egui::Button::new(label)
                                                    .selected(chosen)
                                                    .frame(chosen)
                                                    .truncate(),
                                            );
                                            if chosen
                                                && ui
                                                    .small_button(
                                                        RichText::new("Del")
                                                            .color(Color32::LIGHT_RED),
                                                    )
                                                    .clicked()
                                            {
                                                action = Some(Action::DeleteOne(
                                                    path.clone(),
                                                    *size,
                                                    *is_dir,
                                                    shift_down,
                                                ));
                                            }
                                            resp
                                        });
                                        let response = row.inner;
                                        row_context_menu(
                                            &response,
                                            path,
                                            *size,
                                            *is_dir,
                                            &mut action,
                                        );
                                        if response.clicked() {
                                            action = Some(Action::Highlight(
                                                path.clone(),
                                                *size,
                                                *is_dir,
                                            ));
                                        }
                                        if response.double_clicked() {
                                            if *is_dir {
                                                action = Some(Action::Select(path.clone()));
                                            } else {
                                                action =
                                                    Some(Action::OpenExplorer(path.clone()));
                                            }
                                        }
                                    }
                                });
                        }
                    }
                }
            });

        // -------------------------------------------------------------------
        // Central Panel: This PC Home or Interactive Treemap
        // -------------------------------------------------------------------
        egui::CentralPanel::default().show(ui, |ui| {
            let Some(result) = result_ref else {
                if scanning {
                    ui.add_space(24.0);
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new());
                        ui.heading(format!("Scanning {}…", self.path_input));
                    });
                    ui.add_space(6.0);
                    ui.label(format!(
                        "{} files · {} · {:.1}s",
                        progress_files,
                        human_size(progress_bytes),
                        progress_seconds
                    ));
                    ui.add_space(10.0);
                    if ui.button("Cancel scan").clicked() {
                        action = Some(Action::CancelScan);
                    }
                } else if let Some(home_action) = draw_home(ui, &self.drives) {
                    action = Some(home_action);
                }
                return;
            };

            let current = selected.clone().unwrap_or_else(|| result.root.clone());
            let dir_items = result.children.get(&current);
            let item_count = dir_items.map(|v| v.len()).unwrap_or(0);
            let dir_total: u64 = dir_items
                .map(|v| v.iter().map(|c| c.size).sum())
                .unwrap_or(0);

            ui.horizontal(|ui| {
                ui.strong(file_name(&current));
                ui.weak(format!("{} · {} items", human_size(dir_total), item_count));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak("Click: select · Double-click: open · Right-click: menu");
                });
            });
            ui.add_space(4.0);

            let hl_path = highlight.as_ref().map(|h| h.0.as_path());
            if let Some(tm_action) = draw_treemap(ui, result, &current, hl_path) {
                action = Some(match tm_action {
                    TreemapAction::Highlight(p, s, d) => Action::Highlight(p, s, d),
                    TreemapAction::Enter(p) => Action::Select(p),
                    TreemapAction::Open(p) => Action::OpenExplorer(p),
                    TreemapAction::CopyPath(p) => Action::CopyPath(p),
                    TreemapAction::Delete(p, s, d) => Action::DeleteOne(p, s, d, shift_down),
                });
            }
        });

        self.tab = tab;

        match action {
            Some(Action::Scan(root)) => {
                self.path_input = root;
                self.start_scan();
            }
            Some(Action::CancelScan) => self.cancel_scan(),
            Some(Action::Back) => self.go_back(),
            Some(Action::Forward) => self.go_forward(),
            Some(Action::Up) => self.go_up(),
            Some(Action::Home) => self.go_home(),
            Some(Action::RefreshDrives) => self.drives = list_drives(),
            Some(Action::Select(path)) => self.navigate_to(path),
            Some(Action::Highlight(path, size, is_dir)) => {
                self.highlight = Some((path, size, is_dir));
            }
            Some(Action::ToggleCheck(path, checked)) => {
                if checked {
                    self.checked.insert(path);
                } else {
                    self.checked.remove(&path);
                }
            }
            Some(Action::OpenExplorer(path)) => open_in_explorer(&path),
            Some(Action::CopyPath(path)) => {
                let text = path.display().to_string();
                ui.ctx().copy_text(text.clone());
                self.set_status(format!("Copied: {text}"), false);
            }
            Some(Action::DeleteOne(path, size, is_dir, force_fast)) => {
                self.request_delete_one(path, size, is_dir, force_fast);
            }
            Some(Action::DeleteChecked(force_fast)) => {
                self.request_delete_checked(force_fast);
            }
            Some(Action::ClearChecked) => self.checked.clear(),
            Some(Action::Export) => self.export_csv(),
            Some(Action::Browse) => {
                if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                    self.path_input = folder.display().to_string();
                    self.start_scan();
                }
            }
            Some(Action::Search) => self.run_search(),
            Some(Action::ClearSearch) => {
                self.search_query.clear();
                self.search_results = None;
            }
            Some(Action::StartDuplicates) => self.start_duplicates_scan(),
            Some(Action::CancelDuplicates) => {
                if let Some(flag) = &self.dup_cancel {
                    flag.store(true, Ordering::Relaxed);
                }
                self.dup_scanning = false;
                self.dup_rx = None;
            }
            Some(Action::SelectDuplicateCopies) => {
                if let Some(groups) = &self.dup_groups {
                    for g in groups {
                        for extra in g.files.iter().skip(1) {
                            self.checked.insert(extra.clone());
                        }
                    }
                }
            }
            Some(Action::SelectAllEmpty) => {
                for dir in &self.empty_folders {
                    self.checked.insert(dir.clone());
                }
            }
            Some(Action::RelaunchAdmin) => {
                let target = PathBuf::from(&self.path_input);
                if relaunch_as_admin(&target) {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                } else {
                    self.set_status("Admin elevation was cancelled.", true);
                }
            }
            None => {}
        }

        // Settings Modal
        if self.show_settings {
            let mut close = false;
            egui::Modal::new(egui::Id::NULL.with("settings-modal")).show(ui.ctx(), |ui| {
                ui.set_width(450.0);
                ui.heading(format!("RustDisk v{APP_VERSION} — Settings"));
                ui.separator();

                if ui
                    .checkbox(
                        &mut self.settings.fast_delete,
                        "Fast delete (skip confirmation — moves to Recycle Bin)",
                    )
                    .changed()
                {
                    self.settings.save();
                }
                if ui
                    .checkbox(
                        &mut self.settings.prefer_mft,
                        "Use fast NTFS $MFT scan when running as Administrator",
                    )
                    .changed()
                {
                    self.settings.save();
                }
                if ui
                    .checkbox(
                        &mut self.settings.auto_check_updates,
                        "Check for GitHub updates on startup",
                    )
                    .changed()
                {
                    self.settings.save();
                }

                ui.add_space(8.0);
                ui.strong("Windows Explorer Integration");
                ui.weak("Adds 'Scan with RustDisk' to right-click menus on drives and folders (no admin needed).");
                ui.horizontal(|ui| {
                    if self.explorer_menu_installed {
                        ui.label(RichText::new("Status: Installed").color(Color32::LIGHT_GREEN));
                        if ui.button("Remove from right-click menu").clicked() {
                            match remove_explorer_menu() {
                                Ok(()) => {
                                    self.explorer_menu_installed = false;
                                    self.set_status("Removed Explorer right-click entry.", false);
                                }
                                Err(e) => self.set_status(e, true),
                            }
                        }
                    } else {
                        ui.weak("Status: Not installed");
                        if ui.button("Add to right-click menu").clicked() {
                            match install_explorer_menu() {
                                Ok(()) => {
                                    self.explorer_menu_installed = true;
                                    self.set_status(
                                        "Added 'Scan with RustDisk' to Explorer.",
                                        false,
                                    );
                                }
                                Err(e) => self.set_status(e, true),
                            }
                        }
                    }
                });

                ui.add_space(8.0);
                ui.strong("Updates");
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!self.update_checking, egui::Button::new("Check now"))
                        .clicked()
                    {
                        self.start_update_check(true);
                    }
                    if !self.update_status.is_empty() {
                        ui.weak(&self.update_status);
                    }
                });
                if let Some(info) = &self.update_info {
                    if ui.link(format!("Download {} on GitHub", info.tag)).clicked() {
                        open_url(&info.url);
                    }
                }

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Close").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape))
                    {
                        close = true;
                    }
                });
            });
            if close {
                self.show_settings = false;
            }
        }

        // Delete confirmation modal
        if let Some(target) = self.confirm_delete.take() {
            let mut confirmed = false;
            let mut cancelled = false;

            egui::Modal::new(egui::Id::NULL.with("confirm-delete")).show(ui.ctx(), |ui| {
                ui.set_width(430.0);
                ui.heading("Move to Recycle Bin?");
                ui.add_space(4.0);
                match &target {
                    ConfirmTarget::Single(path, size, is_dir) => {
                        ui.monospace(truncate_label(&path.display().to_string(), 62));
                        ui.weak(format!(
                            "{} · {}",
                            human_size(*size),
                            if *is_dir {
                                "folder and everything inside"
                            } else {
                                "file"
                            }
                        ));
                    }
                    ConfirmTarget::Bulk(items, total_bytes) => {
                        ui.strong(format!("{} selected items", items.len()));
                        ui.weak(format!("Total size: {}", human_size(*total_bytes)));
                    }
                }
                ui.add_space(8.0);
                if ui
                    .checkbox(
                        &mut self.settings.fast_delete,
                        "Enable Fast delete (skip prompt for Recycle Bin)",
                    )
                    .changed()
                {
                    self.settings.save();
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui
                        .button(RichText::new("Move to Recycle Bin").color(Color32::LIGHT_RED))
                        .clicked()
                    {
                        confirmed = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancelled = true;
                    }
                    ui.weak("Enter / Esc");
                });
                if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    confirmed = true;
                }
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    cancelled = true;
                }
            });

            if confirmed {
                match target {
                    ConfirmTarget::Single(path, _, is_dir) => {
                        self.queue_delete_items(vec![(path, is_dir)]);
                    }
                    ConfirmTarget::Bulk(items, _) => {
                        self.queue_delete_items(items);
                    }
                }
            } else if !cancelled {
                self.confirm_delete = Some(target);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// CLI + Entry point
// ---------------------------------------------------------------------------

fn print_report(result: &ScanResult, limit: usize) {
    println!(
        "Scanned {} ({}) in {:.2}s",
        result.root.display(),
        result.scan_mode,
        result.elapsed.as_secs_f64()
    );
    println!(
        "Files: {}   Folders: {}   Size: {}   Skipped: {}",
        result.file_count,
        result.dir_count,
        human_size(result.total_bytes),
        result.errors
    );

    println!("\nTop folders:");
    if let Some(children) = result.children.get(&result.root) {
        for child in children.iter().filter(|c| c.is_dir).take(limit) {
            println!("  {:>10}  {}", human_size(child.size), child.path.display());
        }
    }

    println!("\nTop files:");
    for file in result.files.iter().take(limit) {
        println!("  {:>10}  {}", human_size(file.size), file.path.display());
    }

    println!("\nFile types:");
    for (ext, bytes, count) in result.ext_stats.iter().take(limit) {
        println!("  {:>10}  {:>8} files  .{}", human_size(*bytes), count, ext);
    }
}

fn app_icon() -> egui::IconData {
    const SIZE: usize = 64;
    let mut rgba = vec![0u8; SIZE * SIZE * 4];

    let blocks: [(usize, usize, usize, usize, [u8; 4]); 5] = [
        (0, 0, 40, 40, [56, 114, 184, 255]),
        (44, 0, 20, 24, [48, 146, 126, 255]),
        (44, 28, 20, 12, [138, 92, 168, 255]),
        (0, 44, 16, 20, [212, 116, 56, 255]),
        (20, 44, 20, 20, [66, 148, 162, 255]),
    ];

    for (x0, y0, width, height, color) in blocks {
        for y in y0..(y0 + height).min(SIZE) {
            for x in x0..(x0 + width).min(SIZE) {
                let index = (y * SIZE + x) * 4;
                rgba[index..index + 4].copy_from_slice(&color);
            }
        }
    }

    egui::IconData {
        rgba,
        width: SIZE as u32,
        height: SIZE as u32,
    }
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();

    if args.iter().any(|arg| arg == "--drives") {
        for drive in list_drives() {
            println!(
                "{} {:<24} {:>10} free of {}",
                drive.letter,
                drive.label,
                human_size(drive.free),
                human_size(drive.total)
            );
        }
        return Ok(());
    }

    if args.len() >= 3 && args[1] == "--scan" {
        let root = PathBuf::from(&args[2]);
        if !root.exists() {
            eprintln!("Not found: {}", root.display());
            std::process::exit(1);
        }
        let progress = Arc::new(Progress::default());
        let cancel = Arc::new(AtomicBool::new(false));
        let Some(result) = scan(&root, progress, cancel, true) else {
            return Ok(());
        };

        if let Some(position) = args.iter().position(|arg| arg == "--find") {
            if let Some(query) = args.get(position + 1) {
                let needle = query.to_lowercase();
                let mut hits: Vec<&FileEntry> = result
                    .files
                    .iter()
                    .filter(|file| file.path.to_string_lossy().to_lowercase().contains(&needle))
                    .collect();
                hits.sort_unstable_by_key(|a| std::cmp::Reverse(a.size));
                println!(
                    "\n{} matches for \"{}\" (largest first):",
                    hits.len(),
                    query
                );
                for file in hits.iter().take(40) {
                    println!("  {:>10}  {}", human_size(file.size), file.path.display());
                }
                return Ok(());
            }
        }

        print_report(&result, 15);
        return Ok(());
    }

    let settings = AppSettings::load();
    let initial_path = std::env::args().nth(1).and_then(|arg| {
        let trimmed = arg.trim().trim_matches('"');
        let normalized = if trimmed.len() == 2 && trimmed.ends_with(':') {
            format!("{trimmed}\\")
        } else {
            trimmed.to_string()
        };
        let candidate = PathBuf::from(&normalized);
        if candidate.is_dir() {
            Some(normalized)
        } else {
            None
        }
    });

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([settings.window_width, settings.window_height])
            .with_title("RustDisk")
            .with_icon(Arc::new(app_icon())),
        ..Default::default()
    };

    let app = App::new(settings, initial_path);

    eframe::run_native("RustDisk", options, Box::new(|_cc| Ok(Box::new(app))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Pos2, Rect, Vec2};
    use treemap::layout_squarified;

    #[test]
    fn human_sizes_read_naturally() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(999), "999 B");
        assert_eq!(human_size(1024), "1.0 KB");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(1024 * 1024), "1.0 MB");
        assert_eq!(human_size(1024 * 1024 * 1024), "1.0 GB");
        assert_eq!(human_size(512 * 1024 * 1024 * 1024), "512 GB");
    }

    #[test]
    fn layout_fills_area_with_one_rect_per_value() {
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let values = [40.0, 25.0, 20.0, 10.0, 5.0];
        let mut rects = Vec::new();
        layout_squarified(area, &values, &mut rects);

        assert_eq!(rects.len(), values.len());
        let covered: f32 = rects.iter().map(|r| r.width() * r.height()).sum();
        let expected = area.width() * area.height();
        assert!((covered - expected).abs() < expected * 0.01);
    }

    #[test]
    fn scan_sums_directory_sizes_bottom_up_and_updates_on_remove() {
        let base = std::env::temp_dir().join(format!("rustdisk-scan-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("a").join("b")).unwrap();
        std::fs::create_dir_all(base.join("c")).unwrap();
        std::fs::write(base.join("a").join("b").join("big.bin"), vec![0u8; 4096]).unwrap();
        std::fs::write(base.join("a").join("small.bin"), vec![0u8; 512]).unwrap();
        std::fs::write(base.join("c").join("other.bin"), vec![0u8; 1024]).unwrap();

        let mut result = scan(
            &base,
            Arc::new(Progress::default()),
            Arc::new(AtomicBool::new(false)),
            false,
        )
        .expect("scan completes");
        assert_eq!(result.file_count, 3);
        assert_eq!(result.total_bytes, 4096 + 512 + 1024);

        let top = result.children.get(&base).expect("root has children");
        let a = top.iter().find(|child| child.path.ends_with("a")).unwrap();
        let c = top.iter().find(|child| child.path.ends_with("c")).unwrap();
        assert_eq!(a.size, 4096 + 512);
        assert_eq!(c.size, 1024);

        result.remove_path(&base.join("a").join("b"), true);
        assert_eq!(result.file_count, 2);
        assert_eq!(result.total_bytes, 512 + 1024);
        let top_after = result.children.get(&base).unwrap();
        let a_after = top_after
            .iter()
            .find(|child| child.path.ends_with("a"))
            .unwrap();
        assert_eq!(a_after.size, 512);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn breadcrumbs_go_from_root_to_selection() {
        let root = Path::new("C:\\data");
        let selected = Path::new("C:\\data\\projects\\app");
        let crumbs = breadcrumbs(root, selected);
        assert_eq!(crumbs.len(), 3);
        assert_eq!(crumbs[0], root);
        assert_eq!(crumbs[2], selected);
    }

    #[test]
    fn scan_respects_cancel_flag() {
        let base =
            std::env::temp_dir().join(format!("rustdisk-cancel-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("file.txt"), b"hello").unwrap();

        let cancel = Arc::new(AtomicBool::new(true));
        let result = scan(&base, Arc::new(Progress::default()), cancel, false);
        assert!(result.is_none());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn scan_finds_duplicates_and_empty_folders() {
        let base = std::env::temp_dir().join(format!("rustdisk-v2-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("empty_dir")).unwrap();
        std::fs::create_dir_all(base.join("dups")).unwrap();

        let payload = vec![7u8; 2048];
        let diff_payload = vec![9u8; 2048];
        std::fs::write(base.join("copy1.bin"), &payload).unwrap();
        std::fs::write(base.join("dups").join("copy2.bin"), &payload).unwrap();
        std::fs::write(base.join("unique.bin"), &diff_payload).unwrap();

        let result = scan(
            &base,
            Arc::new(Progress::default()),
            Arc::new(AtomicBool::new(false)),
            false,
        )
        .expect("scan completes");

        let empty = result.empty_folders();
        assert_eq!(empty.len(), 1);
        assert!(empty[0].ends_with("empty_dir"));

        let groups = find_duplicates(
            &result.files,
            1024,
            &AtomicBool::new(false),
            &AtomicU64::new(0),
        );
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].files.len(), 2);
        assert_eq!(groups[0].wasted_bytes, 2048);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn list_drives_finds_system_drives() {
        let drives = list_drives();
        assert!(!drives.is_empty());
        assert!(drives.iter().any(|d| d.total > 0));
    }
}
