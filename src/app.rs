use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use std::time::{SystemTime, UNIX_EPOCH};

use crate::scanner::{ScanOptions, ScanStats};
use crate::tree::{Node, SizeMode, Snapshot, SortMode};

use ratatui::layout::Rect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewMode {
    List,
    Treemap,
    Roots,
    TopFiles,
    Extensions,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtStat {
    pub ext: String,
    pub count: u64,
    pub total_size: u64,
}

#[derive(Clone, Debug)]
pub struct RootRow {
    /// Index path from `root` to the node (or parent directory when `is_grouped` is true).
    pub nav_path: Vec<usize>,
    pub rect: Rect,
    /// Terminal cells sampled along the incoming Braille root curve for easy hover/click.
    pub curve_cells: Vec<(u16, u16)>,
    pub is_dir: bool,
    pub is_grouped: bool,
    pub label: String,
    pub size: u64,
}

use crate::treemap::TreemapTile;

const MAX_SEARCH_RESULTS: usize = 500;
const MAX_TOP_FILES: usize = 200;
const MAX_PREVIEW_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    /// Indices from `root` down to the matched node's parent directory.
    pub parent_nav: Vec<usize>,
    /// Index of the matched node inside its parent's `children`.
    pub child_index: usize,
    pub rel_path: String,
    pub is_dir: bool,
    pub disk_size: u64,
    pub apparent_size: u64,
}

impl SearchHit {
    pub fn size(&self, mode: SizeMode) -> u64 {
        match mode {
            SizeMode::Disk => self.disk_size,
            SizeMode::Apparent => self.apparent_size,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Modal {
    None,
    Help,
    ConfirmDelete {
        parent_nav: Vec<usize>,
        index: usize,
        name: String,
        path: PathBuf,
        is_dir: bool,
    },
    Preview {
        title: String,
        lines: Vec<String>,
        scroll: usize,
        is_binary: bool,
        truncated: bool,
        file_size: u64,
    },
}

pub struct App {
    pub root_path: PathBuf,
    pub root: Node,
    pub stats: ScanStats,
    pub scan_opts: ScanOptions,
    /// Indices into `children` from `root` to the currently viewed directory.
    pub nav_stack: Vec<usize>,
    pub selected: usize,
    pub scroll: usize,
    pub view_mode: ViewMode,
    pub last_visual_view: ViewMode,
    pub return_to_view: Option<(ViewMode, Vec<usize>)>,
    pub size_mode: SizeMode,
    pub sort_mode: SortMode,
    pub search_query: String,
    pub search_cursor: usize,
    pub searching: bool,
    pub search_results: Vec<SearchHit>,
    pub search_total_matches: usize,
    pub top_files: Vec<SearchHit>,
    pub top_files_total: usize,
    pub prev_view_before_top: ViewMode,
    pub ext_stats: Vec<ExtStat>,
    pub prev_view_before_ext: ViewMode,
    pub modal: Modal,
    pub status: Option<String>,
    pub should_quit: bool,
    pub open_shell_dir: Option<PathBuf>,
    pub rescan_requested: bool,
    pub go_up_root: Option<PathBuf>,
    pub is_root: bool,
    pub is_snapshot: bool,
    pub home_dir: Option<PathBuf>,
    /// Last rendered treemap tile rects for mouse hover/click hit-testing.
    pub last_treemap_tiles: Vec<TreemapTile>,
    /// Last rendered root-tree rows for mouse hover/click hit-testing.
    pub last_root_rows: Vec<RootRow>,
    pub root_hover: Option<usize>,
    pub root_scroll: usize,
}

impl App {
    pub fn new(root_path: PathBuf, root: Node, stats: ScanStats, scan_opts: ScanOptions) -> Self {
        Self {
            root_path,
            root,
            stats,
            scan_opts,
            nav_stack: Vec::new(),
            selected: 0,
            scroll: 0,
            view_mode: ViewMode::List,
            last_visual_view: ViewMode::Roots,
            return_to_view: None,
            size_mode: SizeMode::Disk,
            sort_mode: SortMode::Size,
            search_query: String::new(),
            search_cursor: 0,
            searching: false,
            search_results: Vec::new(),
            search_total_matches: 0,
            top_files: Vec::new(),
            top_files_total: 0,
            prev_view_before_top: ViewMode::List,
            ext_stats: Vec::new(),
            prev_view_before_ext: ViewMode::List,
            modal: Modal::None,
            status: None,
            should_quit: false,
            open_shell_dir: None,
            rescan_requested: false,
            go_up_root: None,
            is_root: is_running_as_root(),
            is_snapshot: false,
            home_dir: std::env::var_os("HOME").map(PathBuf::from),
            last_treemap_tiles: Vec::new(),
            last_root_rows: Vec::new(),
            root_hover: None,
            root_scroll: 0,
        }
    }

    pub fn apply_root_change(
        &mut self,
        new_root_path: PathBuf,
        mut root: Node,
        stats: ScanStats,
        focus_child_name: Option<String>,
    ) {
        root.sort_recursive(self.size_mode);
        let backend = stats.backend.clone();
        let secs = stats.elapsed_ms as f64 / 1000.0;
        self.root_path = new_root_path;
        self.root = root;
        self.stats = stats;
        self.nav_stack.clear();
        self.search_cancel();
        self.selected = focus_child_name
            .as_deref()
            .and_then(|name| self.root.children.iter().position(|c| &*c.name == name))
            .unwrap_or(0);
        self.scroll = 0;
        self.status = Some(format!(
            "Opened {} [{backend}] in {secs:.2}s",
            self.root_path.display()
        ));
    }

    pub fn apply_rescan(&mut self, mut root: Node, stats: ScanStats) {
        root.sort_recursive(self.size_mode);
        let backend = stats.backend.clone();
        let secs = stats.elapsed_ms as f64 / 1000.0;
        self.root = root;
        self.stats = stats;
        self.nav_stack.clear();
        self.search_cancel();
        self.selected = 0;
        self.scroll = 0;
        self.status = Some(format!("Rescanned [{backend}] in {secs:.2}s"));
    }

    pub fn save_snapshot(&mut self) {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let filename = format!("dskra-snapshot-{ts}.json");
        let path = PathBuf::from(&filename);
        let snap = Snapshot {
            version: 1,
            root_path: self.root_path.clone(),
            stats: self.stats.clone(),
            root: self.root.clone(),
        };
        match snap.save_to(&path) {
            Ok(()) => self.status = Some(format!("Saved snapshot: {filename}")),
            Err(err) => self.status = Some(format!("Save failed: {err}")),
        }
    }

    pub fn current_dir(&self) -> &Node {
        let mut cur = &self.root;
        for &idx in &self.nav_stack {
            cur = &cur.children[idx];
        }
        cur
    }

    fn node_path(&self, nav: &[usize]) -> PathBuf {
        let mut path = self.root_path.clone();
        let mut cur = &self.root;
        for &idx in nav {
            let child = &cur.children[idx];
            path.push(&*child.name);
            cur = child;
        }
        path
    }

    pub fn current_path(&self) -> PathBuf {
        self.node_path(&self.nav_stack)
    }

    pub fn is_search_active(&self) -> bool {
        !self.search_query.is_empty()
    }

    fn run_global_search(&mut self) {
        self.search_results.clear();
        self.search_total_matches = 0;
        let raw_query = self.search_query.trim().trim_end_matches('/');
        if raw_query.is_empty() {
            return;
        }

        let filter = parse_search_query(raw_query);
        let needle_ascii = filter.text.is_ascii();
        let mut full_path = self.root_path.to_string_lossy().into_owned();
        if !full_path.ends_with('/') {
            full_path.push('/');
        }
        let rel_start = full_path.len();
        let mode = self.size_mode;
        let mut nav_buf = Vec::new();
        let mut all_hits = Vec::new();
        collect_matches(
            &self.root,
            &mut full_path,
            rel_start,
            &mut nav_buf,
            &filter,
            needle_ascii,
            mode,
            &mut all_hits,
        );

        self.search_total_matches = all_hits.len();
        let cmp_hits = |a: &SearchHit, b: &SearchHit| {
            b.size(mode)
                .cmp(&a.size(mode))
                .then_with(|| a.rel_path.cmp(&b.rel_path))
        };
        if all_hits.len() > MAX_SEARCH_RESULTS {
            all_hits.select_nth_unstable_by(MAX_SEARCH_RESULTS, cmp_hits);
            all_hits.truncate(MAX_SEARCH_RESULTS);
        }
        all_hits.sort_unstable_by(cmp_hits);
        self.search_results = all_hits;
    }

    pub fn start_search(&mut self) {
        self.searching = true;
        self.search_cursor = self.search_query.chars().count();
        self.status = None;
    }

    fn byte_index_at_char(s: &str, char_idx: usize) -> usize {
        s.char_indices()
            .nth(char_idx)
            .map(|(i, _)| i)
            .unwrap_or(s.len())
    }

    pub fn search_push(&mut self, c: char) {
        let byte_idx = Self::byte_index_at_char(&self.search_query, self.search_cursor);
        self.search_query.insert(byte_idx, c);
        self.search_cursor += 1;
        self.selected = 0;
        self.scroll = 0;
        self.run_global_search();
    }

    pub fn search_insert_str(&mut self, text: &str) {
        let clean: String = text.chars().filter(|c| *c != '\n' && *c != '\r').collect();
        if clean.is_empty() {
            return;
        }
        let byte_idx = Self::byte_index_at_char(&self.search_query, self.search_cursor);
        self.search_query.insert_str(byte_idx, &clean);
        self.search_cursor += clean.chars().count();
        self.selected = 0;
        self.scroll = 0;
        self.run_global_search();
    }

    pub fn search_pop(&mut self) {
        if self.search_cursor == 0 {
            return;
        }
        let end = Self::byte_index_at_char(&self.search_query, self.search_cursor);
        let start = Self::byte_index_at_char(&self.search_query, self.search_cursor - 1);
        self.search_query.drain(start..end);
        self.search_cursor -= 1;
        self.selected = 0;
        self.scroll = 0;
        self.run_global_search();
    }

    pub fn search_delete(&mut self) {
        let char_len = self.search_query.chars().count();
        if self.search_cursor >= char_len {
            return;
        }
        let start = Self::byte_index_at_char(&self.search_query, self.search_cursor);
        let end = Self::byte_index_at_char(&self.search_query, self.search_cursor + 1);
        self.search_query.drain(start..end);
        self.selected = 0;
        self.scroll = 0;
        self.run_global_search();
    }

    pub fn search_cursor_left(&mut self) {
        if self.search_cursor > 0 {
            self.search_cursor -= 1;
        }
    }

    pub fn search_cursor_right(&mut self) {
        let len = self.search_query.chars().count();
        if self.search_cursor < len {
            self.search_cursor += 1;
        }
    }

    pub fn search_cursor_home(&mut self) {
        self.search_cursor = 0;
    }

    pub fn search_cursor_end(&mut self) {
        self.search_cursor = self.search_query.chars().count();
    }

    pub fn search_confirm(&mut self) {
        self.searching = false;
    }

    pub fn search_cancel(&mut self) {
        self.searching = false;
        self.search_query.clear();
        self.search_cursor = 0;
        self.search_results.clear();
        self.search_total_matches = 0;
        self.selected = 0;
        self.scroll = 0;
    }

    pub fn refresh_top_files(&mut self) {
        let mut parent_nav = self.nav_stack.clone();
        let mut rel_buf = self
            .current_path()
            .strip_prefix(&self.root_path)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let dir = self.current_dir();
        let mut hits = Vec::new();
        collect_top_files(dir, &mut rel_buf, &mut parent_nav, &mut hits);

        self.top_files_total = hits.len();
        let mode = self.size_mode;
        let cmp_hits = |a: &SearchHit, b: &SearchHit| {
            b.size(mode)
                .cmp(&a.size(mode))
                .then_with(|| a.rel_path.cmp(&b.rel_path))
        };
        if hits.len() > MAX_TOP_FILES {
            hits.select_nth_unstable_by(MAX_TOP_FILES, cmp_hits);
            hits.truncate(MAX_TOP_FILES);
        }
        hits.sort_unstable_by(cmp_hits);
        self.top_files = hits;
    }

    pub fn toggle_top_files(&mut self) {
        if self.view_mode == ViewMode::TopFiles {
            self.view_mode = self.prev_view_before_top;
            self.selected = 0;
            self.scroll = 0;
            self.status = None;
            return;
        }
        self.prev_view_before_top = self.view_mode;
        self.search_cancel();
        self.refresh_top_files();
        self.view_mode = ViewMode::TopFiles;
        self.selected = 0;
        self.scroll = 0;
        self.root_hover = None;
        self.root_scroll = 0;
        self.status = None;
    }

    pub fn refresh_extensions(&mut self) {
        let mut map: HashMap<String, (u64, u64)> = HashMap::new();
        collect_extensions(self.current_dir(), self.size_mode, &mut map);
        let mut stats: Vec<ExtStat> = map
            .into_iter()
            .map(|(ext, (count, total_size))| ExtStat {
                ext,
                count,
                total_size,
            })
            .collect();
        stats.sort_unstable_by(|a, b| {
            b.total_size
                .cmp(&a.total_size)
                .then_with(|| a.ext.cmp(&b.ext))
        });
        self.ext_stats = stats;
    }

    pub fn toggle_extensions(&mut self) {
        if self.view_mode == ViewMode::Extensions {
            self.view_mode = self.prev_view_before_ext;
            self.selected = 0;
            self.scroll = 0;
            self.status = None;
            return;
        }
        self.prev_view_before_ext = self.view_mode;
        self.search_cancel();
        self.refresh_extensions();
        self.view_mode = ViewMode::Extensions;
        self.selected = 0;
        self.scroll = 0;
        self.root_hover = None;
        self.root_scroll = 0;
        self.status = None;
    }

    pub fn cycle_sort_mode(&mut self) {
        self.sort_mode = self.sort_mode.next();
        self.root.sort_recursive_by(self.sort_mode, self.size_mode);
        self.selected = 0;
        self.scroll = 0;
        self.status = Some(format!("Sort: {}", self.sort_mode.label()));
    }

    fn active_hits(&self) -> Option<&[SearchHit]> {
        if self.view_mode == ViewMode::TopFiles {
            Some(&self.top_files)
        } else if self.is_search_active() {
            Some(&self.search_results)
        } else {
            None
        }
    }

    pub fn jump_to_search_location(&mut self) {
        let Some(hit) = self.active_hits().and_then(|h| h.get(self.selected)).cloned() else {
            return;
        };
        if self.view_mode == ViewMode::TopFiles {
            self.view_mode = ViewMode::List;
        }
        self.search_cancel();
        self.nav_stack = hit.parent_nav;
        self.selected = hit.child_index;
        self.scroll = 0;
        self.status = Some(format!("Located: {}", hit.rel_path));
    }

    fn list_len(&self) -> usize {
        if self.view_mode == ViewMode::Extensions {
            self.ext_stats.len()
        } else if let Some(hits) = self.active_hits() {
            hits.len()
        } else {
            self.current_dir().children.len()
        }
    }

    pub fn selected_path(&self) -> Option<PathBuf> {
        if let Some(hits) = self.active_hits() {
            let hit = hits.get(self.selected)?;
            let mut p = self.root_path.clone();
            p.push(&hit.rel_path);
            return Some(p);
        }
        let child = self.current_dir().children.get(self.selected)?;
        let mut p = self.current_path();
        p.push(&*child.name);
        Some(p)
    }

    pub fn move_up(&mut self) {
        if self.view_mode == ViewMode::Roots {
            if let Some(i) = self.root_hover {
                if i > 0 {
                    self.root_hover = Some(i - 1);
                } else {
                    self.root_scroll = self.root_scroll.saturating_sub(1);
                }
            } else {
                self.root_hover = Some(0);
            }
            return;
        }
        if self.selected > 0 {
            self.selected -= 1;
        }
    }

    pub fn move_down(&mut self) {
        if self.view_mode == ViewMode::Roots {
            let len = self.last_root_rows.len();
            if len > 0 {
                self.root_hover = Some(match self.root_hover {
                    Some(i) if i + 1 < len => i + 1,
                    Some(i) => {
                        self.root_scroll = self.root_scroll.saturating_add(1);
                        i
                    }
                    None => 0,
                });
            }
            return;
        }
        let len = self.list_len();
        if len > 0 && self.selected + 1 < len {
            self.selected += 1;
        }
    }

    pub fn open_preview(&mut self, path: PathBuf) {
        let title = path.to_string_lossy().into_owned();
        let meta = match fs::metadata(&path) {
            Ok(m) => m,
            Err(err) => {
                self.status = Some(format!("Cannot open '{title}': {err}"));
                return;
            }
        };
        if !meta.file_type().is_file() {
            self.status = Some("Preview disabled: not a regular file (FIFO/socket/device)".into());
            return;
        }
        let file_size = meta.len();
        let file = match File::open(&path) {
            Ok(f) => f,
            Err(err) => {
                self.status = Some(format!("Cannot open '{title}': {err}"));
                return;
            }
        };

        let read_limit = MAX_PREVIEW_BYTES.min(file_size) as usize;
        let mut buf = Vec::with_capacity(read_limit.min(64 * 1024));
        if let Err(err) = file.take(MAX_PREVIEW_BYTES).read_to_end(&mut buf) {
            self.status = Some(format!("Read error '{title}': {err}"));
            return;
        }
        let truncated = file_size > MAX_PREVIEW_BYTES;
        let probe_len = buf.len().min(8192);
        let is_binary = buf[..probe_len].contains(&0);

        let lines = if is_binary {
            Vec::new()
        } else {
            String::from_utf8_lossy(&buf)
                .lines()
                .map(|l| l.replace('\t', "    "))
                .collect()
        };

        self.modal = Modal::Preview {
            title,
            lines,
            scroll: 0,
            is_binary,
            truncated,
            file_size,
        };
    }

    pub fn preview_scroll(&mut self, delta: isize) {
        if let Modal::Preview {
            ref mut scroll,
            ref lines,
            ..
        } = self.modal
        {
            if lines.is_empty() {
                *scroll = 0;
                return;
            }
            let max_scroll = lines.len().saturating_sub(1);
            if delta < 0 {
                *scroll = scroll.saturating_sub(delta.unsigned_abs());
            } else {
                *scroll = (*scroll + delta as usize).min(max_scroll);
            }
        }
    }

    pub fn hit_test_treemap(&self, col: u16, row: u16) -> Option<usize> {
        self.last_treemap_tiles
            .iter()
            .find(|t| {
                col >= t.rect.x
                    && col < t.rect.right()
                    && row >= t.rect.y
                    && row < t.rect.bottom()
            })
            .map(|t| t.child_index)
    }

    pub fn move_treemap_dir(&mut self, dx: i32, dy: i32) {
        if self.last_treemap_tiles.is_empty() {
            return;
        }
        let Some(cur) = self
            .last_treemap_tiles
            .iter()
            .find(|t| t.child_index == self.selected)
            .or_else(|| self.last_treemap_tiles.first())
        else {
            return;
        };

        let cx = cur.rect.x as f32 + cur.rect.width as f32 / 2.0;
        let cy = (cur.rect.y as f32 + cur.rect.height as f32 / 2.0) * 2.0;

        let mut best: Option<(f32, usize)> = None;
        for t in &self.last_treemap_tiles {
            if t.child_index == cur.child_index {
                continue;
            }
            let nx = t.rect.x as f32 + t.rect.width as f32 / 2.0;
            let ny = (t.rect.y as f32 + t.rect.height as f32 / 2.0) * 2.0;
            let vx = nx - cx;
            let vy = ny - cy;

            let (primary, secondary) = if dx != 0 {
                if dx.signum() as f32 * vx <= 0.5 {
                    continue;
                }
                (vx.abs(), vy.abs())
            } else {
                if dy.signum() as f32 * vy <= 0.5 {
                    continue;
                }
                (vy.abs(), vx.abs())
            };

            let score = primary + secondary * 2.5;
            if best.map(|(bs, _)| score < bs).unwrap_or(true) {
                best = Some((score, t.child_index));
            }
        }

        if let Some((_, target)) = best {
            self.selected = target;
        }
    }

    pub fn enter_selected(&mut self) {
        if self.view_mode == ViewMode::Extensions {
            if let Some(stat) = self.ext_stats.get(self.selected).cloned() {
                if stat.ext != "(no ext)" {
                    self.view_mode = ViewMode::List;
                    self.search_query = format!(".{}", stat.ext);
                    self.search_cursor = self.search_query.chars().count();
                    self.searching = false;
                    self.selected = 0;
                    self.scroll = 0;
                    self.run_global_search();
                } else {
                    self.status = Some("Use / search to filter files without extension".into());
                }
            }
            return;
        }
        if self.view_mode == ViewMode::Treemap && self.selected == crate::treemap::GROUPED_TILE_INDEX
        {
            self.return_to_view = Some((ViewMode::Treemap, self.nav_stack.clone()));
            self.view_mode = ViewMode::List;
            self.last_visual_view = ViewMode::Treemap;
            self.selected = 0;
            self.scroll = 0;
            self.status = Some("Small items list (Back returns to treemap)".to_string());
            return;
        }
        if let Some(hit) = self.active_hits().and_then(|h| h.get(self.selected)).cloned() {
            if hit.is_dir {
                self.search_cancel();
                self.return_to_view = None;
                let mut new_nav = hit.parent_nav;
                new_nav.push(hit.child_index);
                self.nav_stack = new_nav;
                self.selected = 0;
                self.scroll = 0;
                self.status = None;
            } else {
                let mut p = self.root_path.clone();
                p.push(&hit.rel_path);
                self.open_preview(p);
            }
            return;
        }

        if self.selected >= self.current_dir().children.len() {
            return;
        }
        let is_dir = self.current_dir().children[self.selected].is_dir;
        if is_dir {
            self.return_to_view = None;
            self.nav_stack.push(self.selected);
            self.selected = 0;
            self.scroll = 0;
            self.status = None;
        } else if let Some(path) = self.selected_path() {
            self.open_preview(path);
        }
    }

    pub fn go_back(&mut self) {
        if self.view_mode == ViewMode::Extensions {
            self.view_mode = self.prev_view_before_ext;
            self.selected = 0;
            self.scroll = 0;
            self.status = None;
            return;
        }
        if self.view_mode == ViewMode::TopFiles {
            self.view_mode = self.prev_view_before_top;
            self.selected = 0;
            self.scroll = 0;
            self.status = None;
            return;
        }
        if self.view_mode == ViewMode::List {
            if let Some((target_view, prev_nav)) = self.return_to_view.take() {
                self.view_mode = target_view;
                self.last_visual_view = target_view;
                self.nav_stack = prev_nav;
                self.selected = if target_view == ViewMode::Treemap {
                    crate::treemap::GROUPED_TILE_INDEX
                } else {
                    0
                };
                self.scroll = 0;
                self.root_hover = None;
                self.root_scroll = 0;
                self.status = None;
                return;
            }
        }
        if self.is_search_active() {
            self.search_cancel();
            return;
        }
        if let Some(prev_idx) = self.nav_stack.pop() {
            self.selected = prev_idx;
            self.scroll = 0;
            self.status = None;
            return;
        }
        if let Some(parent) = self.root_path.parent() {
            let inside_home = self
                .home_dir
                .as_deref()
                .is_some_and(|home| parent.starts_with(home));
            if self.is_root || inside_home {
                self.go_up_root = Some(parent.to_path_buf());
            } else {
                self.status = Some(format!(
                    "Run with sudo to browse above {}",
                    self.root_path.display()
                ));
            }
        }
    }

    pub fn hit_test_root(&self, col: u16, row: u16) -> Option<usize> {
        // Exact node/label box wins first.
        if let Some(idx) = self.last_root_rows.iter().position(|r| {
            col >= r.rect.x
                && col < r.rect.right()
                && row >= r.rect.y
                && row < r.rect.bottom()
        }) {
            return Some(idx);
        }

        // Otherwise pick the nearest root curve within 1 cell.
        let mut best: Option<(i32, usize)> = None;
        for (idx, r) in self.last_root_rows.iter().enumerate() {
            for &(cx, cy) in &r.curve_cells {
                let dx = cx as i32 - col as i32;
                let dy = cy as i32 - row as i32;
                let d2 = dx * dx + dy * dy;
                if d2 <= 2 && best.map(|(bd, _)| d2 < bd).unwrap_or(true) {
                    best = Some((d2, idx));
                }
            }
        }
        best.map(|(_, idx)| idx)
    }

    pub fn activate_root_row(&mut self, row_idx: usize) {
        let Some(row) = self.last_root_rows.get(row_idx).cloned() else {
            return;
        };
        if row.is_grouped {
            self.search_cancel();
            self.return_to_view = Some((ViewMode::Roots, self.nav_stack.clone()));
            self.view_mode = ViewMode::List;
            self.last_visual_view = ViewMode::Roots;
            self.nav_stack = row.nav_path;
            self.selected = 0;
            self.scroll = 0;
            self.root_hover = None;
            self.root_scroll = 0;
            self.status = Some(format!("{} (Back returns to roots)", row.label));
        } else if row.is_dir {
            self.search_cancel();
            self.return_to_view = None;
            self.nav_stack = row.nav_path;
            self.selected = 0;
            self.scroll = 0;
            self.root_hover = None;
            self.root_scroll = 0;
            self.status = None;
        } else {
            let path = self.node_path(&row.nav_path);
            self.open_preview(path);
        }
    }

    pub fn root_display_path(&self, row: &RootRow) -> String {
        let base = self.node_path(&row.nav_path);
        if row.is_grouped {
            format!(
                "{}  {} ({})",
                base.display(),
                row.label,
                crate::tree::fmt_bytes(row.size)
            )
        } else {
            format!(
                "{} ({})",
                base.display(),
                crate::tree::fmt_bytes(row.size)
            )
        }
    }

    pub fn toggle_view(&mut self) {
        self.return_to_view = None;
        self.view_mode = match self.view_mode {
            ViewMode::List | ViewMode::TopFiles | ViewMode::Extensions => self.last_visual_view,
            ViewMode::Treemap | ViewMode::Roots => {
                self.last_visual_view = self.view_mode;
                ViewMode::List
            }
        };
        self.root_hover = None;
        self.root_scroll = 0;
    }

    pub fn toggle_visual_style(&mut self) {
        self.view_mode = match self.view_mode {
            ViewMode::Treemap => ViewMode::Roots,
            ViewMode::Roots => ViewMode::Treemap,
            ViewMode::List | ViewMode::TopFiles | ViewMode::Extensions => return,
        };
        self.last_visual_view = self.view_mode;
        self.root_hover = None;
        self.root_scroll = 0;
    }

    pub fn toggle_size_mode(&mut self) {
        self.size_mode = self.size_mode.toggle();
        let mode = self.size_mode;
        self.root.sort_recursive_by(self.sort_mode, mode);
        if self.is_search_active() {
            self.run_global_search();
        }
        if self.view_mode == ViewMode::TopFiles {
            self.refresh_top_files();
        }
        if self.view_mode == ViewMode::Extensions {
            self.refresh_extensions();
        }
        self.selected = 0;
        self.scroll = 0;
        self.status = Some(format!("Size mode: {}", mode.label()));
    }

    pub fn request_delete(&mut self) {
        if self.is_snapshot {
            self.status = Some("Delete disabled for loaded snapshots".to_string());
            return;
        }
        if self.view_mode == ViewMode::Extensions {
            self.status = Some("Press Enter to search files with this extension".to_string());
            return;
        }
        if let Some(hit) = self.active_hits().and_then(|h| h.get(self.selected)) {
            let mut path = self.root_path.clone();
            path.push(&hit.rel_path);
            if hit.is_dir && contains_mount_point(&path) {
                self.status = Some("Refused: directory contains a mounted filesystem".to_string());
                return;
            }
            let name = hit.rel_path.clone();
            self.modal = Modal::ConfirmDelete {
                parent_nav: hit.parent_nav.clone(),
                index: hit.child_index,
                name,
                path,
                is_dir: hit.is_dir,
            };
            return;
        }

        if let Some(child) = self.current_dir().children.get(self.selected) {
            let mut path = self.current_path();
            path.push(&*child.name);
            if child.is_dir && contains_mount_point(&path) {
                self.status = Some("Refused: directory contains a mounted filesystem".to_string());
                return;
            }
            self.modal = Modal::ConfirmDelete {
                parent_nav: self.nav_stack.clone(),
                index: self.selected,
                name: child.name.to_string(),
                path,
                is_dir: child.is_dir,
            };
        }
    }

    pub fn cancel_modal(&mut self) {
        self.modal = Modal::None;
    }

    pub fn confirm_delete(&mut self) {
        if self.is_snapshot {
            self.modal = Modal::None;
            self.status = Some("Delete disabled for loaded snapshots".to_string());
            return;
        }
        let Modal::ConfirmDelete {
            parent_nav,
            index,
            name,
            path,
            is_dir,
        } = std::mem::replace(&mut self.modal, Modal::None)
        else {
            return;
        };

        if is_dir && contains_mount_point(&path) {
            self.status = Some("Refused: directory contains a mounted filesystem".to_string());
            return;
        }

        let result = if is_dir {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };

        match result {
            Ok(()) => {
                let (removed_disk, removed_apparent, removed_items) = {
                    let mut dir = &mut self.root;
                    for &idx in &parent_nav {
                        dir = &mut dir.children[idx];
                    }
                    if index < dir.children.len() {
                        let node = dir.children.remove(index);
                        (node.disk_size, node.apparent_size, node.items.saturating_add(1))
                    } else {
                        (0, 0, 0)
                    }
                };

                // Propagate subtracted size up the ancestor chain.
                let mut cur = &mut self.root;
                cur.disk_size = cur.disk_size.saturating_sub(removed_disk);
                cur.apparent_size = cur.apparent_size.saturating_sub(removed_apparent);
                cur.items = cur.items.saturating_sub(removed_items);
                for &idx in &parent_nav {
                    cur = &mut cur.children[idx];
                    cur.disk_size = cur.disk_size.saturating_sub(removed_disk);
                    cur.apparent_size = cur.apparent_size.saturating_sub(removed_apparent);
                    cur.items = cur.items.saturating_sub(removed_items);
                }

                if self.is_search_active() {
                    self.run_global_search();
                }
                if self.view_mode == ViewMode::TopFiles {
                    self.refresh_top_files();
                }

                let new_len = self.list_len();
                if self.selected >= new_len && new_len > 0 {
                    self.selected = new_len - 1;
                } else if new_len == 0 {
                    self.selected = 0;
                }
                self.status = Some(format!("Deleted: {name}"));
            }
            Err(err) => {
                self.status = Some(format!("Delete failed: {err}"));
            }
        }
    }

    pub fn request_shell(&mut self) {
        if let Some(hit) = self.active_hits().and_then(|h| h.get(self.selected)) {
            let mut dir = self.node_path(&hit.parent_nav);
            if hit.is_dir {
                dir = self.root_path.join(&hit.rel_path);
            }
            self.open_shell_dir = Some(dir);
            return;
        }
        self.open_shell_dir = Some(self.current_path());
    }

    pub fn copy_selected_path(&mut self) {
        let path = self.selected_path().unwrap_or_else(|| self.current_path());
        let text = path.to_string_lossy().into_owned();
        if copy_to_clipboard(&text) {
            self.status = Some(format!("Copied: {text}"));
        } else if copy_osc52(&text) {
            self.status = Some(format!("Copied (OSC 52): {text}"));
        } else {
            self.status = Some(format!("Copy failed: {text}"));
        }
    }

    pub fn ensure_scroll(&mut self, viewport_rows: usize) {
        if viewport_rows == 0 {
            return;
        }
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + viewport_rows {
            self.scroll = self.selected + 1 - viewport_rows;
        }
    }
}

fn collect_top_files(
    dir: &Node,
    rel_buf: &mut String,
    parent_nav: &mut Vec<usize>,
    out: &mut Vec<SearchHit>,
) {
    let base_len = rel_buf.len();
    for (idx, child) in dir.children.iter().enumerate() {
        if base_len > 0 {
            rel_buf.push('/');
        }
        rel_buf.push_str(&child.name);

        if child.is_dir {
            parent_nav.push(idx);
            collect_top_files(child, rel_buf, parent_nav, out);
            parent_nav.pop();
        } else {
            out.push(SearchHit {
                parent_nav: parent_nav.clone(),
                child_index: idx,
                rel_path: rel_buf.clone(),
                is_dir: false,
                disk_size: child.disk_size,
                apparent_size: child.apparent_size,
            });
        }
        rel_buf.truncate(base_len);
    }
}

#[inline]
fn contains_case_insensitive(haystack: &str, needle_lower: &str, needle_ascii: bool) -> bool {
    if needle_ascii && haystack.is_ascii() {
        let h = haystack.as_bytes();
        let n = needle_lower.as_bytes();
        if n.len() > h.len() {
            return false;
        }
        return h
            .windows(n.len())
            .any(|w| w.eq_ignore_ascii_case(n));
    }
    haystack.to_lowercase().contains(needle_lower)
}

struct SearchFilter {
    text: String,
    min_size: Option<u64>,
    max_size: Option<u64>,
}

fn parse_size_bytes(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let split = s
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(s.len());
    let num: f64 = s[..split].parse().ok()?;
    let unit = s[split..].trim().to_ascii_lowercase();
    let mult: f64 = match unit.as_str() {
        "" | "b" => 1.0,
        "k" | "kb" | "kib" => 1024.0,
        "m" | "mb" | "mib" => 1024.0 * 1024.0,
        "g" | "gb" | "gib" => 1024.0 * 1024.0 * 1024.0,
        "t" | "tb" | "tib" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((num * mult).round() as u64)
}

fn parse_search_query(query: &str) -> SearchFilter {
    let mut min_size = None;
    let mut max_size = None;
    let mut text_parts = Vec::new();

    for token in query.split_whitespace() {
        if let Some(rest) = token.strip_prefix(">=").or_else(|| token.strip_prefix('>')) {
            if let Some(bytes) = parse_size_bytes(rest) {
                min_size = Some(bytes);
                continue;
            }
        } else if let Some(rest) = token.strip_prefix("<=").or_else(|| token.strip_prefix('<')) {
            if let Some(bytes) = parse_size_bytes(rest) {
                max_size = Some(bytes);
                continue;
            }
        }
        text_parts.push(token.to_lowercase());
    }

    SearchFilter {
        text: text_parts.join(" "),
        min_size,
        max_size,
    }
}

fn collect_extensions(dir: &Node, size_mode: SizeMode, out: &mut HashMap<String, (u64, u64)>) {
    for child in &dir.children {
        if child.is_dir {
            collect_extensions(child, size_mode, out);
        } else {
            let ext = Path::new(&*child.name)
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_lowercase())
                .filter(|e| !e.is_empty())
                .unwrap_or_else(|| "(no ext)".to_string());
            let entry = out.entry(ext).or_insert((0, 0));
            entry.0 += 1;
            entry.1 = entry.1.saturating_add(child.size(size_mode));
        }
    }
}

fn has_nested_mount_in(mounts_txt: &str, dir: &Path) -> bool {
    for line in mounts_txt.lines() {
        let Some(mnt) = line.split_whitespace().nth(1) else {
            continue;
        };
        let decoded = mnt.replace("\\040", " ").replace("\\011", "\t");
        let mnt_path = Path::new(&decoded);
        if mnt_path != dir && mnt_path.starts_with(dir) {
            return true;
        }
    }
    false
}

fn contains_mount_point(dir: &Path) -> bool {
    std::fs::read_to_string("/proc/mounts")
        .ok()
        .is_some_and(|txt| has_nested_mount_in(&txt, dir))
}

fn collect_matches(
    dir: &Node,
    full_path: &mut String,
    rel_start: usize,
    parent_nav: &mut Vec<usize>,
    filter: &SearchFilter,
    needle_ascii: bool,
    size_mode: SizeMode,
    out: &mut Vec<SearchHit>,
) {
    let base_len = full_path.len();
    for (idx, child) in dir.children.iter().enumerate() {
        if base_len > rel_start {
            full_path.push('/');
        }
        full_path.push_str(&child.name);

        let sz = child.size(size_mode);
        let size_ok = filter.min_size.is_none_or(|m| sz >= m)
            && filter.max_size.is_none_or(|m| sz <= m);
        let text_ok = filter.text.is_empty()
            || contains_case_insensitive(full_path, &filter.text, needle_ascii);

        if size_ok && text_ok {
            out.push(SearchHit {
                parent_nav: parent_nav.clone(),
                child_index: idx,
                rel_path: full_path[rel_start..].to_string(),
                is_dir: child.is_dir,
                disk_size: child.disk_size,
                apparent_size: child.apparent_size,
            });
        }
        if child.is_dir {
            parent_nav.push(idx);
            collect_matches(
                child,
                full_path,
                rel_start,
                parent_nav,
                filter,
                needle_ascii,
                size_mode,
                out,
            );
            parent_nav.pop();
        }
        full_path.truncate(base_len);
    }
}

fn is_running_as_root() -> bool {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| parse_euid(&s))
        .map(|euid| euid == 0)
        .unwrap_or(false)
}

fn parse_euid(status: &str) -> Option<u32> {
    // Line format: "Uid:\t<real>\t<effective>\t<saved>\t<fs>"
    let line = status.lines().find(|l| l.starts_with("Uid:"))?;
    line.split_whitespace().nth(2)?.parse().ok()
}

fn copy_to_clipboard(text: &str) -> bool {
    let candidates: &[(&str, &[&str])] = &[
        ("wl-copy", &[]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
    ];
    for (bin, args) in candidates {
        if let Ok(mut child) = Command::new(bin)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
                // Drop stdin explicitly so the clipboard tool receives EOF.
            }
            if child.wait().map(|s| s.success()).unwrap_or(false) {
                return true;
            }
        }
    }
    false
}

fn copy_osc52(text: &str) -> bool {
    let encoded = base64_encode(text.as_bytes());
    let mut stdout = std::io::stdout();
    write!(stdout, "\x1b]52;c;{encoded}\x07").is_ok() && stdout.flush().is_ok()
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = chunk.get(1).copied().unwrap_or(0) as usize;
        let b2 = chunk.get(2).copied().unwrap_or(0) as usize;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(n >> 18) & 0x3f] as char);
        out.push(TABLE[(n >> 12) & 0x3f] as char);
        out.push(if chunk.len() > 1 { TABLE[(n >> 6) & 0x3f] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[n & 0x3f] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::ScanStats;

    #[test]
    fn go_back_above_root_requires_sudo_or_queues_parent() {
        let make_app = |root_path: &str, is_root: bool| {
            let root = Node {
                name: "dir".into(),
                is_dir: true,
                disk_size: 100,
                apparent_size: 100,
                items: 0,
                has_error: false,
                children: vec![],
            };
            let mut app = App::new(
                PathBuf::from(root_path),
                root,
                ScanStats::default(),
                ScanOptions::default(),
            );
            app.is_root = is_root;
            app.home_dir = Some(PathBuf::from("/home/Hiro"));
            app
        };

        // Inside $HOME without sudo: allowed up to $HOME.
        let mut sub_user_app = make_app("/home/Hiro/crimson-eye", false);
        sub_user_app.go_back();
        assert_eq!(sub_user_app.go_up_root, Some(PathBuf::from("/home/Hiro")));

        // At $HOME without sudo: blocked with sudo hint.
        let mut user_app = make_app("/home/Hiro", false);
        user_app.go_back();
        assert_eq!(user_app.go_up_root, None);
        assert!(user_app
            .status
            .as_deref()
            .unwrap_or("")
            .contains("sudo"));

        // At $HOME with sudo: allowed up to /home.
        let mut root_app = make_app("/home/Hiro", true);
        root_app.go_back();
        assert_eq!(root_app.go_up_root, Some(PathBuf::from("/home")));
    }

    #[test]
    fn parses_euid_from_proc_status() {
        let sample = "Name:\tdskra\nUid:\t1000\t0\t0\t0\n";
        assert_eq!(parse_euid(sample), Some(0));
        assert_eq!(parse_euid("Uid:\t1000\t1000\t1000\t1000\n"), Some(1000));
    }

    #[test]
    fn search_cursor_edits_and_matches_full_path_and_jumps() {
        let root = Node {
            name: "root".into(),
            is_dir: true,
            disk_size: 300,
            apparent_size: 300,
            items: 2,
            has_error: false,
            children: vec![Node {
                name: "sub".into(),
                is_dir: true,
                disk_size: 300,
                apparent_size: 300,
                items: 1,
                has_error: false,
                children: vec![Node {
                    name: "target.log".into(),
                    is_dir: false,
                    disk_size: 300,
                    apparent_size: 300,
                    items: 1,
                    has_error: false,
                    children: vec![],
                }],
            }],
        };

        let mut app = App::new(
            PathBuf::from("/tmp/root"),
            root,
            ScanStats::default(),
            ScanOptions::default(),
        );
        app.start_search();
        app.search_insert_str("/tmp/root/sub/targX.log\n");
        // Move cursor left over ".log" and "X", delete 'X', insert "et".
        for _ in 0..5 {
            app.search_cursor_left();
        }
        app.search_delete();
        app.search_push('e');
        app.search_push('t');

        assert_eq!(app.search_query, "/tmp/root/sub/target.log");
        assert_eq!(app.search_total_matches, 1);
        assert_eq!(app.search_results[0].rel_path, "sub/target.log");

        app.jump_to_search_location();
        assert!(!app.is_search_active());
        assert_eq!(app.nav_stack, vec![0]);
        assert_eq!(app.selected, 0);
        assert_eq!(app.current_path(), PathBuf::from("/tmp/root/sub"));
    }

    #[test]
    fn encodes_base64_for_osc52() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"a"), "YQ==");
        assert_eq!(base64_encode(b"ab"), "YWI=");
        assert_eq!(base64_encode(b"/home/Hiro"), "L2hvbWUvSGlybw==");
    }

    #[test]
    fn parses_size_filters_and_nested_mounts_and_extensions() {
        let f = parse_search_query(">100M <=1G .log");
        assert_eq!(f.min_size, Some(100 * 1024 * 1024));
        assert_eq!(f.max_size, Some(1024 * 1024 * 1024));
        assert_eq!(f.text, ".log");

        let mounts = "/dev/nvme0n1p2 / btrfs rw 0 0\n/dev/sda1 /mnt/data ext4 rw 0 0\n";
        assert!(has_nested_mount_in(mounts, Path::new("/mnt")));
        assert!(!has_nested_mount_in(mounts, Path::new("/mnt/data")));
        assert!(!has_nested_mount_in(mounts, Path::new("/home/Hiro")));

        let root = Node {
            name: "root".into(),
            is_dir: true,
            disk_size: 350,
            apparent_size: 350,
            items: 3,
            has_error: false,
            children: vec![
                Node {
                    name: "a.LOG".into(),
                    is_dir: false,
                    disk_size: 200,
                    apparent_size: 200,
                    items: 1,
                    has_error: false,
                    children: vec![],
                },
                Node {
                    name: "b.log".into(),
                    is_dir: false,
                    disk_size: 100,
                    apparent_size: 100,
                    items: 1,
                    has_error: false,
                    children: vec![],
                },
                Node {
                    name: "README".into(),
                    is_dir: false,
                    disk_size: 50,
                    apparent_size: 50,
                    items: 1,
                    has_error: false,
                    children: vec![],
                },
            ],
        };
        let mut app = App::new(
            PathBuf::from("/tmp/root"),
            root,
            ScanStats::default(),
            ScanOptions::default(),
        );
        app.toggle_extensions();
        assert_eq!(app.view_mode, ViewMode::Extensions);
        assert_eq!(app.ext_stats[0].ext, "log");
        assert_eq!(app.ext_stats[0].count, 2);
        assert_eq!(app.ext_stats[0].total_size, 300);
        assert_eq!(app.ext_stats[1].ext, "(no ext)");

        // Pressing Enter on ".log" jumps straight into global search for ".log".
        app.enter_selected();
        assert_eq!(app.view_mode, ViewMode::List);
        assert_eq!(app.search_query, ".log");
        assert_eq!(app.search_total_matches, 2);
    }

    #[test]
    fn top_files_collects_largest_files_sorted_descending_and_returns() {
        let root = Node {
            name: "root".into(),
            is_dir: true,
            disk_size: 1000,
            apparent_size: 1000,
            items: 3,
            has_error: false,
            children: vec![
                Node {
                    name: "sub".into(),
                    is_dir: true,
                    disk_size: 800,
                    apparent_size: 800,
                    items: 1,
                    has_error: false,
                    children: vec![Node {
                        name: "huge.bin".into(),
                        is_dir: false,
                        disk_size: 800,
                        apparent_size: 800,
                        items: 1,
                        has_error: false,
                        children: vec![],
                    }],
                },
                Node {
                    name: "small.txt".into(),
                    is_dir: false,
                    disk_size: 200,
                    apparent_size: 200,
                    items: 1,
                    has_error: false,
                    children: vec![],
                },
            ],
        };
        let mut app = App::new(
            PathBuf::from("/tmp/root"),
            root,
            ScanStats::default(),
            ScanOptions::default(),
        );
        app.view_mode = ViewMode::Roots;
        app.toggle_top_files();
        assert_eq!(app.view_mode, ViewMode::TopFiles);
        assert_eq!(app.top_files_total, 2);
        assert_eq!(app.top_files[0].rel_path, "sub/huge.bin");
        assert_eq!(app.top_files[1].rel_path, "small.txt");

        app.go_back();
        assert_eq!(app.view_mode, ViewMode::Roots);
    }

    #[test]
    fn snapshot_mode_blocks_delete() {
        let root = Node {
            name: "root".into(),
            is_dir: true,
            disk_size: 100,
            apparent_size: 100,
            items: 1,
            has_error: false,
            children: vec![Node {
                name: "keep.txt".into(),
                is_dir: false,
                disk_size: 100,
                apparent_size: 100,
                items: 1,
                has_error: false,
                children: vec![],
            }],
        };
        let mut app = App::new(
            PathBuf::from("/tmp"),
            root,
            ScanStats::default(),
            ScanOptions::default(),
        );
        app.is_snapshot = true;
        app.request_delete();
        assert_eq!(app.modal, Modal::None);
        assert!(app
            .status
            .as_deref()
            .unwrap_or("")
            .contains("snapshot"));
    }

    #[test]
    fn root_hit_test_matches_curve_cells() {
        let root = Node {
            name: "root".into(),
            is_dir: true,
            disk_size: 100,
            apparent_size: 100,
            items: 1,
            has_error: false,
            children: vec![],
        };
        let mut app = App::new(
            PathBuf::from("/tmp"),
            root,
            ScanStats::default(),
            ScanOptions::default(),
        );
        app.last_root_rows = vec![
            RootRow {
                nav_path: vec![],
                rect: Rect::new(40, 2, 10, 2),
                curve_cells: vec![],
                is_dir: true,
                is_grouped: false,
                label: "root/".into(),
                size: 100,
            },
            RootRow {
                nav_path: vec![0],
                rect: Rect::new(20, 12, 10, 2),
                curve_cells: vec![(35, 6), (30, 8), (25, 10)],
                is_dir: true,
                is_grouped: false,
                label: "sub/".into(),
                size: 50,
            },
        ];
        // Direct box hit on root.
        assert_eq!(app.hit_test_root(42, 2), Some(0));
        // Curve hit midway along branch 1 (even far from label rect).
        assert_eq!(app.hit_test_root(30, 8), Some(1));
        // Nearby cell within 1 unit also hits branch 1.
        assert_eq!(app.hit_test_root(31, 8), Some(1));
        // Empty space far away returns None.
        assert_eq!(app.hit_test_root(5, 5), None);
    }

    #[test]
    fn treemap_spatial_arrows_and_grouped_back_return() {
        let root = Node {
            name: "root".into(),
            is_dir: true,
            disk_size: 100,
            apparent_size: 100,
            items: 0,
            has_error: false,
            children: vec![],
        };
        let mut app = App::new(
            PathBuf::from("/tmp"),
            root,
            ScanStats::default(),
            ScanOptions::default(),
        );
        app.view_mode = ViewMode::Treemap;
        app.last_treemap_tiles = vec![
            TreemapTile {
                child_index: 0,
                rect: Rect::new(0, 0, 40, 20),
            },
            TreemapTile {
                child_index: 1,
                rect: Rect::new(40, 0, 40, 10),
            },
            TreemapTile {
                child_index: crate::treemap::GROUPED_TILE_INDEX,
                rect: Rect::new(40, 10, 40, 10),
            },
        ];
        app.selected = 0;
        app.move_treemap_dir(1, 0);
        assert_eq!(app.selected, 1);
        app.move_treemap_dir(0, 1);
        assert_eq!(app.selected, crate::treemap::GROUPED_TILE_INDEX);

        // Entering grouped tile opens List; Back returns straight to Treemap.
        app.enter_selected();
        assert_eq!(app.view_mode, ViewMode::List);
        app.go_back();
        assert_eq!(app.view_mode, ViewMode::Treemap);
        assert_eq!(app.selected, crate::treemap::GROUPED_TILE_INDEX);
    }

    #[test]
    fn treemap_hit_test_finds_tile_under_cursor() {
        let root = Node {
            name: "root".into(),
            is_dir: true,
            disk_size: 100,
            apparent_size: 100,
            items: 1,
            has_error: false,
            children: vec![],
        };
        let mut app = App::new(
            PathBuf::from("/tmp"),
            root,
            ScanStats::default(),
            ScanOptions::default(),
        );
        app.last_treemap_tiles = vec![
            TreemapTile {
                child_index: 0,
                rect: ratatui::layout::Rect::new(0, 2, 40, 10),
            },
            TreemapTile {
                child_index: 1,
                rect: ratatui::layout::Rect::new(40, 2, 40, 10),
            },
        ];
        assert_eq!(app.hit_test_treemap(10, 5), Some(0));
        assert_eq!(app.hit_test_treemap(40, 2), Some(1));
        assert_eq!(app.hit_test_treemap(10, 1), None);
    }

    #[test]
    fn global_search_finds_nested_entries_and_navigates() {
        let root = Node {
            name: "root".into(),
            is_dir: true,
            disk_size: 400,
            apparent_size: 400,
            items: 3,
            has_error: false,
            children: vec![
                Node {
                    name: "docs".into(),
                    is_dir: true,
                    disk_size: 300,
                    apparent_size: 300,
                    items: 2,
                    has_error: false,
                    children: vec![Node {
                        name: "nested_ALPHA.pdf".into(),
                        is_dir: false,
                        disk_size: 300,
                        apparent_size: 300,
                        items: 1,
                        has_error: false,
                        children: vec![],
                    }],
                },
                Node {
                    name: "alpha_dir".into(),
                    is_dir: true,
                    disk_size: 100,
                    apparent_size: 100,
                    items: 0,
                    has_error: false,
                    children: vec![],
                },
            ],
        };

        let mut app = App::new(
            PathBuf::from("/tmp"),
            root,
            ScanStats::default(),
            ScanOptions::default(),
        );
        app.start_search();
        for c in "alpha".chars() {
            app.search_push(c);
        }

        assert_eq!(app.search_total_matches, 2);
        assert_eq!(app.search_results[0].rel_path, "docs/nested_ALPHA.pdf");
        assert_eq!(app.search_results[1].rel_path, "alpha_dir");
        assert_eq!(
            app.selected_path(),
            Some(PathBuf::from("/tmp/docs/nested_ALPHA.pdf"))
        );

        app.move_down();
        app.enter_selected();
        assert!(!app.is_search_active());
        assert_eq!(app.nav_stack, vec![1]);
        assert_eq!(app.selected, 0);
        assert_eq!(app.current_path(), PathBuf::from("/tmp/alpha_dir"));
    }
}
