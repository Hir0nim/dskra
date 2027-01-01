use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::ext4::{find_ext4_mount, Ext4Reader};
use crate::tree::{Node, SizeMode};

const VIRTUAL_FS_ROOTS: &[&str] = &["/proc", "/sys", "/dev", "/run"];

#[derive(Clone, Debug)]
pub struct ScanOptions {
    pub one_fs: bool,
    pub skip_virtual: bool,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            one_fs: true,
            skip_virtual: true,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ScanStats {
    pub files: u64,
    pub dirs: u64,
    pub errors: u64,
    pub elapsed_ms: u128,
    pub backend: String,
}

#[derive(Clone, Debug)]
pub struct ScanProgress {
    pub entries: Arc<AtomicU64>,
    pub errors: Arc<AtomicU64>,
}

impl Default for ScanProgress {
    fn default() -> Self {
        Self {
            entries: Arc::new(AtomicU64::new(0)),
            errors: Arc::new(AtomicU64::new(0)),
        }
    }
}

/// Hybrid scanner interface.
/// New backends (e.g. direct ext4 block-device reader when running as root)
/// implement this trait and plug into `select_scanner`.
pub trait Scanner: Send + Sync {
    fn name(&self) -> &'static str;
    fn scan(
        &self,
        root: &Path,
        opts: &ScanOptions,
        progress: &ScanProgress,
    ) -> io::Result<(Node, ScanStats)>;
}

pub struct ParallelFsScanner;

/// Direct ext4 block-device metadata reader (auto-selected on ext4 mounts when readable).
pub struct Ext4RawScanner;

impl Scanner for Ext4RawScanner {
    fn name(&self) -> &'static str {
        "ext4-raw"
    }

    fn scan(
        &self,
        root: &Path,
        _opts: &ScanOptions,
        progress: &ScanProgress,
    ) -> io::Result<(Node, ScanStats)> {
        let Some((device, mount_point)) = find_ext4_mount(root) else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "path is not on an ext4 mount",
            ));
        };
        let rel = root.strip_prefix(&mount_point).unwrap_or(Path::new(""));
        let reader = Ext4Reader::open(&device)?;
        let label = display_name(root);
        reader.scan_path(&label, rel, progress)
    }
}

pub fn select_scanner(root: &Path, opts: &ScanOptions) -> Box<dyn Scanner> {
    if opts.one_fs && find_ext4_mount(root).is_some() {
        if let Some((dev, _)) = find_ext4_mount(root) {
            if fs::File::open(&dev).is_ok() {
                return Box::new(Ext4RawScanner);
            }
        }
    }
    Box::new(ParallelFsScanner)
}

struct SharedState {
    root_dev: u64,
    opts: ScanOptions,
    seen_hardlinks: Mutex<HashSet<(u64, u64)>>,
    files: AtomicU64,
    dirs: AtomicU64,
    errors: AtomicU64,
    progress: ScanProgress,
}

impl Scanner for ParallelFsScanner {
    fn name(&self) -> &'static str {
        "parallel-fs"
    }

    fn scan(
        &self,
        root: &Path,
        opts: &ScanOptions,
        progress: &ScanProgress,
    ) -> io::Result<(Node, ScanStats)> {
        let start = Instant::now();
        let meta = fs::symlink_metadata(root)?;
        let shared = SharedState {
            root_dev: meta.dev(),
            opts: opts.clone(),
            seen_hardlinks: Mutex::new(HashSet::new()),
            files: AtomicU64::new(0),
            dirs: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            progress: progress.clone(),
        };

        let node = scan_dir(root, &meta, 0, &shared);

        let stats = ScanStats {
            files: shared.files.load(Ordering::Relaxed),
            dirs: shared.dirs.load(Ordering::Relaxed),
            errors: shared.errors.load(Ordering::Relaxed),
            elapsed_ms: start.elapsed().as_millis(),
            backend: self.name().to_string(),
        };
        Ok((node, stats))
    }
}

fn is_virtual_path(path: &Path) -> bool {
    VIRTUAL_FS_ROOTS.iter().any(|prefix| path.starts_with(prefix))
}

fn display_name(path: &Path) -> Box<str> {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned().into_boxed_str())
        .unwrap_or_else(|| path.to_string_lossy().into_owned().into_boxed_str())
}

fn scan_dir(path: &Path, meta: &fs::Metadata, depth: u16, shared: &SharedState) -> Node {
    let dir_disk = meta.blocks().saturating_mul(512);
    let dir_apparent = meta.size();

    let entries = match fs::read_dir(path) {
        Ok(rd) => rd,
        Err(_) => {
            shared.dirs.fetch_add(1, Ordering::Relaxed);
            shared.errors.fetch_add(1, Ordering::Relaxed);
            shared.progress.entries.fetch_add(1, Ordering::Relaxed);
            shared.progress.errors.fetch_add(1, Ordering::Relaxed);
            return Node {
                name: display_name(path),
                is_dir: true,
                disk_size: dir_disk,
                apparent_size: dir_apparent,
                items: 0,
                children: Vec::new(),
                has_error: true,
            };
        }
    };

    let mut subdirs: Vec<(std::path::PathBuf, fs::Metadata)> = Vec::new();
    let mut children: Vec<Node> = Vec::new();
    let mut disk_size = dir_disk;
    let mut apparent_size = dir_apparent;
    let mut items: u64 = 0;
    let mut local_files: u64 = 0;
    let mut local_errors: u64 = 0;
    let mut has_error = false;
    let check_virtual = shared.opts.skip_virtual && path.starts_with("/");

    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => {
                local_errors += 1;
                has_error = true;
                continue;
            }
        };

        let child_path = entry.path();
        if check_virtual && is_virtual_path(&child_path) {
            continue;
        }

        let child_meta = match fs::symlink_metadata(&child_path) {
            Ok(m) => m,
            Err(_) => {
                local_errors += 1;
                has_error = true;
                continue;
            }
        };

        if shared.opts.one_fs && child_meta.dev() != shared.root_dev {
            continue;
        }

        let file_type = child_meta.file_type();
        if file_type.is_dir() {
            subdirs.push((child_path, child_meta));
            continue;
        }

        // Deduplicate hardlinks only when nlink > 1 to avoid locking on normal files.
        let is_duplicate = if !file_type.is_symlink() && child_meta.nlink() > 1 {
            let key = (child_meta.dev(), child_meta.ino());
            let mut seen = shared.seen_hardlinks.lock().unwrap();
            !seen.insert(key)
        } else {
            false
        };

        local_files += 1;

        let (c_disk, c_apparent) = if is_duplicate {
            (0, 0)
        } else {
            (child_meta.blocks().saturating_mul(512), child_meta.size())
        };

        disk_size = disk_size.saturating_add(c_disk);
        apparent_size = apparent_size.saturating_add(c_apparent);
        items = items.saturating_add(1);

        children.push(Node {
            name: entry.file_name().to_string_lossy().into_owned().into_boxed_str(),
            is_dir: false,
            disk_size: c_disk,
            apparent_size: c_apparent,
            items: 1,
            children: Vec::new(),
            has_error: false,
        });
    }

    // Flush directory counters once to avoid atomic cache-line bouncing across threads.
    shared.dirs.fetch_add(1, Ordering::Relaxed);
    if local_files > 0 {
        shared.files.fetch_add(local_files, Ordering::Relaxed);
    }
    if local_errors > 0 {
        shared.errors.fetch_add(local_errors, Ordering::Relaxed);
        shared.progress.errors.fetch_add(local_errors, Ordering::Relaxed);
    }
    shared
        .progress
        .entries
        .fetch_add(local_files + 1, Ordering::Relaxed);

    // Parallelize upper-level subdirectories with rayon; avoid task overhead deep in leaf trees.
    let dir_children: Vec<Node> = if subdirs.len() > 1 && depth < 6 {
        let mut results: Vec<Option<Node>> = vec![None; subdirs.len()];
        rayon::scope(|s| {
            for (slot, (sub_path, sub_meta)) in results.iter_mut().zip(subdirs.iter()) {
                s.spawn(move |_| {
                    *slot = Some(scan_dir(sub_path, sub_meta, depth + 1, shared));
                });
            }
        });
        results.into_iter().flatten().collect()
    } else {
        subdirs
            .iter()
            .map(|(sub_path, sub_meta)| scan_dir(sub_path, sub_meta, depth + 1, shared))
            .collect()
    };

    for dir_node in dir_children {
        disk_size = disk_size.saturating_add(dir_node.disk_size);
        apparent_size = apparent_size.saturating_add(dir_node.apparent_size);
        items = items.saturating_add(dir_node.items).saturating_add(1);
        if dir_node.has_error {
            has_error = true;
        }
        children.push(dir_node);
    }

    let mut node = Node {
        name: display_name(path),
        is_dir: true,
        disk_size,
        apparent_size,
        items,
        children,
        has_error,
    };
    node.sort_by_size(SizeMode::Disk);
    node
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(tag: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("dskra_test_{tag}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn scans_tree_and_deduplicates_hardlinks() {
        let root = make_temp_dir("hardlinks");
        let file_a = root.join("a.bin");
        let file_b = root.join("b.bin");
        let sub = root.join("sub");
        fs::create_dir_all(&sub).unwrap();

        let data = vec![42u8; 4096];
        File::create(&file_a).unwrap().write_all(&data).unwrap();
        fs::hard_link(&file_a, &file_b).unwrap();
        File::create(sub.join("c.bin"))
            .unwrap()
            .write_all(&vec![1u8; 1024])
            .unwrap();

        let scanner = select_scanner(&root, &ScanOptions::default());
        let progress = ScanProgress::default();
        let (node, stats) = scanner
            .scan(&root, &ScanOptions::default(), &progress)
            .unwrap();

        let _ = fs::remove_dir_all(&root);

        assert_eq!(stats.files, 3);
        assert_eq!(stats.dirs, 2);
        // Hardlink pair counted once: one has 4096 apparent, the other has 0.
        let a_size = node
            .children
            .iter()
            .find(|c| &*c.name == "a.bin")
            .unwrap()
            .apparent_size;
        let b_size = node
            .children
            .iter()
            .find(|c| &*c.name == "b.bin")
            .unwrap()
            .apparent_size;
        assert_eq!(a_size + b_size, 4096);
    }

    #[test]
    fn detects_virtual_fs_paths() {
        assert!(is_virtual_path(Path::new("/proc")));
        assert!(is_virtual_path(Path::new("/proc/1/status")));
        assert!(is_virtual_path(Path::new("/sys/class")));
        assert!(is_virtual_path(Path::new("/dev")));
        assert!(!is_virtual_path(Path::new("/home/user/proc")));
    }
}
