#[cfg(not(windows))]
use std::path::Path;
#[cfg(not(windows))]
use std::sync::atomic::AtomicBool;

#[cfg(not(windows))]
use crate::scanner::{Progress, ScanResult};

#[cfg(windows)]
mod win {
    use std::collections::{HashMap, VecDeque};
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    use rayon::prelude::*;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetVolumeInformationW, ReadFile, SetFilePointerEx, FILE_BEGIN,
        FILE_FLAG_SEQUENTIAL_SCAN, FILE_GENERIC_READ, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Ioctl::{FSCTL_GET_NTFS_VOLUME_DATA, NTFS_VOLUME_DATA_BUFFER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    use crate::scanner::{Child, FileEntry, Progress, ScanResult};

    const ROOT_FRN: usize = 5;
    const FILE_ATTR_REPARSE_POINT: u32 = 0x0400;
    const MFT_RECORD_IN_USE: u16 = 0x0001;
    const MFT_RECORD_IS_DIR: u16 = 0x0002;
    const FN_FLAG_IS_DIR: u32 = 0x1000_0000;
    const FN_FLAG_DOS_DIR: u32 = 0x0000_0010;

    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    pub fn is_elevated() -> bool {
        unsafe {
            let mut token: HANDLE = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return false;
            }
            let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
            let mut ret_len: u32 = 0;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                (&mut elevation as *mut TOKEN_ELEVATION).cast(),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut ret_len,
            );
            CloseHandle(token);
            ok != 0 && elevation.TokenIsElevated != 0
        }
    }

    pub fn relaunch_as_admin(target_path: &Path) -> bool {
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        let verb = wide("runas");
        let file = wide(&exe.to_string_lossy());
        let raw = target_path.to_string_lossy();
        let params_str = if raw.ends_with('\\') {
            format!("\"{raw}\\\"")
        } else {
            format!("\"{raw}\"")
        };
        let params = wide(&params_str);
        let rc = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                params.as_ptr(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        (rc as isize) > 32
    }

    #[derive(Clone, Default)]
    pub(super) struct ParsedRecord {
        pub valid: bool,
        pub base_frn: u64,
        pub is_dir: bool,
        pub is_reparse: bool,
        pub parent_frn: u64,
        pub name_ns: u8,
        pub name: Option<OsString>,
        pub data_size: Option<u64>,
    }

    pub(super) fn apply_usa_fixup(record: &mut [u8], sector_size: usize) -> bool {
        if record.len() < 48 || &record[0..4] != b"FILE" {
            return false;
        }
        let usa_offset = u16::from_le_bytes([record[4], record[5]]) as usize;
        let usa_count = u16::from_le_bytes([record[6], record[7]]) as usize;
        if usa_count < 2 || usa_offset + usa_count * 2 > record.len() {
            return false;
        }
        let seq = [record[usa_offset], record[usa_offset + 1]];
        for sector in 1..usa_count {
            let end = sector * sector_size;
            if end > record.len() || end < 2 {
                return false;
            }
            if record[end - 2] != seq[0] || record[end - 1] != seq[1] {
                return false;
            }
            let fix_pos = usa_offset + sector * 2;
            record[end - 2] = record[fix_pos];
            record[end - 1] = record[fix_pos + 1];
        }
        true
    }

    pub(super) fn parse_data_runs(runs: &[u8]) -> Vec<(Option<u64>, u64)> {
        let mut out = Vec::new();
        let mut pos = 0usize;
        let mut current_lcn: i64 = 0;

        while pos < runs.len() {
            let header = runs[pos];
            pos += 1;
            if header == 0 {
                break;
            }
            let len_bytes = (header & 0x0F) as usize;
            let off_bytes = ((header >> 4) & 0x0F) as usize;
            if len_bytes == 0
                || len_bytes > 8
                || off_bytes > 8
                || pos + len_bytes + off_bytes > runs.len()
            {
                break;
            }

            let mut cluster_count: u64 = 0;
            for i in 0..len_bytes {
                cluster_count |= (runs[pos + i] as u64) << (i * 8);
            }
            pos += len_bytes;

            if off_bytes > 0 {
                let mut raw: u64 = 0;
                for i in 0..off_bytes {
                    raw |= (runs[pos + i] as u64) << (i * 8);
                }
                let sign_bit = 1u64 << (off_bytes * 8 - 1);
                let delta = if (raw & sign_bit) != 0 && off_bytes < 8 {
                    (raw | (!0u64 << (off_bytes * 8))) as i64
                } else {
                    raw as i64
                };
                current_lcn += delta;
                if current_lcn >= 0 && cluster_count > 0 {
                    out.push((Some(current_lcn as u64), cluster_count));
                }
            } else if cluster_count > 0 {
                out.push((None, cluster_count));
            }
            pos += off_bytes;
        }
        out
    }

    pub(super) fn parse_mft_record(buf: &mut [u8], sector_size: usize) -> ParsedRecord {
        let mut rec = ParsedRecord::default();
        if buf.len() < 48 || &buf[0..4] != b"FILE" {
            return rec;
        }
        let flags = u16::from_le_bytes([buf[22], buf[23]]);
        if (flags & MFT_RECORD_IN_USE) == 0 {
            return rec;
        }
        if !apply_usa_fixup(buf, sector_size) {
            return rec;
        }

        rec.valid = true;
        rec.is_dir = (flags & MFT_RECORD_IS_DIR) != 0;

        let base_raw = u64::from_le_bytes(buf[32..40].try_into().unwrap());
        rec.base_frn = base_raw & 0x0000_FFFF_FFFF_FFFF;

        let first_attr = u16::from_le_bytes([buf[20], buf[21]]) as usize;
        let bytes_in_use = u32::from_le_bytes(buf[24..28].try_into().unwrap()) as usize;
        let limit = bytes_in_use.min(buf.len());
        let mut off = first_attr;

        while off + 16 <= limit {
            let attr_type = u32::from_le_bytes(buf[off..off + 4].try_into().unwrap());
            if attr_type == 0xFFFF_FFFF {
                break;
            }
            let attr_len = u32::from_le_bytes(buf[off + 4..off + 8].try_into().unwrap()) as usize;
            if attr_len < 16 || off + attr_len > limit {
                break;
            }
            let non_resident = buf[off + 8];
            let attr_name_len = buf[off + 9];

            if attr_type == 0x30 && non_resident == 0 && off + 24 <= limit {
                let val_len =
                    u32::from_le_bytes(buf[off + 16..off + 20].try_into().unwrap()) as usize;
                let val_off =
                    u16::from_le_bytes(buf[off + 20..off + 22].try_into().unwrap()) as usize;
                let fn_start = off + val_off;
                if val_len >= 66 && fn_start + val_len <= off + attr_len {
                    let fn_buf = &buf[fn_start..fn_start + val_len];
                    let parent_raw = u64::from_le_bytes(fn_buf[0..8].try_into().unwrap());
                    let parent_frn = parent_raw & 0x0000_FFFF_FFFF_FFFF;
                    let fn_flags = u32::from_le_bytes(fn_buf[56..60].try_into().unwrap());
                    let name_len = fn_buf[64] as usize;
                    let ns = fn_buf[65];

                    if 66 + name_len * 2 <= fn_buf.len() {
                        // Prefer Win32 / POSIX / Win32+DOS (ns != 2) over DOS 8.3 short names (ns == 2).
                        let replace = rec.name.is_none() || (rec.name_ns == 2 && ns != 2);
                        if replace {
                            let mut utf16 = Vec::with_capacity(name_len);
                            for i in 0..name_len {
                                let lo = fn_buf[66 + i * 2];
                                let hi = fn_buf[66 + i * 2 + 1];
                                utf16.push(u16::from_le_bytes([lo, hi]));
                            }
                            rec.name = Some(OsString::from_wide(&utf16));
                            rec.name_ns = ns;
                            rec.parent_frn = parent_frn;
                            if (fn_flags & (FN_FLAG_IS_DIR | FN_FLAG_DOS_DIR)) != 0 {
                                rec.is_dir = true;
                            }
                            if (fn_flags & FILE_ATTR_REPARSE_POINT) != 0 {
                                rec.is_reparse = true;
                            }
                        }
                    }
                }
            } else if attr_type == 0x80 && attr_name_len == 0 {
                if non_resident == 0 && off + 24 <= limit {
                    let val_len =
                        u32::from_le_bytes(buf[off + 16..off + 20].try_into().unwrap()) as u64;
                    rec.data_size = Some(rec.data_size.unwrap_or(0).max(val_len));
                } else if non_resident == 1 && off + 56 <= limit {
                    let data_size = u64::from_le_bytes(buf[off + 48..off + 56].try_into().unwrap());
                    rec.data_size = Some(rec.data_size.unwrap_or(0).max(data_size));
                }
            }

            off += attr_len;
        }

        rec
    }

    fn extract_mft_runs(record0: &mut [u8], sector_size: usize) -> Vec<(Option<u64>, u64)> {
        if !apply_usa_fixup(record0, sector_size) {
            return Vec::new();
        }
        let first_attr = u16::from_le_bytes([record0[20], record0[21]]) as usize;
        let bytes_in_use = u32::from_le_bytes(record0[24..28].try_into().unwrap()) as usize;
        let limit = bytes_in_use.min(record0.len());
        let mut off = first_attr;
        while off + 16 <= limit {
            let attr_type = u32::from_le_bytes(record0[off..off + 4].try_into().unwrap());
            if attr_type == 0xFFFF_FFFF {
                break;
            }
            let attr_len =
                u32::from_le_bytes(record0[off + 4..off + 8].try_into().unwrap()) as usize;
            if attr_len < 16 || off + attr_len > limit {
                break;
            }
            if attr_type == 0x80
                && record0[off + 8] == 1
                && record0[off + 9] == 0
                && off + 34 <= limit
            {
                let runs_off =
                    u16::from_le_bytes(record0[off + 32..off + 34].try_into().unwrap()) as usize;
                if off + runs_off < off + attr_len {
                    return parse_data_runs(&record0[off + runs_off..off + attr_len]);
                }
            }
            off += attr_len;
        }
        Vec::new()
    }

    struct RawHandle(HANDLE);
    impl Drop for RawHandle {
        fn drop(&mut self) {
            if self.0 != INVALID_HANDLE_VALUE && !self.0.is_null() {
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    fn read_exact_at(handle: HANDLE, offset: u64, buf: &mut [u8]) -> bool {
        unsafe {
            let mut new_pos: i64 = 0;
            if SetFilePointerEx(handle, offset as i64, &mut new_pos, FILE_BEGIN) == 0 {
                return false;
            }
            let mut read_total = 0usize;
            while read_total < buf.len() {
                let mut chunk_read: u32 = 0;
                let ok = ReadFile(
                    handle,
                    buf[read_total..].as_mut_ptr(),
                    (buf.len() - read_total) as u32,
                    &mut chunk_read,
                    std::ptr::null_mut(),
                );
                if ok == 0 || chunk_read == 0 {
                    return false;
                }
                read_total += chunk_read as usize;
            }
            true
        }
    }

    fn drive_root_letter(path: &Path) -> Option<char> {
        let s = path.to_string_lossy();
        let trimmed = s.trim();
        let bytes = trimmed.as_bytes();
        if bytes.len() == 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
            return Some((bytes[0] as char).to_ascii_uppercase());
        }
        if bytes.len() == 3
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/')
            && bytes[0].is_ascii_alphabetic()
        {
            return Some((bytes[0] as char).to_ascii_uppercase());
        }
        None
    }

    fn is_ntfs_volume(letter: char) -> bool {
        let root = wide(&format!("{letter}:\\"));
        let mut fs_name = [0u16; 32];
        let ok = unsafe {
            GetVolumeInformationW(
                root.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                fs_name.as_mut_ptr(),
                fs_name.len() as u32,
            )
        };
        if ok == 0 {
            return false;
        }
        let len = fs_name.iter().position(|&c| c == 0).unwrap_or(0);
        String::from_utf16_lossy(&fs_name[..len]).eq_ignore_ascii_case("NTFS")
    }

    pub fn try_scan_ntfs(
        root: &Path,
        progress: &Progress,
        cancel: &AtomicBool,
    ) -> Option<ScanResult> {
        let letter = drive_root_letter(root)?;
        if !is_ntfs_volume(letter) {
            return None;
        }

        let start = Instant::now();
        let volume_path = wide(&format!(r"\\.\{letter}:"));
        let handle = unsafe {
            CreateFileW(
                volume_path.as_ptr(),
                FILE_GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_SEQUENTIAL_SCAN,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return None;
        }
        let handle = RawHandle(handle);

        let mut vol_data: NTFS_VOLUME_DATA_BUFFER = unsafe { std::mem::zeroed() };
        let mut bytes_returned: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                handle.0,
                FSCTL_GET_NTFS_VOLUME_DATA,
                std::ptr::null(),
                0,
                (&mut vol_data as *mut NTFS_VOLUME_DATA_BUFFER).cast(),
                std::mem::size_of::<NTFS_VOLUME_DATA_BUFFER>() as u32,
                &mut bytes_returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return None;
        }

        let sector_size = vol_data.BytesPerSector.max(512) as usize;
        let cluster_size = vol_data.BytesPerCluster.max(512) as u64;
        let record_size = vol_data.BytesPerFileRecordSegment.max(1024) as usize;
        let mft_bytes = vol_data.MftValidDataLength.max(0) as u64;
        if mft_bytes < record_size as u64 {
            return None;
        }
        let mft_start_offset = (vol_data.MftStartLcn.max(0) as u64) * cluster_size;

        let mut rec0 = vec![0u8; record_size];
        if !read_exact_at(handle.0, mft_start_offset, &mut rec0) {
            return None;
        }
        let mut runs = extract_mft_runs(&mut rec0, sector_size);
        if runs.is_empty() {
            runs.push((
                Some(vol_data.MftStartLcn.max(0) as u64),
                mft_bytes.div_ceil(cluster_size),
            ));
        }

        let total_records = (mft_bytes / record_size as u64) as usize;
        let mut parsed: Vec<ParsedRecord> = Vec::with_capacity(total_records);

        const CHUNK_TARGET: usize = 4 * 1024 * 1024;
        let mut read_buf = Vec::new();
        let mut remaining_mft_bytes = mft_bytes;

        for (maybe_lcn, cluster_count) in runs {
            if cancel.load(Ordering::Relaxed) || remaining_mft_bytes == 0 {
                break;
            }
            let mut extent_bytes = (cluster_count * cluster_size).min(remaining_mft_bytes);
            remaining_mft_bytes -= extent_bytes;

            let Some(lcn) = maybe_lcn else {
                let skipped_records = (extent_bytes as usize) / record_size;
                parsed.resize_with(parsed.len() + skipped_records, ParsedRecord::default);
                continue;
            };
            let mut extent_offset = lcn * cluster_size;

            while extent_bytes > 0 {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let to_read = (extent_bytes as usize).min(CHUNK_TARGET);
                let aligned_read = (to_read / record_size) * record_size;
                if aligned_read == 0 {
                    break;
                }
                read_buf.resize(aligned_read, 0);
                if !read_exact_at(handle.0, extent_offset, &mut read_buf) {
                    return None;
                }

                let chunk_parsed: Vec<ParsedRecord> = read_buf
                    .par_chunks_exact(record_size)
                    .map(|slice| {
                        let mut local = slice.to_vec();
                        parse_mft_record(&mut local, sector_size)
                    })
                    .collect();

                let mut files_delta = 0u64;
                let mut dirs_delta = 0u64;
                let mut bytes_delta = 0u64;
                for item in &chunk_parsed {
                    if item.valid && item.base_frn == 0 {
                        if item.is_dir {
                            dirs_delta += 1;
                        } else {
                            files_delta += 1;
                            bytes_delta += item.data_size.unwrap_or(0);
                        }
                    }
                }
                progress.files.fetch_add(files_delta, Ordering::Relaxed);
                progress.dirs.fetch_add(dirs_delta, Ordering::Relaxed);
                progress.bytes.fetch_add(bytes_delta, Ordering::Relaxed);

                parsed.extend(chunk_parsed);
                extent_offset += aligned_read as u64;
                extent_bytes -= aligned_read as u64;
            }
        }

        if cancel.load(Ordering::Relaxed) {
            return None;
        }

        // Merge extension MFT records into their base FRN.
        for idx in 0..parsed.len() {
            if !parsed[idx].valid || parsed[idx].base_frn == 0 {
                continue;
            }
            let base = parsed[idx].base_frn as usize;
            if base < parsed.len() && parsed[base].valid {
                if let Some(sz) = parsed[idx].data_size {
                    parsed[base].data_size = Some(parsed[base].data_size.unwrap_or(0).max(sz));
                }
                if parsed[base].name.is_none() {
                    if let Some(name) = parsed[idx].name.take() {
                        parsed[base].name = Some(name);
                        parsed[base].parent_frn = parsed[idx].parent_frn;
                    }
                }
            }
        }

        // Group base records by parent FRN (only valid base records, skipping NTFS system metafiles FRN < 16 except root 5).
        let mut by_parent: HashMap<usize, Vec<usize>> = HashMap::with_capacity(parsed.len() / 8);
        for (frn, rec) in parsed.iter().enumerate() {
            if !rec.valid || rec.base_frn != 0 || frn == ROOT_FRN {
                continue;
            }
            if frn < 16 {
                continue;
            }
            if rec.name.is_none() {
                continue;
            }
            by_parent
                .entry(rec.parent_frn as usize)
                .or_default()
                .push(frn);
        }

        // BFS from ROOT_FRN (5) so cycles, orphans, and reparse points are cleanly excluded.
        let root_path = PathBuf::from(format!("{letter}:\\"));
        struct DirSlot {
            frn: usize,
            path: PathBuf,
            parent_dir_idx: usize,
            direct_bytes: u64,
            files: Vec<(PathBuf, u64)>,
        }

        let mut dir_slots: Vec<DirSlot> = Vec::with_capacity(by_parent.len());
        dir_slots.push(DirSlot {
            frn: ROOT_FRN,
            path: root_path.clone(),
            parent_dir_idx: 0,
            direct_bytes: 0,
            files: Vec::new(),
        });

        let mut queue = VecDeque::new();
        queue.push_back(0usize);

        while let Some(dir_idx) = queue.pop_front() {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let frn = dir_slots[dir_idx].frn;
            let dir_path = dir_slots[dir_idx].path.clone();

            let Some(children_frns) = by_parent.remove(&frn) else {
                continue;
            };

            let mut direct_bytes = 0u64;
            let mut direct_files = Vec::new();

            for child_frn in children_frns {
                let rec = &parsed[child_frn];
                if rec.is_reparse {
                    continue;
                }
                let Some(name) = rec.name.as_ref() else {
                    continue;
                };
                // Skip NTFS metadata directory `$Extend` at root if present
                if frn == ROOT_FRN && name.to_string_lossy().eq_ignore_ascii_case("$Extend") {
                    continue;
                }
                let child_path = dir_path.join(name);
                if rec.is_dir {
                    let next_idx = dir_slots.len();
                    dir_slots.push(DirSlot {
                        frn: child_frn,
                        path: child_path,
                        parent_dir_idx: dir_idx,
                        direct_bytes: 0,
                        files: Vec::new(),
                    });
                    queue.push_back(next_idx);
                } else {
                    let sz = rec.data_size.unwrap_or(0);
                    direct_bytes += sz;
                    direct_files.push((child_path, sz));
                }
            }

            dir_slots[dir_idx].direct_bytes = direct_bytes;
            dir_slots[dir_idx].files = direct_files;
        }

        // BFS order guarantees parent_dir_idx < child_dir_idx, so reverse order rolls up in 1 pass!
        let mut totals: Vec<u64> = dir_slots.iter().map(|d| d.direct_bytes).collect();
        for idx in (1..dir_slots.len()).rev() {
            let p = dir_slots[idx].parent_dir_idx;
            totals[p] += totals[idx];
        }
        let total_bytes = totals[0];
        let dir_count = dir_slots.len().saturating_sub(1) as u64;

        let mut child_lists: Vec<Vec<Child>> = dir_slots
            .iter()
            .map(|d| Vec::with_capacity(d.files.len()))
            .collect();
        for idx in 1..dir_slots.len() {
            let p = dir_slots[idx].parent_dir_idx;
            child_lists[p].push(Child {
                path: dir_slots[idx].path.clone(),
                size: totals[idx],
                is_dir: true,
            });
        }

        let total_files: usize = dir_slots.iter().map(|d| d.files.len()).sum();
        let mut files = Vec::with_capacity(total_files);
        let mut ext_map: HashMap<String, (u64, u64)> = HashMap::with_capacity(256);
        let mut lower_buf = String::with_capacity(16);

        for (idx, slot) in dir_slots.iter().enumerate() {
            let list = &mut child_lists[idx];
            for (path, size) in &slot.files {
                let size = *size;
                list.push(Child {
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
                        if let Some(entry) = ext_map.get_mut(ext) {
                            entry.0 += size;
                            entry.1 += 1;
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
                        if let Some(entry) = ext_map.get_mut(lower_buf.as_str()) {
                            entry.0 += size;
                            entry.1 += 1;
                        } else {
                            ext_map.insert(lower_buf.clone(), (size, 1));
                        }
                    }
                    None => {
                        if let Some(entry) = ext_map.get_mut("(no extension)") {
                            entry.0 += size;
                            entry.1 += 1;
                        } else {
                            ext_map.insert("(no extension)".to_string(), (size, 1));
                        }
                    }
                }
            }
        }

        child_lists.par_iter_mut().for_each(|list| {
            list.sort_unstable_by_key(|c| std::cmp::Reverse(c.size));
        });
        files.par_sort_unstable_by_key(|f| std::cmp::Reverse(f.size));

        let mut children: HashMap<PathBuf, Vec<Child>> = HashMap::with_capacity(dir_slots.len());
        for (slot, list) in dir_slots.into_iter().zip(child_lists) {
            children.insert(slot.path, list);
        }

        let mut ext_stats: Vec<(String, u64, u64)> = ext_map
            .into_iter()
            .map(|(ext, (bytes, count))| (ext, bytes, count))
            .collect();
        ext_stats.sort_unstable_by_key(|a| std::cmp::Reverse(a.1));

        Some(ScanResult {
            root: root_path,
            total_bytes,
            file_count: files.len() as u64,
            dir_count,
            children,
            files,
            ext_stats,
            elapsed: start.elapsed(),
            errors: 0,
            scan_mode: "NTFS MFT",
        })
    }
}

#[cfg(windows)]
pub use win::{is_elevated, relaunch_as_admin, try_scan_ntfs};

#[cfg(not(windows))]
pub fn is_elevated() -> bool {
    false
}

#[cfg(not(windows))]
pub fn relaunch_as_admin(_target_path: &Path) -> bool {
    false
}

#[cfg(not(windows))]
pub fn try_scan_ntfs(
    _root: &Path,
    _progress: &Progress,
    _cancel: &AtomicBool,
) -> Option<ScanResult> {
    None
}

#[cfg(all(test, windows))]
mod tests {
    use super::win::{apply_usa_fixup, parse_data_runs, parse_mft_record};

    #[test]
    fn data_runs_decode_signed_deltas_and_counts() {
        // Run 1: header 0x21 -> len=1 byte (0x08 clusters), offset=2 bytes (+0x0100)
        // Run 2: header 0x11 -> len=1 byte (0x04 clusters), offset=1 byte (-16 = 0xF0)
        // End: 0x00
        let runs = [0x21, 0x08, 0x00, 0x01, 0x11, 0x04, 0xF0, 0x00];
        let decoded = parse_data_runs(&runs);
        assert_eq!(decoded, vec![(Some(0x0100), 8), (Some(0x0100 - 16), 4)]);
    }

    #[test]
    fn usa_fixup_restores_sector_end_bytes() {
        let mut buf = vec![0u8; 1024];
        buf[0..4].copy_from_slice(b"FILE");
        // usa_offset = 48, usa_count = 3 (1 seq + 2 sectors)
        buf[4..6].copy_from_slice(&48u16.to_le_bytes());
        buf[6..8].copy_from_slice(&3u16.to_le_bytes());
        buf[48..50].copy_from_slice(&[0xAA, 0xBB]);
        buf[50..52].copy_from_slice(&[0x11, 0x22]);
        buf[52..54].copy_from_slice(&[0x33, 0x44]);
        buf[510..512].copy_from_slice(&[0xAA, 0xBB]);
        buf[1022..1024].copy_from_slice(&[0xAA, 0xBB]);

        assert!(apply_usa_fixup(&mut buf, 512));
        assert_eq!(&buf[510..512], &[0x11, 0x22]);
        assert_eq!(&buf[1022..1024], &[0x33, 0x44]);
    }

    #[test]
    fn mft_record_parses_filename_and_resident_data() {
        let mut buf = vec![0u8; 1024];
        buf[0..4].copy_from_slice(b"FILE");
        buf[4..6].copy_from_slice(&48u16.to_le_bytes());
        buf[6..8].copy_from_slice(&3u16.to_le_bytes());
        buf[20..22].copy_from_slice(&56u16.to_le_bytes()); // first_attr
        buf[22..24].copy_from_slice(&1u16.to_le_bytes()); // in use
        buf[48..50].copy_from_slice(&[1, 0]);
        buf[510..512].copy_from_slice(&[1, 0]);
        buf[1022..1024].copy_from_slice(&[1, 0]);

        // Attribute 1: $FILE_NAME (0x30) at offset 56, len 96
        let a1 = 56usize;
        buf[a1..a1 + 4].copy_from_slice(&0x30u32.to_le_bytes());
        buf[a1 + 4..a1 + 8].copy_from_slice(&96u32.to_le_bytes());
        buf[a1 + 8] = 0; // resident
        buf[a1 + 16..a1 + 20].copy_from_slice(&72u32.to_le_bytes()); // val_len
        buf[a1 + 20..a1 + 22].copy_from_slice(&24u16.to_le_bytes()); // val_off
        let f = a1 + 24;
        buf[f..f + 8].copy_from_slice(&5u64.to_le_bytes()); // parent = 5
        buf[f + 64] = 3; // name len = 3 ("a.c")
        buf[f + 65] = 1; // Win32
        buf[f + 66..f + 68].copy_from_slice(&(b'a' as u16).to_le_bytes());
        buf[f + 68..f + 70].copy_from_slice(&(b'.' as u16).to_le_bytes());
        buf[f + 70..f + 72].copy_from_slice(&(b'c' as u16).to_le_bytes());

        // Attribute 2: $DATA (0x80) at offset 152, len 24, resident size = 42
        let a2 = a1 + 96;
        buf[a2..a2 + 4].copy_from_slice(&0x80u32.to_le_bytes());
        buf[a2 + 4..a2 + 8].copy_from_slice(&24u32.to_le_bytes());
        buf[a2 + 8] = 0;
        buf[a2 + 16..a2 + 20].copy_from_slice(&42u32.to_le_bytes());

        // End marker
        let end = a2 + 24;
        buf[end..end + 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        buf[24..28].copy_from_slice(&((end + 4) as u32).to_le_bytes());

        let rec = parse_mft_record(&mut buf, 512);
        assert!(rec.valid);
        assert!(!rec.is_dir);
        assert_eq!(rec.parent_frn, 5);
        assert_eq!(rec.name.unwrap().to_string_lossy(), "a.c");
        assert_eq!(rec.data_size, Some(42));
    }
}
