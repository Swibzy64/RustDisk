use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rayon::prelude::*;

#[derive(Clone)]
pub struct DriveInfo {
    pub root: String,
    pub letter: String,
    pub label: String,
    pub total: u64,
    pub free: u64,
    pub removable: bool,
}

#[cfg(windows)]
pub fn list_drives() -> Vec<DriveInfo> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    };
    use windows_sys::Win32::System::WindowsProgramming::{
        DRIVE_CDROM, DRIVE_FIXED, DRIVE_REMOTE, DRIVE_REMOVABLE,
    };

    fn wide(text: &str) -> Vec<u16> {
        std::ffi::OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    let mask = unsafe { GetLogicalDrives() };
    let mut drives = Vec::new();

    for index in 0..26u32 {
        if mask & (1 << index) == 0 {
            continue;
        }
        let letter = char::from(b'A' + index as u8);
        let root = format!("{letter}:\\");
        let path = wide(&root);

        let drive_type = unsafe { GetDriveTypeW(path.as_ptr()) };
        let usable = drive_type == DRIVE_FIXED
            || drive_type == DRIVE_REMOVABLE
            || drive_type == DRIVE_REMOTE
            || drive_type == DRIVE_CDROM;
        if !usable {
            continue;
        }

        let mut free_available: u64 = 0;
        let mut total: u64 = 0;
        let mut total_free: u64 = 0;
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                path.as_ptr(),
                &mut free_available,
                &mut total,
                &mut total_free,
            )
        };
        if ok == 0 || total == 0 {
            continue;
        }

        let mut label_buf = [0u16; 261];
        let labelled = unsafe {
            GetVolumeInformationW(
                path.as_ptr(),
                label_buf.as_mut_ptr(),
                label_buf.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            )
        };
        let label = if labelled == 0 {
            String::new()
        } else {
            let end = label_buf.iter().position(|&c| c == 0).unwrap_or(0);
            String::from_utf16_lossy(&label_buf[..end])
        };

        drives.push(DriveInfo {
            root,
            letter: format!("{letter}:"),
            label,
            total,
            free: total_free,
            removable: drive_type != DRIVE_FIXED,
        });
    }

    drives
}

#[cfg(not(windows))]
pub fn list_drives() -> Vec<DriveInfo> {
    vec![DriveInfo {
        root: "/".to_string(),
        letter: "/".to_string(),
        label: String::new(),
        total: 0,
        free: 0,
        removable: false,
    }]
}

#[derive(Default)]
pub struct Progress {
    pub files: AtomicU64,
    pub dirs: AtomicU64,
    pub bytes: AtomicU64,
}

#[derive(Clone)]
pub struct FileEntry {
    pub path: PathBuf,
    pub size: u64,
}

#[derive(Clone)]
pub struct Child {
    pub path: PathBuf,
    pub size: u64,
    pub is_dir: bool,
}

pub struct ScanResult {
    pub root: PathBuf,
    pub total_bytes: u64,
    pub file_count: u64,
    pub dir_count: u64,
    pub children: HashMap<PathBuf, Vec<Child>>,
    pub files: Vec<FileEntry>,
    pub ext_stats: Vec<(String, u64, u64)>,
    pub elapsed: Duration,
    pub errors: u64,
}

impl ScanResult {
    /// Removes a deleted file or folder from the in-memory index and subtracts
    /// its bytes from all ancestor folder totals so UI sizes stay accurate.
    pub fn remove_path(&mut self, target: &Path, is_dir: bool) {
        let mut removed_bytes: u64 = 0;
        let mut removed_files: u64 = 0;
        let mut removed_dirs: u64 = 0;
        let mut ext_deltas: HashMap<String, (u64, u64)> = HashMap::new();

        if is_dir {
            let removed_keys: Vec<PathBuf> = self
                .children
                .keys()
                .filter(|k| k.starts_with(target))
                .cloned()
                .collect();
            removed_dirs = removed_keys.len().max(1) as u64;
            for key in removed_keys {
                self.children.remove(&key);
            }

            if let Some(parent) = target.parent() {
                if let Some(siblings) = self.children.get_mut(parent) {
                    if let Some(pos) = siblings.iter().position(|c| c.path == target) {
                        removed_bytes = siblings[pos].size;
                        siblings.remove(pos);
                    }
                }
            }

            self.files.retain(|file| {
                if file.path.starts_with(target) {
                    removed_files += 1;
                    let ext = ext_key(&file.path);
                    let slot = ext_deltas.entry(ext).or_insert((0, 0));
                    slot.0 += file.size;
                    slot.1 += 1;
                    false
                } else {
                    true
                }
            });
        } else {
            if let Some(parent) = target.parent() {
                if let Some(siblings) = self.children.get_mut(parent) {
                    if let Some(pos) = siblings.iter().position(|c| c.path == target) {
                        removed_bytes = siblings[pos].size;
                        siblings.remove(pos);
                    }
                }
            }

            if let Some(pos) = self.files.iter().position(|f| f.path == target) {
                let file = self.files.remove(pos);
                if removed_bytes == 0 {
                    removed_bytes = file.size;
                }
                removed_files = 1;
                let ext = ext_key(&file.path);
                ext_deltas.insert(ext, (file.size, 1));
            }
        }

        self.total_bytes = self.total_bytes.saturating_sub(removed_bytes);
        self.file_count = self.file_count.saturating_sub(removed_files);
        self.dir_count = self.dir_count.saturating_sub(removed_dirs);

        if removed_bytes > 0 {
            // Walk up from target.parent() to root, updating each ancestor's entry in its parent.
            let mut cursor = target.parent();
            while let Some(dir) = cursor {
                if dir == self.root {
                    break;
                }
                if let Some(parent) = dir.parent() {
                    if let Some(siblings) = self.children.get_mut(parent) {
                        if let Some(entry) = siblings.iter_mut().find(|c| c.path == dir) {
                            entry.size = entry.size.saturating_sub(removed_bytes);
                        }
                        siblings.sort_unstable_by(|a, b| b.size.cmp(&a.size));
                    }
                    cursor = Some(parent);
                } else {
                    break;
                }
            }
        }

        if !ext_deltas.is_empty() {
            for (ext, bytes, count) in &mut self.ext_stats {
                if let Some(&(db, dc)) = ext_deltas.get(ext) {
                    *bytes = bytes.saturating_sub(db);
                    *count = count.saturating_sub(dc);
                }
            }
            self.ext_stats
                .retain(|(_, bytes, count)| *count > 0 || *bytes > 0);
            self.ext_stats.sort_unstable_by(|a, b| b.1.cmp(&a.1));
        }
    }
}

struct DirNode {
    path: PathBuf,
    depth: u16,
    direct_bytes: u64,
    files: Vec<(PathBuf, u64)>,
}

struct WalkBatch {
    nodes: Vec<DirNode>,
    errors: u64,
}

impl Default for WalkBatch {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            errors: 0,
        }
    }
}

const MAX_DEPTH: u16 = 128;

fn collect_dir(
    dir: &Path,
    depth: u16,
    progress: &Progress,
    cancel: &AtomicBool,
    local: &mut WalkBatch,
    sink: &Mutex<Vec<WalkBatch>>,
) {
    if cancel.load(Ordering::Relaxed) {
        return;
    }

    let reader = match std::fs::read_dir(dir) {
        Ok(reader) => reader,
        Err(_) => {
            local.errors += 1;
            return;
        }
    };

    let mut subdirs: Vec<PathBuf> = Vec::new();
    let mut files: Vec<(PathBuf, u64)> = Vec::new();
    let mut dir_bytes: u64 = 0;

    for entry in reader {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => {
                local.errors += 1;
                continue;
            }
        };

        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(_) => {
                local.errors += 1;
                continue;
            }
        };

        // Skip symlinks and NTFS junctions so we never double-count or loop.
        if file_type.is_symlink() {
            continue;
        }

        let path = entry.path();
        if file_type.is_dir() {
            subdirs.push(path);
        } else if file_type.is_file() {
            let size = match entry.metadata() {
                Ok(metadata) => metadata.len(),
                Err(_) => {
                    local.errors += 1;
                    continue;
                }
            };
            dir_bytes += size;
            files.push((path, size));
        }
    }

    // Batch progress updates once per directory to avoid cross-core atomic contention.
    if !files.is_empty() {
        progress
            .files
            .fetch_add(files.len() as u64, Ordering::Relaxed);
        progress.bytes.fetch_add(dir_bytes, Ordering::Relaxed);
    }
    if !subdirs.is_empty() {
        progress
            .dirs
            .fetch_add(subdirs.len() as u64, Ordering::Relaxed);
    }

    local.nodes.push(DirNode {
        path: dir.to_path_buf(),
        depth,
        direct_bytes: dir_bytes,
        files,
    });

    if depth >= MAX_DEPTH || subdirs.is_empty() || cancel.load(Ordering::Relaxed) {
        return;
    }

    if subdirs.len() == 1 {
        collect_dir(&subdirs[0], depth + 1, progress, cancel, local, sink);
        return;
    }

    // Continue the first branch in `local` and fan out the rest across Rayon workers.
    let (first, rest) = (&subdirs[0], &subdirs[1..]);
    rayon::join(
        || collect_dir(first, depth + 1, progress, cancel, local, sink),
        || {
            rest.par_iter()
                .fold(WalkBatch::default, |mut worker, subdir| {
                    collect_dir(subdir, depth + 1, progress, cancel, &mut worker, sink);
                    worker
                })
                .for_each(|worker| {
                    if !worker.nodes.is_empty() || worker.errors > 0 {
                        if let Ok(mut guard) = sink.lock() {
                            guard.push(worker);
                        }
                    }
                });
        },
    );
}

fn ext_key(path: &Path) -> String {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) if ext.bytes().all(|b| !b.is_ascii_uppercase()) => ext.to_string(),
        Some(ext) => ext.to_lowercase(),
        None => "(no extension)".to_string(),
    }
}

pub fn scan(root: &Path, progress: Arc<Progress>, cancel: Arc<AtomicBool>) -> Option<ScanResult> {
    let start = Instant::now();
    let mut root_batch = WalkBatch::default();
    let sink = Mutex::new(Vec::new());

    collect_dir(root, 0, &progress, &cancel, &mut root_batch, &sink);

    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    let extra_batches = sink.into_inner().unwrap_or_default();
    let total_nodes =
        root_batch.nodes.len() + extra_batches.iter().map(|b| b.nodes.len()).sum::<usize>();
    let mut nodes = Vec::with_capacity(total_nodes);
    let mut errors = root_batch.errors;
    nodes.extend(root_batch.nodes);
    for batch in extra_batches {
        errors += batch.errors;
        nodes.extend(batch.nodes);
    }

    if nodes.is_empty() {
        return Some(ScanResult {
            root: root.to_path_buf(),
            total_bytes: 0,
            file_count: 0,
            dir_count: 0,
            children: HashMap::new(),
            files: Vec::new(),
            ext_stats: Vec::new(),
            elapsed: start.elapsed(),
            errors,
        });
    }

    let dir_count = nodes.len().saturating_sub(1) as u64;

    // Index every directory path once; files stay grouped inside their owning DirNode
    // so we never hash or allocate parent paths per file.
    let mut dir_index: HashMap<&Path, usize> = HashMap::with_capacity(nodes.len());
    let mut max_depth: usize = 0;
    for (index, node) in nodes.iter().enumerate() {
        dir_index.insert(node.path.as_path(), index);
        max_depth = max_depth.max(node.depth as usize);
    }

    let mut parents = vec![0usize; nodes.len()];
    let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); max_depth + 1];
    let mut totals = vec![0u64; nodes.len()];
    let mut total_files = 0usize;

    for (index, node) in nodes.iter().enumerate() {
        totals[index] = node.direct_bytes;
        total_files += node.files.len();
        if index > 0 {
            if let Some(parent) = node.path.parent() {
                if let Some(&parent_idx) = dir_index.get(parent) {
                    parents[index] = parent_idx;
                }
            }
            buckets[node.depth as usize].push(index);
        }
    }

    // Bottom-up roll-up in O(dirs) by depth bucket — no sorting or component parsing.
    for depth in (1..=max_depth).rev() {
        for &index in &buckets[depth] {
            let size = totals[index];
            if size > 0 {
                totals[parents[index]] += size;
            }
        }
    }
    drop(dir_index);

    let total_bytes = totals[0];

    // Pre-allocate child vectors per directory, then attach subdirs and direct files.
    let mut child_lists: Vec<Vec<Child>> = nodes
        .iter()
        .map(|node| Vec::with_capacity(node.files.len()))
        .collect();

    for index in 1..nodes.len() {
        let parent_idx = parents[index];
        child_lists[parent_idx].push(Child {
            path: nodes[index].path.clone(),
            size: totals[index],
            is_dir: true,
        });
    }

    let mut files = Vec::with_capacity(total_files);
    let mut ext_map: HashMap<String, (u64, u64)> = HashMap::with_capacity(256);
    let mut lower_buf = String::with_capacity(16);

    for (index, node) in nodes.iter().enumerate() {
        let slot_list = &mut child_lists[index];
        for (path, size) in &node.files {
            let size = *size;
            slot_list.push(Child {
                path: path.clone(),
                size,
                is_dir: false,
            });
            files.push(FileEntry {
                path: path.clone(),
                size,
            });

            match path.extension().and_then(|e| e.to_str()) {
                Some(ext) if ext.bytes().all(|b| !b.is_ascii_uppercase()) => {
                    if let Some(slot) = ext_map.get_mut(ext) {
                        slot.0 += size;
                        slot.1 += 1;
                    } else {
                        ext_map.insert(ext.to_string(), (size, 1));
                    }
                }
                Some(ext) => {
                    lower_buf.clear();
                    for ch in ext.chars() {
                        for lc in ch.to_lowercase() {
                            lower_buf.push(lc);
                        }
                    }
                    if let Some(slot) = ext_map.get_mut(lower_buf.as_str()) {
                        slot.0 += size;
                        slot.1 += 1;
                    } else {
                        ext_map.insert(lower_buf.clone(), (size, 1));
                    }
                }
                None => {
                    if let Some(slot) = ext_map.get_mut("(no extension)") {
                        slot.0 += size;
                        slot.1 += 1;
                    } else {
                        ext_map.insert("(no extension)".to_string(), (size, 1));
                    }
                }
            }
        }
    }

    // Sort all child lists and global files in parallel.
    child_lists.par_iter_mut().for_each(|list| {
        list.sort_unstable_by(|a, b| b.size.cmp(&a.size));
    });
    files.par_sort_unstable_by(|a, b| b.size.cmp(&a.size));

    let mut children: HashMap<PathBuf, Vec<Child>> = HashMap::with_capacity(nodes.len());
    for (node, list) in nodes.into_iter().zip(child_lists.into_iter()) {
        children.insert(node.path, list);
    }

    let mut ext_stats: Vec<(String, u64, u64)> = ext_map
        .into_iter()
        .map(|(ext, (bytes, count))| (ext, bytes, count))
        .collect();
    ext_stats.sort_unstable_by(|a, b| b.1.cmp(&a.1));

    Some(ScanResult {
        root: root.to_path_buf(),
        total_bytes,
        file_count: files.len() as u64,
        dir_count,
        children,
        files,
        ext_stats,
        elapsed: start.elapsed(),
        errors,
    })
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

pub fn breadcrumbs(root: &Path, selected: &Path) -> Vec<PathBuf> {
    let mut crumbs = vec![selected.to_path_buf()];
    let mut cursor = selected;
    while cursor != root {
        match cursor.parent() {
            Some(parent) => {
                crumbs.push(parent.to_path_buf());
                cursor = parent;
            }
            None => break,
        }
    }
    crumbs.reverse();
    crumbs
}
