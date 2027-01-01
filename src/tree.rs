use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::scanner::ScanStats;

const SNAPSHOT_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub version: u32,
    pub root_path: PathBuf,
    pub stats: ScanStats,
    pub root: Node,
}

impl Snapshot {
    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        let json = serde_json::to_vec(self)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        fs::write(path, json)
    }

    pub fn load_from(path: &Path) -> io::Result<Self> {
        let data = fs::read(path)?;
        let snap: Self = serde_json::from_slice(&data)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        if snap.version != SNAPSHOT_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported snapshot version: {}", snap.version),
            ));
        }
        Ok(snap)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SizeMode {
    Disk,
    Apparent,
}

impl SizeMode {
    pub fn toggle(self) -> Self {
        match self {
            SizeMode::Disk => SizeMode::Apparent,
            SizeMode::Apparent => SizeMode::Disk,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SizeMode::Disk => "disk",
            SizeMode::Apparent => "apparent",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortMode {
    Size,
    Name,
    Items,
}

impl SortMode {
    pub fn next(self) -> Self {
        match self {
            SortMode::Size => SortMode::Name,
            SortMode::Name => SortMode::Items,
            SortMode::Items => SortMode::Size,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SortMode::Size => "size",
            SortMode::Name => "name",
            SortMode::Items => "items",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Node {
    pub name: Box<str>,
    pub is_dir: bool,
    pub disk_size: u64,
    pub apparent_size: u64,
    pub items: u64,
    pub children: Vec<Node>,
    pub has_error: bool,
}

impl Node {
    pub fn size(&self, mode: SizeMode) -> u64 {
        match mode {
            SizeMode::Disk => self.disk_size,
            SizeMode::Apparent => self.apparent_size,
        }
    }

    pub fn sort_by(&mut self, sort: SortMode, size_mode: SizeMode) {
        self.children.sort_unstable_by(|a, b| match sort {
            SortMode::Size => b
                .size(size_mode)
                .cmp(&a.size(size_mode))
                .then_with(|| a.name.cmp(&b.name)),
            SortMode::Name => a
                .name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.name.cmp(&b.name)),
            SortMode::Items => b
                .items
                .cmp(&a.items)
                .then_with(|| b.size(size_mode).cmp(&a.size(size_mode))),
        });
    }

    pub fn sort_recursive_by(&mut self, sort: SortMode, size_mode: SizeMode) {
        self.sort_by(sort, size_mode);
        for child in &mut self.children {
            if child.is_dir {
                child.sort_recursive_by(sort, size_mode);
            }
        }
    }

    pub fn sort_by_size(&mut self, mode: SizeMode) {
        self.sort_by(SortMode::Size, mode);
    }

    pub fn sort_recursive(&mut self, mode: SizeMode) {
        self.sort_recursive_by(SortMode::Size, mode);
    }
}

pub fn fmt_bytes(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut val = bytes as f64;
    let mut idx = 0;
    while val >= 1024.0 && idx + 1 < UNITS.len() {
        val /= 1024.0;
        idx += 1;
    }
    if val >= 100.0 {
        format!("{val:.0} {}", UNITS[idx])
    } else {
        format!("{val:.1} {}", UNITS[idx])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_roundtrips_via_json() {
        let root = Node {
            name: "root".into(),
            is_dir: true,
            disk_size: 4096,
            apparent_size: 1234,
            items: 1,
            has_error: false,
            children: vec![Node {
                name: "file.txt".into(),
                is_dir: false,
                disk_size: 4096,
                apparent_size: 1234,
                items: 1,
                has_error: false,
                children: vec![],
            }],
        };
        let snap = Snapshot {
            version: SNAPSHOT_VERSION,
            root_path: PathBuf::from("/tmp/example"),
            stats: ScanStats {
                files: 1,
                dirs: 1,
                errors: 0,
                elapsed_ms: 42,
                backend: "parallel-fs".to_string(),
            },
            root,
        };
        let tmp = std::env::temp_dir().join("dskra_snap_test.json");
        snap.save_to(&tmp).unwrap();
        let loaded = Snapshot::load_from(&tmp).unwrap();
        let _ = fs::remove_file(&tmp);

        assert_eq!(loaded.root_path, snap.root_path);
        assert_eq!(loaded.stats.backend, "parallel-fs");
        assert_eq!(loaded.root.children.len(), 1);
        assert_eq!(&*loaded.root.children[0].name, "file.txt");
    }

    #[test]
    fn formats_bytes_human_readable() {
        assert_eq!(fmt_bytes(0), "0 B");
        assert_eq!(fmt_bytes(512), "512 B");
        assert_eq!(fmt_bytes(1024), "1.0 KiB");
        assert_eq!(fmt_bytes(1536), "1.5 KiB");
        assert_eq!(fmt_bytes(1024 * 1024 * 128), "128 MiB");
    }

    #[test]
    fn sorts_children_descending_by_selected_mode() {
        let mut root = Node {
            name: "root".into(),
            is_dir: true,
            disk_size: 300,
            apparent_size: 300,
            items: 2,
            has_error: false,
            children: vec![
                Node {
                    name: "small_disk".into(),
                    is_dir: false,
                    disk_size: 100,
                    apparent_size: 500,
                    items: 1,
                    has_error: false,
                    children: vec![],
                },
                Node {
                    name: "big_disk".into(),
                    is_dir: false,
                    disk_size: 200,
                    apparent_size: 100,
                    items: 1,
                    has_error: false,
                    children: vec![],
                },
            ],
        };

        root.sort_by_size(SizeMode::Disk);
        assert_eq!(&*root.children[0].name, "big_disk");

        root.sort_by_size(SizeMode::Apparent);
        assert_eq!(&*root.children[0].name, "small_disk");
    }
}
