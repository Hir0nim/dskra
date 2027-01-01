use std::collections::HashSet;
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Instant;

use crate::scanner::{ScanProgress, ScanStats};
use crate::tree::{Node, SizeMode};

const EXT4_MAGIC: u16 = 0xEF53;
const EXT4_SUPERBLOCK_OFFSET: u64 = 1024;
const EXT4_ROOT_INO: u32 = 2;

const EXT4_INCOMPAT_64BIT: u32 = 0x0080;
const EXT4_HUGE_FILE_FL: u32 = 0x0004_0000;
const EXT4_EXTENTS_FL: u32 = 0x0008_0000;
const EXT4_EXTENT_MAGIC: u16 = 0xF30A;

const S_IFMT: u16 = 0xF000;
const S_IFDIR: u16 = 0x4000;
const S_IFREG: u16 = 0x8000;
const S_IFLNK: u16 = 0xA000;

/// Finds `(device_path, mount_point)` if `target` resides on an `ext4` mount.
pub fn find_ext4_mount(target: &Path) -> Option<(PathBuf, PathBuf)> {
    let mounts = std::fs::read_to_string("/proc/mounts").ok()?;
    let target_str = target.to_string_lossy();
    let mut best: Option<(usize, PathBuf, PathBuf)> = None;

    for line in mounts.lines() {
        let mut parts = line.split_whitespace();
        let (Some(dev), Some(mnt), Some(fstype)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        if fstype != "ext4" || !dev.starts_with('/') {
            continue;
        }
        let mnt_decoded = mnt.replace("\\040", " ").replace("\\011", "\t");
        let matches = mnt_decoded == "/"
            || target_str == mnt_decoded
            || target_str.starts_with(&format!("{mnt_decoded}/"));
        if matches {
            let len = mnt_decoded.len();
            if best.as_ref().map(|(bl, _, _)| len > *bl).unwrap_or(true) {
                best = Some((len, PathBuf::from(dev), PathBuf::from(mnt_decoded)));
            }
        }
    }

    best.map(|(_, dev, mnt)| (dev, mnt))
}

pub struct Ext4Reader {
    file: File,
    block_size: u64,
    inodes_per_group: u32,
    inode_size: u64,
    inode_tables: Vec<u64>,
    inodes_count: u32,
}

#[derive(Clone, Debug)]
struct RawInode {
    mode: u16,
    links: u16,
    flags: u32,
    disk_size: u64,
    apparent_size: u64,
    i_block: [u8; 60],
}

impl RawInode {
    fn is_dir(&self) -> bool {
        (self.mode & S_IFMT) == S_IFDIR
    }

    fn is_reg(&self) -> bool {
        (self.mode & S_IFMT) == S_IFREG
    }

    fn is_symlink(&self) -> bool {
        (self.mode & S_IFMT) == S_IFLNK
    }
}

fn le_u16(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

fn le_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn le_u64_split(lo: u32, hi: u32) -> u64 {
    (lo as u64) | ((hi as u64) << 32)
}

impl Ext4Reader {
    pub fn open(device: &Path) -> io::Result<Self> {
        let file = File::open(device)?;
        let mut sb = [0u8; 1024];
        file.read_exact_at(&mut sb, EXT4_SUPERBLOCK_OFFSET)?;

        let magic = le_u16(&sb, 0x38);
        if magic != EXT4_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("not an ext4 filesystem (magic 0x{magic:04x})"),
            ));
        }

        let inodes_count = le_u32(&sb, 0x00);
        let blocks_count_lo = le_u32(&sb, 0x04);
        let log_block_size = le_u32(&sb, 0x18);
        let blocks_per_group = le_u32(&sb, 0x20);
        let inodes_per_group = le_u32(&sb, 0x28);
        let rev_level = le_u32(&sb, 0x4C);
        let inode_size = if rev_level >= 1 {
            le_u16(&sb, 0x58) as u64
        } else {
            128
        };
        let feature_incompat = le_u32(&sb, 0x60);
        let is_64bit = (feature_incompat & EXT4_INCOMPAT_64BIT) != 0;

        let blocks_count = if is_64bit {
            let hi = le_u32(&sb, 0x150);
            le_u64_split(blocks_count_lo, hi)
        } else {
            blocks_count_lo as u64
        };

        let desc_size = if is_64bit {
            let ds = le_u16(&sb, 0xFE) as usize;
            if ds >= 64 { ds } else { 32 }
        } else {
            32
        };

        let block_size = 1024u64 << log_block_size;
        if blocks_per_group == 0 || inodes_per_group == 0 || inode_size < 128 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid ext4 superblock geometry",
            ));
        }

        let groups = ((blocks_count + blocks_per_group as u64 - 1) / blocks_per_group as u64)
            .max(1) as usize;
        let gdt_block = if block_size == 1024 { 2u64 } else { 1u64 };
        let gdt_offset = gdt_block * block_size;

        let mut gdt_buf = vec![0u8; groups * desc_size];
        file.read_exact_at(&mut gdt_buf, gdt_offset)?;

        let mut inode_tables = Vec::with_capacity(groups);
        for g in 0..groups {
            let base = g * desc_size;
            let lo = le_u32(&gdt_buf, base + 0x08);
            let hi = if desc_size >= 64 {
                le_u32(&gdt_buf, base + 0x28)
            } else {
                0
            };
            inode_tables.push(le_u64_split(lo, hi));
        }

        Ok(Self {
            file,
            block_size,
            inodes_per_group,
            inode_size,
            inode_tables,
            inodes_count,
        })
    }

    fn read_inode(&self, ino: u32) -> io::Result<RawInode> {
        if ino == 0 || ino > self.inodes_count {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("inode out of range: {ino}"),
            ));
        }
        let group = ((ino - 1) / self.inodes_per_group) as usize;
        let index = ((ino - 1) % self.inodes_per_group) as u64;
        let table_block = *self.inode_tables.get(group).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, format!("group out of range: {group}"))
        })?;

        let offset = table_block * self.block_size + index * self.inode_size;
        let mut buf = [0u8; 128];
        self.file.read_exact_at(&mut buf, offset)?;

        let mode = le_u16(&buf, 0x00);
        let size_lo = le_u32(&buf, 0x04);
        let links = le_u16(&buf, 0x1A);
        let blocks_lo = le_u32(&buf, 0x1C);
        let flags = le_u32(&buf, 0x20);
        let size_high = le_u32(&buf, 0x6C);

        let mut i_block = [0u8; 60];
        i_block.copy_from_slice(&buf[0x28..0x28 + 60]);

        let is_reg = (mode & S_IFMT) == S_IFREG;
        let apparent_size = if is_reg {
            le_u64_split(size_lo, size_high)
        } else {
            size_lo as u64
        };
        let disk_size = if (flags & EXT4_HUGE_FILE_FL) != 0 {
            (blocks_lo as u64).saturating_mul(self.block_size)
        } else {
            (blocks_lo as u64).saturating_mul(512)
        };

        Ok(RawInode {
            mode,
            links,
            flags,
            disk_size,
            apparent_size,
            i_block,
        })
    }

    fn collect_data_blocks(&self, inode: &RawInode) -> io::Result<(Vec<u64>, bool)> {
        if (inode.flags & EXT4_EXTENTS_FL) != 0 {
            let mut blocks = Vec::new();
            let mut partial = false;
            self.walk_extent_node(&inode.i_block, 0, &mut blocks, &mut partial)?;
            return Ok((blocks, partial));
        }

        // Direct + single indirect block pointers.
        let mut blocks = Vec::new();
        for i in 0..12 {
            let b = le_u32(&inode.i_block, i * 4) as u64;
            if b != 0 {
                blocks.push(b);
            }
        }
        let indirect = le_u32(&inode.i_block, 12 * 4) as u64;
        if indirect != 0 {
            let mut buf = vec![0u8; self.block_size as usize];
            self.file
                .read_exact_at(&mut buf, indirect * self.block_size)?;
            for off in (0..buf.len()).step_by(4) {
                let b = le_u32(&buf, off) as u64;
                if b != 0 {
                    blocks.push(b);
                }
            }
        }
        // shortcut: double/triple indirect directory blocks are skipped.
        let has_higher = le_u32(&inode.i_block, 13 * 4) != 0
            || le_u32(&inode.i_block, 14 * 4) != 0;
        Ok((blocks, has_higher))
    }

    fn walk_extent_node(
        &self,
        node: &[u8],
        tree_depth: u8,
        out: &mut Vec<u64>,
        partial: &mut bool,
    ) -> io::Result<()> {
        if tree_depth > 8 || node.len() < 12 {
            *partial = true;
            return Ok(());
        }
        let magic = le_u16(node, 0);
        if magic != EXT4_EXTENT_MAGIC {
            *partial = true;
            return Ok(());
        }
        let entries = le_u16(node, 2) as usize;
        let depth = le_u16(node, 6);

        if depth == 0 {
            for i in 0..entries {
                let off = 12 + i * 12;
                if off + 12 > node.len() {
                    break;
                }
                let ee_len = le_u16(node, off + 4);
                let len = (ee_len & 0x7FFF) as u64;
                let start_hi = le_u16(node, off + 6) as u32;
                let start_lo = le_u32(node, off + 8);
                let start = le_u64_split(start_lo, start_hi);
                for b in 0..len {
                    out.push(start + b);
                }
            }
        } else {
            let mut child_buf = vec![0u8; self.block_size as usize];
            for i in 0..entries {
                let off = 12 + i * 12;
                if off + 12 > node.len() {
                    break;
                }
                let leaf_lo = le_u32(node, off + 4);
                let leaf_hi = le_u16(node, off + 8) as u32;
                let child_block = le_u64_split(leaf_lo, leaf_hi);
                self.file
                    .read_exact_at(&mut child_buf, child_block * self.block_size)?;
                self.walk_extent_node(&child_buf, tree_depth + 1, out, partial)?;
            }
        }
        Ok(())
    }

    fn read_dir_entries(&self, inode: &RawInode) -> io::Result<(Vec<(u32, String)>, bool)> {
        let (blocks, partial) = self.collect_data_blocks(inode)?;
        let mut entries = Vec::new();
        let mut buf = vec![0u8; self.block_size as usize];

        for blk in blocks {
            self.file.read_exact_at(&mut buf, blk * self.block_size)?;
            let mut off = 0usize;
            while off + 8 <= buf.len() {
                let ino = le_u32(&buf, off);
                let rec_len = le_u16(&buf, off + 4) as usize;
                let name_len = buf[off + 6] as usize;
                if rec_len < 8 || off + rec_len > buf.len() {
                    break;
                }
                if ino != 0 && name_len > 0 && off + 8 + name_len <= buf.len() {
                    let name =
                        String::from_utf8_lossy(&buf[off + 8..off + 8 + name_len]).into_owned();
                    if name != "." && name != ".." {
                        entries.push((ino, name));
                    }
                }
                off += rec_len;
            }
        }
        Ok((entries, partial))
    }

    fn resolve_path(&self, rel_path: &Path) -> io::Result<u32> {
        let mut ino = EXT4_ROOT_INO;
        for comp in rel_path.components() {
            let std::path::Component::Normal(name_os) = comp else {
                continue;
            };
            let target = name_os.to_string_lossy();
            let inode = self.read_inode(ino)?;
            if !inode.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::NotADirectory,
                    format!("not a directory: {target}"),
                ));
            }
            let (entries, _) = self.read_dir_entries(&inode)?;
            let Some((next_ino, _)) = entries.into_iter().find(|(_, n)| n == target.as_ref())
            else {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("path not found in ext4 image: {target}"),
                ));
            };
            ino = next_ino;
        }
        Ok(ino)
    }

    pub fn scan_path(
        &self,
        display_name: &str,
        rel_path: &Path,
        progress: &ScanProgress,
    ) -> io::Result<(Node, ScanStats)> {
        let start = Instant::now();
        let root_ino = self.resolve_path(rel_path)?;
        let mut seen_hardlinks = HashSet::new();
        let mut visited_dirs = HashSet::new();
        let mut files = 0u64;
        let mut dirs = 0u64;
        let mut errors = 0u64;

        let mut root = self.build_node(
            root_ino,
            display_name.into(),
            &mut seen_hardlinks,
            &mut visited_dirs,
            &mut files,
            &mut dirs,
            &mut errors,
            progress,
        );
        root.sort_recursive(SizeMode::Disk);

        let stats = ScanStats {
            files,
            dirs,
            errors,
            elapsed_ms: start.elapsed().as_millis(),
            backend: "ext4-raw".to_string(),
        };
        Ok((root, stats))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_node(
        &self,
        ino: u32,
        name: Box<str>,
        seen_hardlinks: &mut HashSet<u32>,
        visited_dirs: &mut HashSet<u32>,
        files: &mut u64,
        dirs: &mut u64,
        errors: &mut u64,
        progress: &ScanProgress,
    ) -> Node {
        let inode = match self.read_inode(ino) {
            Ok(i) => i,
            Err(_) => {
                *errors += 1;
                progress.errors.fetch_add(1, Ordering::Relaxed);
                return Node {
                    name,
                    is_dir: false,
                    disk_size: 0,
                    apparent_size: 0,
                    items: 0,
                    children: Vec::new(),
                    has_error: true,
                };
            }
        };

        progress.entries.fetch_add(1, Ordering::Relaxed);

        if inode.is_dir() {
            // Prevent infinite recursion on corrupted ext4 images with directory loops.
            if !visited_dirs.insert(ino) {
                *errors += 1;
                progress.errors.fetch_add(1, Ordering::Relaxed);
                return Node {
                    name,
                    is_dir: true,
                    disk_size: 0,
                    apparent_size: 0,
                    items: 0,
                    children: Vec::new(),
                    has_error: true,
                };
            }
            *dirs += 1;
            let (entries, partial) = match self.read_dir_entries(&inode) {
                Ok(res) => res,
                Err(_) => {
                    *errors += 1;
                    progress.errors.fetch_add(1, Ordering::Relaxed);
                    return Node {
                        name,
                        is_dir: true,
                        disk_size: inode.disk_size,
                        apparent_size: inode.apparent_size,
                        items: 0,
                        children: Vec::new(),
                        has_error: true,
                    };
                }
            };

            let mut disk_size = inode.disk_size;
            let mut apparent_size = inode.apparent_size;
            let mut items = 0u64;
            let mut has_error = partial;
            let mut children = Vec::with_capacity(entries.len());

            for (child_ino, child_name) in entries {
                let child = self.build_node(
                    child_ino,
                    child_name.into_boxed_str(),
                    seen_hardlinks,
                    visited_dirs,
                    files,
                    dirs,
                    errors,
                    progress,
                );
                disk_size = disk_size.saturating_add(child.disk_size);
                apparent_size = apparent_size.saturating_add(child.apparent_size);
                items = items.saturating_add(child.items).saturating_add(1);
                if child.has_error {
                    has_error = true;
                }
                children.push(child);
            }

            return Node {
                name,
                is_dir: true,
                disk_size,
                apparent_size,
                items,
                children,
                has_error,
            };
        }

        *files += 1;
        let is_duplicate = if !inode.is_symlink() && inode.links > 1 {
            !seen_hardlinks.insert(ino)
        } else {
            false
        };
        let (disk_size, apparent_size) = if is_duplicate {
            (0, 0)
        } else {
            (inode.disk_size, inode.apparent_size)
        };

        let _ = inode.is_reg();
        Node {
            name,
            is_dir: false,
            disk_size,
            apparent_size,
            items: 1,
            children: Vec::new(),
            has_error: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::io::Write;
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn reads_real_ext4_image_with_nested_dirs_and_hardlinks() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("dskra_ext4_test_{nanos}"));
        let src = tmp.join("root");
        let sub = src.join("sub");
        let img = tmp.join("fs.img");
        fs::create_dir_all(&sub).unwrap();

        let file_a = src.join("alpha.bin");
        let file_b = src.join("alpha_link.bin");
        File::create(&file_a)
            .unwrap()
            .write_all(&vec![7u8; 8192])
            .unwrap();
        fs::hard_link(&file_a, &file_b).unwrap();
        File::create(sub.join("beta.bin"))
            .unwrap()
            .write_all(&vec![9u8; 4096])
            .unwrap();

        // Create a small 8 MiB ext4 image populated from `src`.
        let status = Command::new("mke2fs")
            .args([
                "-q",
                "-t",
                "ext4",
                "-d",
                src.to_str().unwrap(),
                img.to_str().unwrap(),
                "8M",
            ])
            .status()
            .expect("mke2fs should be installed for ext4 test");
        assert!(status.success());

        let reader = Ext4Reader::open(&img).unwrap();
        let progress = ScanProgress::default();
        let (node, stats) = reader.scan_path("root", Path::new(""), &progress).unwrap();

        let _ = fs::remove_dir_all(&tmp);

        assert_eq!(stats.backend, "ext4-raw");
        assert!(stats.files >= 3);
        let alpha = node
            .children
            .iter()
            .find(|c| &*c.name == "alpha.bin")
            .unwrap();
        let link = node
            .children
            .iter()
            .find(|c| &*c.name == "alpha_link.bin")
            .unwrap();
        assert_eq!(alpha.apparent_size + link.apparent_size, 8192);

        let sub_node = node.children.iter().find(|c| &*c.name == "sub").unwrap();
        assert_eq!(sub_node.children[0].apparent_size, 4096);
    }
}
