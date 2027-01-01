use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::Marker;
use ratatui::text::{Line, Span};
use ratatui::widgets::canvas::{Canvas, Line as CanvasLine, Points};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ratatui::Frame;

use crate::app::{App, Modal, RootRow, ViewMode};
use crate::tree::fmt_bytes;
use crate::treemap::{group_small_items, layout_treemap, GROUPED_TILE_INDEX};

fn treemap_tile_styles(is_dir: bool, is_selected: bool) -> (Style, Style, BorderType) {
    let fg = if is_dir { Color::Cyan } else { Color::Reset };
    let text_style = if is_selected {
        Style::default()
            .fg(if is_dir { Color::Cyan } else { Color::White })
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(fg)
    };
    let (border_style, border_type) = if is_selected {
        (
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
            BorderType::Double,
        )
    } else {
        (Style::default().fg(Color::DarkGray), BorderType::Rounded)
    };
    (text_style, border_style, border_type)
}

fn truncate_chars(s: &str, max_w: usize) -> String {
    if max_w == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_w {
        return s.to_string();
    }
    if max_w == 1 {
        return "…".to_string();
    }
    let mut out: String = s.chars().take(max_w - 1).collect();
    out.push('…');
    out
}

fn format_tile_label(name: &str, is_dir: bool, size: u64, pct: f64, rect: Rect) -> String {
    let inner_w = rect.width.saturating_sub(2) as usize;
    let inner_h = rect.height.saturating_sub(2) as usize;
    // Tiny tiles stay clean (no garbled wrapping); hover shows full path in footer.
    if inner_w < 4 || inner_h == 0 {
        return String::new();
    }

    let suffix = if is_dir { "/" } else { "" };
    let full_name = format!("{name}{suffix}");
    let line1 = truncate_chars(&full_name, inner_w);
    if inner_h == 1 {
        return line1;
    }

    let full_size = format!("{} ({pct:.1}%)", fmt_bytes(size));
    let line2 = if full_size.chars().count() <= inner_w {
        full_size
    } else {
        truncate_chars(&fmt_bytes(size), inner_w)
    };

    if inner_h >= 3 && inner_w >= 8 {
        let filled = ((pct / 100.0) * inner_w as f64).round() as usize;
        let bar = format!(
            "{}{}",
            "═".repeat(filled.min(inner_w)),
            "─".repeat(inner_w.saturating_sub(filled))
        );
        format!("{line1}\n{line2}\n{bar}")
    } else {
        format!("{line1}\n{line2}")
    }
}

fn breadcrumb_title(app: &App) -> String {
    let mut parts = vec![app.root_path.to_string_lossy().into_owned()];
    let mut cur = &app.root;
    for &idx in &app.nav_stack {
        let child = &cur.children[idx];
        parts.push(child.name.to_string());
        cur = child;
    }
    format!(" {} ", parts.join(" › "))
}

pub fn draw(frame: &mut Frame, app: &mut App) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(1),
            Constraint::Length(2),
        ])
        .split(frame.area());

    draw_header(frame, app, chunks[0]);
    match app.view_mode {
        ViewMode::List => {
            app.last_treemap_tiles.clear();
            app.last_root_rows.clear();
            draw_list(frame, app, chunks[1]);
        }
        ViewMode::Treemap => {
            app.last_root_rows.clear();
            draw_treemap(frame, app, chunks[1]);
        }
        ViewMode::Roots => {
            app.last_treemap_tiles.clear();
            draw_roots_braille(frame, app, chunks[1]);
        }
        ViewMode::TopFiles => {
            app.last_treemap_tiles.clear();
            app.last_root_rows.clear();
            draw_top_files(frame, app, chunks[1]);
        }
        ViewMode::Extensions => {
            app.last_treemap_tiles.clear();
            app.last_root_rows.clear();
            draw_extensions(frame, app, chunks[1]);
        }
    }
    draw_footer(frame, app, chunks[2]);

    match app.modal {
        Modal::ConfirmDelete {
            ref name, is_dir, ..
        } => draw_delete_modal(frame, name, is_dir),
        Modal::Preview {
            ref title,
            ref lines,
            scroll,
            is_binary,
            truncated,
            file_size,
        } => draw_preview_modal(frame, title, lines, scroll, is_binary, truncated, file_size),
        Modal::Help => draw_help_modal(frame),
        Modal::None => {}
    }
}

fn draw_header(frame: &mut Frame, app: &App, area: Rect) {
    let cur_dir = app.current_dir();
    let total = cur_dir.size(app.size_mode);
    let path_str = app.current_path().to_string_lossy().into_owned();
    let view_label = match app.view_mode {
        ViewMode::List => "LIST",
        ViewMode::Treemap => "TREEMAP",
        ViewMode::Roots => "ROOTS",
        ViewMode::TopFiles => "TOP FILES",
        ViewMode::Extensions => "FILE TYPES",
    };

    let line1 = Line::from(vec![
        Span::styled(
            " dskra ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            path_str,
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
    ]);

    let line2 = Line::from(vec![
        Span::styled(
            format!(" {} ", fmt_bytes(total)),
            Style::default().fg(Color::Yellow),
        ),
        Span::styled(
            format!(
                "| {} files, {} dirs | mode: {} | sort: {} | view: {} | {} ({:.2}s)",
                app.stats.files,
                app.stats.dirs,
                app.size_mode.label(),
                app.sort_mode.label(),
                view_label,
                app.stats.backend,
                app.stats.elapsed_ms as f64 / 1000.0
            ),
            Style::default().fg(Color::DarkGray),
        ),
        if app.stats.errors > 0 {
            Span::styled(
                format!(" | {} errs", app.stats.errors),
                Style::default().fg(Color::Red),
            )
        } else {
            Span::raw("")
        },
    ]);

    frame.render_widget(Paragraph::new(vec![line1, line2]), area);
}

fn draw_list(frame: &mut Frame, app: &mut App, area: Rect) {
    let block = Block::default().borders(Borders::TOP | Borders::BOTTOM);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let rows = inner.height as usize;
    app.ensure_scroll(rows);

    let bar_width = 16usize;
    let mut lines: Vec<Line> = Vec::with_capacity(rows);

    if app.is_search_active() {
        if app.search_results.is_empty() {
            frame.render_widget(
                Paragraph::new(format!(" (no global matches for '{}')", app.search_query))
                    .style(Style::default().fg(Color::DarkGray)),
                inner,
            );
            return;
        }
        let total = app.root.size(app.size_mode).max(1);
        for (idx, hit) in app
            .search_results
            .iter()
            .enumerate()
            .skip(app.scroll)
            .take(rows)
        {
            let size = hit.size(app.size_mode);
            let pct = (size as f64 / total as f64 * 100.0).clamp(0.0, 100.0);
            let filled = ((pct / 100.0) * bar_width as f64).round() as usize;
            let filled_str = "═".repeat(filled.min(bar_width));
            let empty_str = "─".repeat(bar_width.saturating_sub(filled));
            let is_selected = idx == app.selected;
            let suffix = if hit.is_dir { "/" } else { "" };
            let name_color = if hit.is_dir {
                Color::Cyan
            } else {
                Color::White
            };
            let base_style = if is_selected {
                Style::default()
                    .bg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            lines.push(Line::from(vec![
                Span::styled(
                    format!(" {:>9} ", fmt_bytes(size)),
                    base_style.fg(Color::Yellow),
                ),
                Span::styled(format!("{pct:5.1}% "), base_style.fg(Color::Gray)),
                Span::styled(filled_str, base_style.fg(Color::Blue)),
                Span::styled(empty_str, base_style.fg(Color::DarkGray)),
                Span::styled("  ", base_style),
                Span::styled(
                    format!("{}{suffix}", hit.rel_path),
                    base_style.fg(name_color),
                ),
            ]));
        }
        frame.render_widget(Paragraph::new(lines), inner);
        return;
    }

    let dir = app.current_dir();
    if dir.children.is_empty() {
        let msg = if dir.has_error {
            " (permission denied or read error)"
        } else {
            " (empty directory)"
        };
        frame.render_widget(
            Paragraph::new(msg).style(Style::default().fg(Color::DarkGray)),
            inner,
        );
        return;
    }

    let total = dir.size(app.size_mode).max(1);

    for (idx, child) in dir
        .children
        .iter()
        .enumerate()
        .skip(app.scroll)
        .take(rows)
    {
        let size = child.size(app.size_mode);
        let pct = (size as f64 / total as f64 * 100.0).clamp(0.0, 100.0);
        let filled = ((pct / 100.0) * bar_width as f64).round() as usize;
        let filled_str = "═".repeat(filled.min(bar_width));
        let empty_str = "─".repeat(bar_width.saturating_sub(filled));

        let is_selected = idx == app.selected;
        let suffix = if child.is_dir { "/" } else { "" };
        let err_mark = if child.has_error { " !" } else { "" };
        let name_color = if child.is_dir {
            Color::Cyan
        } else {
            Color::White
        };

        let base_style = if is_selected {
            Style::default()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };

        lines.push(Line::from(vec![
            Span::styled(format!(" {:>9} ", fmt_bytes(size)), base_style.fg(Color::Yellow)),
            Span::styled(format!("{pct:5.1}% "), base_style.fg(Color::Gray)),
            Span::styled(filled_str, base_style.fg(Color::Blue)),
            Span::styled(empty_str, base_style.fg(Color::DarkGray)),
            Span::styled("  ", base_style),
            Span::styled(
                format!("{}{suffix}", child.name),
                base_style.fg(name_color),
            ),
            Span::styled(err_mark, base_style.fg(Color::Red)),
        ]));
    }

    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_treemap(frame: &mut Frame, app: &mut App, area: Rect) {
    let block = Block::default()
        .title(breadcrumb_title(app))
        .borders(Borders::TOP | Borders::BOTTOM);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if app.is_search_active() {
        let items: Vec<(usize, u64)> = app
            .search_results
            .iter()
            .enumerate()
            .map(|(i, h)| (i, h.size(app.size_mode)))
            .collect();
        let (mut layout_items, grouped_count, grouped_size) = group_small_items(&items, 24, 1.0);
        if grouped_count > 0 {
            layout_items.push((GROUPED_TILE_INDEX, grouped_size));
        }
        let tiles = layout_treemap(inner, &layout_items);
        app.last_treemap_tiles = tiles.clone();
        if tiles.is_empty() {
            frame.render_widget(
                Paragraph::new(" (no non-empty matches)")
                    .style(Style::default().fg(Color::DarkGray)),
                inner,
            );
            return;
        }
        let total = app.root.size(app.size_mode).max(1);
        for tile in tiles.iter() {
            let is_selected = tile.child_index == app.selected;
            let (name, is_dir, size, style, border_style, border_type) =
                if tile.child_index == GROUPED_TILE_INDEX {
                    let lbl = format!("+{grouped_count} small items");
                    let (st, bst, bt) = treemap_tile_styles(false, is_selected);
                    let st = if is_selected {
                        st
                    } else {
                        Style::default().fg(Color::DarkGray)
                    };
                    (lbl, false, grouped_size, st, bst, bt)
                } else {
                    let hit = &app.search_results[tile.child_index];
                    let (st, bst, bt) = treemap_tile_styles(hit.is_dir, is_selected);
                    (
                        hit.rel_path.clone(),
                        hit.is_dir,
                        hit.size(app.size_mode),
                        st,
                        bst,
                        bt,
                    )
                };
            let pct = size as f64 / total as f64 * 100.0;
            let label = format_tile_label(&name, is_dir, size, pct, tile.rect);
            let tile_block = if tile.rect.width >= 3 && tile.rect.height >= 2 {
                Block::default()
                    .borders(Borders::ALL)
                    .border_type(border_type)
                    .border_style(border_style)
            } else {
                Block::default()
            };
            let paragraph = if tile.rect.width >= 3 && tile.rect.height >= 2 {
                Paragraph::new(label).block(tile_block).style(style)
            } else {
                Paragraph::new("·").style(border_style)
            };
            frame.render_widget(paragraph, tile.rect);
        }
        return;
    }

    let dir = app.current_dir();
    let items: Vec<(usize, u64)> = dir
        .children
        .iter()
        .enumerate()
        .map(|(i, c)| (i, c.size(app.size_mode)))
        .collect();
    let (mut layout_items, grouped_count, grouped_size) = group_small_items(&items, 24, 1.0);
    if grouped_count > 0 {
        layout_items.push((GROUPED_TILE_INDEX, grouped_size));
    }

    let tiles = layout_treemap(inner, &layout_items);
    if tiles.is_empty() {
        app.last_treemap_tiles.clear();
        frame.render_widget(
            Paragraph::new(" (no non-empty items)").style(Style::default().fg(Color::DarkGray)),
            inner,
        );
        return;
    }

    let total = dir.size(app.size_mode).max(1);
    for tile in tiles.iter() {
        let is_selected = tile.child_index == app.selected;
        let (name, is_dir, size, style, border_style, border_type) =
            if tile.child_index == GROUPED_TILE_INDEX {
                let lbl = format!("+{grouped_count} small items");
                let (st, bst, bt) = treemap_tile_styles(false, is_selected);
                let st = if is_selected {
                    st
                } else {
                    Style::default().fg(Color::DarkGray)
                };
                (lbl, false, grouped_size, st, bst, bt)
            } else {
                let child = &dir.children[tile.child_index];
                let (st, bst, bt) = treemap_tile_styles(child.is_dir, is_selected);
                (
                    child.name.to_string(),
                    child.is_dir,
                    child.size(app.size_mode),
                    st,
                    bst,
                    bt,
                )
            };
        let pct = size as f64 / total as f64 * 100.0;
        let label = format_tile_label(&name, is_dir, size, pct, tile.rect);

        let tile_block = if tile.rect.width >= 3 && tile.rect.height >= 2 {
            Block::default()
                .borders(Borders::ALL)
                .border_type(border_type)
                .border_style(border_style)
        } else {
            Block::default()
        };

        let paragraph = if tile.rect.width >= 3 && tile.rect.height >= 2 {
            Paragraph::new(label).block(tile_block).style(style)
        } else {
            Paragraph::new("·").style(border_style)
        };
        frame.render_widget(paragraph, tile.rect);
    }
    app.last_treemap_tiles = tiles;
}

struct RootLine {
    prefix: String,
    branch: &'static str,
    label: String,
    size: u64,
    pct: f64,
    nav_path: Vec<usize>,
    is_dir: bool,
    is_grouped: bool,
    is_heavy: bool,
    is_thin: bool,
}

#[allow(clippy::too_many_arguments)]
fn collect_root_lines(
    node: &crate::tree::Node,
    node_nav: &[usize],
    prefix: &str,
    depth: usize,
    root_total: u64,
    mode: crate::tree::SizeMode,
    out: &mut Vec<RootLine>,
) {
    if node.children.is_empty() {
        return;
    }

    let max_children = if depth == 0 { 10 } else { 5 };
    let mut visible: Vec<(usize, &crate::tree::Node, u64)> = Vec::new();
    let mut grouped_count = 0usize;
    let mut grouped_size = 0u64;

    for (idx, child) in node.children.iter().enumerate() {
        let size = child.size(mode);
        let pct = size as f64 / root_total.max(1) as f64 * 100.0;
        let keep = visible.len() < max_children && (depth == 0 || pct >= 1.5 || visible.len() < 3);
        if keep && size > 0 {
            visible.push((idx, child, size));
        } else if size > 0 {
            grouped_count += 1;
            grouped_size = grouped_size.saturating_add(size);
        }
    }

    let total_entries = visible.len() + usize::from(grouped_count > 0);
    for (pos, (idx, child, size)) in visible.into_iter().enumerate() {
        let is_last = pos + 1 == total_entries;
        let pct = size as f64 / root_total.max(1) as f64 * 100.0;
        let is_heavy = pct >= 20.0;
        let is_thin = pct < 5.0;

        let branch = if is_heavy {
            if is_last { "┗━━━ " } else { "┣━━━ " }
        } else if is_thin {
            if is_last { "└··· " } else { "├··· " }
        } else if is_last {
            "└─── "
        } else {
            "├─── "
        };

        let mut child_nav = node_nav.to_vec();
        child_nav.push(idx);
        let suffix = if child.is_dir { "/" } else { "" };

        out.push(RootLine {
            prefix: prefix.to_string(),
            branch,
            label: format!("{}{suffix}", child.name),
            size,
            pct,
            nav_path: child_nav.clone(),
            is_dir: child.is_dir,
            is_grouped: false,
            is_heavy,
            is_thin,
        });

        // Grow deeper roots organically for heavier directories.
        let grow = child.is_dir && !child.children.is_empty() && ((depth == 0 && pct >= 4.0) || (depth == 1 && pct >= 12.0));
        if grow {
            let ext = if is_last {
                "     "
            } else if is_heavy {
                "┃    "
            } else if is_thin {
                "┆    "
            } else {
                "│    "
            };
            let next_prefix = format!("{prefix}{ext}");
            collect_root_lines(child, &child_nav, &next_prefix, depth + 1, root_total, mode, out);
        }
    }

    if grouped_count > 0 {
        let pct = grouped_size as f64 / root_total.max(1) as f64 * 100.0;
        out.push(RootLine {
            prefix: prefix.to_string(),
            branch: "└··· ",
            label: format!("+{grouped_count} small items"),
            size: grouped_size,
            pct,
            nav_path: node_nav.to_vec(),
            is_dir: false,
            is_grouped: true,
            is_heavy: false,
            is_thin: true,
        });
    }
}

fn draw_roots(frame: &mut Frame, app: &mut App, area: Rect) {
    let block = Block::default()
        .title(breadcrumb_title(app))
        .borders(Borders::TOP | Borders::BOTTOM);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let root_node = app.current_dir();
    let root_size = root_node.size(app.size_mode);
    let root_nav = app.nav_stack.clone();
    let root_name = if root_node.name.is_empty() {
        "/".to_string()
    } else {
        root_node.name.to_string()
    };

    let mut all_lines = Vec::new();
    collect_root_lines(
        root_node,
        &root_nav,
        " ",
        0,
        root_size.max(1),
        app.size_mode,
        &mut all_lines,
    );

    let avail_rows = inner.height.saturating_sub(1) as usize;
    let max_scroll = all_lines.len().saturating_sub(avail_rows);
    if app.root_scroll > max_scroll {
        app.root_scroll = max_scroll;
    }

    let mut rendered: Vec<Line> = Vec::with_capacity(inner.height as usize);
    // Trunk header line.
    rendered.push(Line::from(vec![
        Span::styled(
            " ◉ ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("{root_name}/  "),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            fmt_bytes(root_size),
            Style::default().fg(Color::Yellow),
        ),
    ]));

    let mut hit_rows = Vec::with_capacity(avail_rows);
    for (vis_idx, line) in all_lines
        .into_iter()
        .skip(app.root_scroll)
        .take(avail_rows)
        .enumerate()
    {
        let is_hovered = app.root_hover == Some(vis_idx);
        let row_y = inner.y + 1 + vis_idx as u16;
        let bg = if is_hovered {
            Style::default()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };

        let branch_color = if line.is_heavy {
            Color::White
        } else if line.is_thin {
            Color::DarkGray
        } else {
            Color::Gray
        };
        let name_color = if line.is_grouped {
            Color::DarkGray
        } else if line.is_dir {
            Color::Cyan
        } else {
            Color::Reset
        };

        let branch_style = if line.is_heavy {
            bg.fg(branch_color).add_modifier(Modifier::BOLD)
        } else {
            bg.fg(branch_color)
        };
        let label_style = if line.is_heavy || is_hovered {
            bg.fg(name_color).add_modifier(Modifier::BOLD)
        } else {
            bg.fg(name_color)
        };

        rendered.push(Line::from(vec![
            Span::styled(line.prefix, bg.fg(Color::DarkGray)),
            Span::styled(line.branch, branch_style),
            Span::styled(format!("{}  ", line.label), label_style),
            Span::styled(
                format!("{} ", fmt_bytes(line.size)),
                bg.fg(if line.is_grouped {
                    Color::DarkGray
                } else {
                    Color::Yellow
                }),
            ),
            Span::styled(
                format!("({:.1}%)", line.pct),
                bg.fg(Color::DarkGray),
            ),
        ]));

        hit_rows.push(RootRow {
            nav_path: line.nav_path,
            rect: Rect::new(inner.x, row_y, inner.width, 1),
            curve_cells: Vec::new(),
            is_dir: line.is_dir,
            is_grouped: line.is_grouped,
            label: line.label,
            size: line.size,
        });
    }

    frame.render_widget(Paragraph::new(rendered), inner);
    app.last_root_rows = hit_rows;
}

struct GraphNode {
    parent: Option<usize>,
    x_frac: f32,
    y_frac: f32,
    weight: f32,
    depth: u8,
    nav_path: Vec<usize>,
    label: String,
    size: u64,
    is_dir: bool,
    is_grouped: bool,
}

fn layout_root_graph(
    root_node: &crate::tree::Node,
    root_nav: &[usize],
    mode: crate::tree::SizeMode,
) -> Vec<GraphNode> {
    let root_size = root_node.size(mode).max(1);
    let root_label = if root_node.name.is_empty() {
        "/".to_string()
    } else {
        format!("{}/", root_node.name)
    };
    let mut nodes = vec![GraphNode {
        parent: None,
        x_frac: 0.50,
        y_frac: 0.09,
        weight: 1.0,
        depth: 0,
        nav_path: root_nav.to_vec(),
        label: root_label,
        size: root_size,
        is_dir: true,
        is_grouped: false,
    }];

    // Collect top depth-1 children (group the rest into a single twig).
    let max_l1 = 6usize;
    let mut l1_entries: Vec<(usize, &crate::tree::Node, u64)> = Vec::new();
    let mut l1_rest_count = 0usize;
    let mut l1_rest_size = 0u64;
    for (i, ch) in root_node.children.iter().enumerate() {
        let s = ch.size(mode);
        if s == 0 {
            continue;
        }
        if l1_entries.len() < max_l1 {
            l1_entries.push((i, ch, s));
        } else {
            l1_rest_count += 1;
            l1_rest_size = l1_rest_size.saturating_add(s);
        }
    }

    let total_l1 = l1_entries.len() + usize::from(l1_rest_count > 0);
    if total_l1 == 0 {
        return nodes;
    }

    let x_margin = 0.08f32;
    let x_span = 1.0 - 2.0 * x_margin;
    let l1_step = if total_l1 == 1 {
        0.0
    } else {
        x_span / (total_l1 as f32 - 1.0)
    };

    // Allocate horizontal breathing room weighted by sqrt(size) so huge roots dominate immediately.
    let mut raw_w: Vec<f32> = l1_entries
        .iter()
        .map(|(_, _, s)| (*s as f32 / root_size as f32).sqrt().max(0.18))
        .collect();
    if l1_rest_count > 0 {
        raw_w.push((l1_rest_size as f32 / root_size as f32).sqrt().max(0.16));
    }
    let w_sum: f32 = raw_w.iter().sum::<f32>().max(0.001);
    let mut x_centers = Vec::with_capacity(total_l1);
    let mut acc = 0.0f32;
    for w in &raw_w {
        let share = w / w_sum;
        x_centers.push(x_margin + (acc + share * 0.5) * x_span);
        acc += share;
    }

    let mut l2_global_idx = 0usize;
    for (pos, (idx, child, size)) in l1_entries.into_iter().enumerate() {
        let x = if total_l1 == 1 { 0.50 } else { x_centers[pos] };
        // Slight vertical stagger so depth-1 roots look organic and never crowd.
        let l1_y = if pos % 2 == 0 { 0.40 } else { 0.47 };
        let weight = (size as f32 / root_size as f32).clamp(0.01, 1.0);
        let mut child_nav = root_nav.to_vec();
        child_nav.push(idx);
        let suffix = if child.is_dir { "/" } else { "" };
        let l1_idx = nodes.len();
        nodes.push(GraphNode {
            parent: Some(0),
            x_frac: x,
            y_frac: l1_y,
            weight,
            depth: 1,
            nav_path: child_nav.clone(),
            label: format!("{}{suffix}", child.name),
            size,
            is_dir: child.is_dir,
            is_grouped: false,
        });

        // Expand depth-2 roots downward beneath heavier directories.
        if child.is_dir && !child.children.is_empty() && weight >= 0.05 {
            let max_l2 = if weight >= 0.20 { 3 } else { 2 };
            let mut l2_entries: Vec<(usize, &crate::tree::Node, u64)> = Vec::new();
            let mut l2_rest_count = 0usize;
            let mut l2_rest_size = 0u64;
            for (j, gc) in child.children.iter().enumerate() {
                let gs = gc.size(mode);
                if gs == 0 {
                    continue;
                }
                if l2_entries.len() < max_l2 {
                    l2_entries.push((j, gc, gs));
                } else {
                    l2_rest_count += 1;
                    l2_rest_size = l2_rest_size.saturating_add(gs);
                }
            }
            let total_l2 = l2_entries.len() + usize::from(l2_rest_count > 0);
            let band_half = (l1_step * 0.44).max(0.06);
            let l2_step = if total_l2 <= 1 {
                0.0
            } else {
                (band_half * 2.0) / (total_l2 as f32 - 1.0)
            };
            let l2_tiers: [f32; 3] = [0.68, 0.79, 0.90];
            for (p2, (j, gc, gs)) in l2_entries.into_iter().enumerate() {
                let gx = if total_l2 <= 1 {
                    x
                } else {
                    (x - band_half + p2 as f32 * l2_step).clamp(0.05, 0.95)
                };
                let gy = l2_tiers[l2_global_idx % l2_tiers.len()];
                l2_global_idx += 1;
                let gw = (gs as f32 / root_size as f32).clamp(0.008, 1.0);
                let mut gnav = child_nav.clone();
                gnav.push(j);
                let gsuf = if gc.is_dir { "/" } else { "" };
                nodes.push(GraphNode {
                    parent: Some(l1_idx),
                    x_frac: gx,
                    y_frac: gy,
                    weight: gw,
                    depth: 2,
                    nav_path: gnav,
                    label: format!("{}{gsuf}", gc.name),
                    size: gs,
                    is_dir: gc.is_dir,
                    is_grouped: false,
                });
            }
            if l2_rest_count > 0 {
                let gx = (x + band_half).clamp(0.05, 0.95);
                let gy = l2_tiers[l2_global_idx % l2_tiers.len()];
                l2_global_idx += 1;
                nodes.push(GraphNode {
                    parent: Some(l1_idx),
                    x_frac: gx,
                    y_frac: gy,
                    weight: (l2_rest_size as f32 / root_size as f32).clamp(0.005, 1.0),
                    depth: 2,
                    nav_path: child_nav,
                    label: format!("+{l2_rest_count}"),
                    size: l2_rest_size,
                    is_dir: false,
                    is_grouped: true,
                });
            }
        }
    }

    if l1_rest_count > 0 {
        nodes.push(GraphNode {
            parent: Some(0),
            x_frac: *x_centers.last().unwrap_or(&0.92),
            y_frac: if total_l1 % 2 == 0 { 0.40 } else { 0.47 },
            weight: (l1_rest_size as f32 / root_size as f32).clamp(0.005, 1.0),
            depth: 1,
            nav_path: root_nav.to_vec(),
            label: format!("+{l1_rest_count}"),
            size: l1_rest_size,
            is_dir: false,
            is_grouped: true,
        });
    }

    nodes
}

fn draw_roots_braille(frame: &mut Frame, app: &mut App, area: Rect) {
    let block = Block::default()
        .title(breadcrumb_title(app))
        .borders(Borders::TOP | Borders::BOTTOM);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width < 24 || inner.height < 8 {
        draw_roots(frame, app, area);
        return;
    }

    let root_node = app.current_dir();
    let nodes = layout_root_graph(root_node, &app.nav_stack, app.size_mode);
    let hovered = app.root_hover;

    // Highlight the full root chain from trunk down to the hovered node.
    let mut lit = vec![false; nodes.len()];
    if let Some(mut cur) = hovered.filter(|&i| i < nodes.len()) {
        lit[cur] = true;
        while let Some(p) = nodes[cur].parent {
            lit[p] = true;
            cur = p;
        }
    }

    // Pure monochrome vertical Bézier root canvas (2x4 Braille sub-pixels per cell).
    let canvas = Canvas::default()
        .marker(Marker::Braille)
        .x_bounds([0.0, 1.0])
        .y_bounds([0.0, 1.0])
        .paint(|ctx| {
            for (idx, node) in nodes.iter().enumerate() {
                let Some(p_idx) = node.parent else {
                    continue;
                };
                let parent = &nodes[p_idx];
                // Canvas y=0 is bottom, y=1 is top -> flip y_frac.
                let x0 = parent.x_frac as f64;
                let y0 = 1.0 - parent.y_frac as f64;
                let x3 = node.x_frac as f64;
                let y3 = 1.0 - node.y_frac as f64;
                let mid_y = y0 + (y3 - y0) * 0.55;
                let is_lit = lit[idx];
                let is_huge = node.weight >= 0.25;
                let is_mid = node.weight >= 0.08 && !is_huge;
                let is_tiny = node.is_grouped || node.weight < 0.02;

                let any_hovered = hovered.is_some();
                let color = if is_lit {
                    Color::Blue
                } else if any_hovered || is_tiny {
                    Color::DarkGray
                } else if is_huge {
                    Color::White
                } else {
                    Color::Gray
                };

                // Root shape & density scale organically with file/dir share.
                let offsets: &[f64] = if is_lit || is_huge {
                    &[-0.005, 0.0, 0.005]
                } else if is_mid {
                    &[-0.0025, 0.0025]
                } else {
                    &[0.0]
                };

                let wobble = if !is_huge && !is_mid && !node.is_grouped {
                    0.010
                } else {
                    0.0
                };
                let segs = 26usize;
                for &ox in offsets {
                    let mut prev = (x0 + ox, y0);
                    for s in 1..=segs {
                        let t = s as f64 / segs as f64;
                        let u = 1.0 - t;
                        let sway = wobble * (t * std::f64::consts::TAU).sin() * u;
                        let x = u * u * u * x0
                            + 3.0 * u * u * t * x0
                            + 3.0 * u * t * t * x3
                            + t * t * t * x3
                            + ox
                            + sway;
                        let y = u * u * u * y0
                            + 3.0 * u * u * t * mid_y
                            + 3.0 * u * t * t * mid_y
                            + t * t * t * y3;
                        // Tiny/grouped twigs render dashed so they feel light and feathery.
                        if !is_tiny || s % 2 == 1 {
                            ctx.draw(&CanvasLine {
                                x1: prev.0,
                                y1: prev.1,
                                x2: x,
                                y2: y,
                                color,
                            });
                        }
                        prev = (x, y);
                    }
                }
            }

            // Node markers scaled by size share.
            let any_hovered = hovered.is_some();
            for (idx, node) in nodes.iter().enumerate() {
                let x = node.x_frac as f64;
                let y = 1.0 - node.y_frac as f64;
                let color = if lit[idx] {
                    Color::Blue
                } else if any_hovered || node.is_grouped || node.weight < 0.02 {
                    Color::DarkGray
                } else if node.weight >= 0.25 || node.depth == 0 {
                    Color::White
                } else {
                    Color::Gray
                };
                if lit[idx] || node.depth == 0 || node.weight >= 0.25 {
                    let d = 0.006;
                    ctx.draw(&Points {
                        coords: &[
                            (x, y),
                            (x - d, y),
                            (x + d, y),
                            (x, y - d),
                            (x, y + d),
                        ],
                        color,
                    });
                } else if node.weight >= 0.08 {
                    let d = 0.0035;
                    ctx.draw(&Points {
                        coords: &[(x - d, y), (x + d, y)],
                        color,
                    });
                } else {
                    ctx.draw(&Points {
                        coords: &[(x, y)],
                        color,
                    });
                }
            }
        });
    frame.render_widget(canvas, inner);

    // Overlay crisp native-font labels + compact monochrome size tags.
    let root_total = root_node.size(app.size_mode).max(1) as f64;
    let mut hit_rows = Vec::with_capacity(nodes.len());
    for (idx, node) in nodes.iter().enumerate() {
        let cx_col = inner.x + ((node.x_frac * inner.width as f32).round() as u16).min(inner.width - 1);
        let cy_row = inner.y + ((node.y_frac * inner.height as f32).round() as u16).min(inner.height - 1);
        let label_row = if node.depth == 0 {
            cy_row.saturating_sub(1).max(inner.y)
        } else {
            (cy_row + 1).min(inner.bottom().saturating_sub(1))
        };

        let max_label_w = match node.depth {
            0 => inner.width as usize,
            1 => 14,
            _ => 11,
        };
        let label_text = if node.depth == 0 {
            format!("{}  {}", node.label, fmt_bytes(node.size))
        } else {
            node.label.chars().take(max_label_w).collect()
        };
        let shown_w = label_text.chars().count() as u16;
        let label_x = cx_col
            .saturating_sub(shown_w / 2)
            .max(inner.x)
            .min(inner.right().saturating_sub(shown_w));

        let pct = node.size as f64 / root_total * 100.0;
        let is_big = node.weight >= 0.20;
        let is_small = node.is_grouped || node.weight < 0.05;
        let any_hovered = hovered.is_some();
        let fg = if lit[idx] {
            Color::White
        } else if any_hovered || is_small {
            Color::DarkGray
        } else if node.depth == 0 || is_big {
            Color::White
        } else {
            Color::Gray
        };
        let style = if lit[idx] {
            Style::default()
                .fg(Color::Blue)
                .add_modifier(Modifier::BOLD)
        } else if !any_hovered && (node.depth == 0 || is_big) {
            Style::default().fg(fg).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(fg)
        };
        frame.render_widget(
            Paragraph::new(Span::styled(label_text, style)),
            Rect::new(label_x, label_row, shown_w, 1),
        );

        let mut max_hit_row = cy_row.max(label_row);
        let mut hit_x = label_x.min(cx_col.saturating_sub(1));
        let mut hit_r = (label_x + shown_w).max(cx_col + 2).min(inner.right());

        // Second subtle monochrome line showing size + share below depth 1/2 nodes.
        if node.depth > 0 {
            let size_row = label_row + 1;
            if size_row < inner.bottom() {
                let size_text = if node.depth == 1 {
                    format!("{} · {pct:.0}%", fmt_bytes(node.size))
                } else {
                    fmt_bytes(node.size)
                };
                let size_w = size_text.chars().count() as u16;
                let size_x = cx_col
                    .saturating_sub(size_w / 2)
                    .max(inner.x)
                    .min(inner.right().saturating_sub(size_w));
                let size_style = if lit[idx] {
                    Style::default().fg(Color::White).add_modifier(Modifier::BOLD)
                } else if !any_hovered && is_big {
                    Style::default().fg(Color::Gray).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::DarkGray)
                };
                frame.render_widget(
                    Paragraph::new(Span::styled(size_text, size_style)),
                    Rect::new(size_x, size_row, size_w, 1),
                );
                max_hit_row = max_hit_row.max(size_row);
                hit_x = hit_x.min(size_x);
                hit_r = hit_r.max((size_x + size_w).min(inner.right()));

                // Slim 12-char weight bar using shade contrast (bright fill vs dim track).
                if node.depth == 1 && !node.is_grouped && size_row + 1 < inner.bottom() {
                    let bar_w = 12usize;
                    let filled = ((pct / 100.0) * bar_w as f64).round() as usize;
                    let filled = filled.max(usize::from(pct > 0.0)).min(bar_w);
                    let filled_str = "═".repeat(filled);
                    let empty_str = "─".repeat(bar_w.saturating_sub(filled));
                    let bar_x = cx_col
                        .saturating_sub(bar_w as u16 / 2)
                        .max(inner.x)
                        .min(inner.right().saturating_sub(bar_w as u16));
                    let fill_style = if lit[idx] {
                        Style::default().fg(Color::Blue).add_modifier(Modifier::BOLD)
                    } else if any_hovered {
                        Style::default().fg(Color::DarkGray)
                    } else if is_big {
                        Style::default().fg(Color::Blue).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(Color::Blue)
                    };
                    frame.render_widget(
                        Paragraph::new(Line::from(vec![
                            Span::styled(filled_str, fill_style),
                            Span::styled(empty_str, Style::default().fg(Color::DarkGray)),
                        ])),
                        Rect::new(bar_x, size_row + 1, bar_w as u16, 1),
                    );
                    max_hit_row = max_hit_row.max(size_row + 1);
                    hit_x = hit_x.min(bar_x);
                    hit_r = hit_r.max((bar_x + bar_w as u16).min(inner.right()));
                }
            }
        }

        let hit_y = cy_row.min(label_row);
        let hit_h = (max_hit_row - hit_y) + 1;

        // Sample terminal cells along the incoming Bézier root curve for hover/click.
        let mut curve_cells = Vec::new();
        if let Some(p_idx) = node.parent {
            let parent = &nodes[p_idx];
            let x0 = parent.x_frac;
            let y0 = parent.y_frac;
            let x3 = node.x_frac;
            let y3 = node.y_frac;
            let mid_y = y0 + (y3 - y0) * 0.55;
            for s in 1..=24usize {
                let t = s as f32 / 24.0;
                let u = 1.0 - t;
                let bx = u * u * u * x0 + 3.0 * u * u * t * x0 + 3.0 * u * t * t * x3 + t * t * t * x3;
                let by = u * u * u * y0 + 3.0 * u * u * t * mid_y + 3.0 * u * t * t * mid_y + t * t * t * y3;
                let c = inner.x + ((bx * inner.width as f32).round() as u16).min(inner.width - 1);
                let r = inner.y + ((by * inner.height as f32).round() as u16).min(inner.height - 1);
                if curve_cells.last() != Some(&(c, r)) {
                    curve_cells.push((c, r));
                }
            }
        }

        hit_rows.push(RootRow {
            nav_path: node.nav_path.clone(),
            rect: Rect::new(hit_x, hit_y, hit_r.saturating_sub(hit_x), hit_h),
            curve_cells,
            is_dir: node.is_dir,
            is_grouped: node.is_grouped,
            label: node.label.clone(),
            size: node.size,
        });
    }

    app.last_root_rows = hit_rows;
}

fn draw_top_files(frame: &mut Frame, app: &mut App, area: Rect) {
    let block = Block::default()
        .title(format!(" top files in {} ", app.current_path().display()))
        .borders(Borders::TOP | Borders::BOTTOM);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let rows = inner.height as usize;
    app.ensure_scroll(rows);

    if app.top_files.is_empty() {
        frame.render_widget(
            Paragraph::new(" (no files found)").style(Style::default().fg(Color::DarkGray)),
            inner,
        );
        return;
    }

    let total = app.current_dir().size(app.size_mode).max(1);
    let bar_width = 14usize;
    let mut lines: Vec<Line> = Vec::with_capacity(rows);

    for (idx, hit) in app
        .top_files
        .iter()
        .enumerate()
        .skip(app.scroll)
        .take(rows)
    {
        let size = hit.size(app.size_mode);
        let pct = (size as f64 / total as f64 * 100.0).clamp(0.0, 100.0);
        let filled = ((pct / 100.0) * bar_width as f64).round() as usize;
        let filled = filled.max(usize::from(pct > 0.0)).min(bar_width);
        let filled_str = "═".repeat(filled);
        let empty_str = "─".repeat(bar_width.saturating_sub(filled));

        let is_selected = idx == app.selected;
        let base_style = if is_selected {
            Style::default()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        let fill_color = Color::Blue;

        lines.push(Line::from(vec![
            Span::styled(format!(" {:>3}. ", idx + 1), base_style.fg(Color::DarkGray)),
            Span::styled(
                format!("{:>9} ", fmt_bytes(size)),
                base_style.fg(Color::Yellow),
            ),
            Span::styled(format!("{pct:5.1}% "), base_style.fg(Color::Gray)),
            Span::styled(filled_str, base_style.fg(fill_color)),
            Span::styled(empty_str, base_style.fg(Color::DarkGray)),
            Span::styled("  ", base_style),
            Span::styled(&hit.rel_path, base_style.fg(Color::White)),
        ]));
    }

    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_extensions(frame: &mut Frame, app: &mut App, area: Rect) {
    let block = Block::default()
        .title(format!(" file types in {} ", app.current_path().display()))
        .borders(Borders::TOP | Borders::BOTTOM);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let rows = inner.height as usize;
    app.ensure_scroll(rows);

    if app.ext_stats.is_empty() {
        frame.render_widget(
            Paragraph::new(" (no files found)").style(Style::default().fg(Color::DarkGray)),
            inner,
        );
        return;
    }

    let total: u64 = app
        .ext_stats
        .iter()
        .map(|s| s.total_size)
        .sum::<u64>()
        .max(1);
    let bar_width = 14usize;
    let mut lines: Vec<Line> = Vec::with_capacity(rows);

    for (idx, stat) in app
        .ext_stats
        .iter()
        .enumerate()
        .skip(app.scroll)
        .take(rows)
    {
        let pct = (stat.total_size as f64 / total as f64 * 100.0).clamp(0.0, 100.0);
        let filled = ((pct / 100.0) * bar_width as f64).round() as usize;
        let filled = filled.max(usize::from(pct > 0.0)).min(bar_width);
        let filled_str = "═".repeat(filled);
        let empty_str = "─".repeat(bar_width.saturating_sub(filled));

        let is_selected = idx == app.selected;
        let base_style = if is_selected {
            Style::default()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        let label = if stat.ext == "(no ext)" {
            stat.ext.clone()
        } else {
            format!(".{}", stat.ext)
        };

        lines.push(Line::from(vec![
            Span::styled(
                format!(" {:>9} ", fmt_bytes(stat.total_size)),
                base_style.fg(Color::Yellow),
            ),
            Span::styled(format!("{pct:5.1}% "), base_style.fg(Color::Gray)),
            Span::styled(filled_str, base_style.fg(Color::Blue)),
            Span::styled(empty_str, base_style.fg(Color::DarkGray)),
            Span::styled("  ", base_style),
            Span::styled(format!("{label:<14} "), base_style.fg(Color::Cyan)),
            Span::styled(
                format!("({} files)", stat.count),
                base_style.fg(Color::DarkGray),
            ),
        ]));
    }

    frame.render_widget(Paragraph::new(lines), inner);
}

fn key_hint<'a>(spans: &mut Vec<Span<'a>>, key: &'a str, label: &'a str, first: bool) {
    if !first {
        spans.push(Span::styled("  ·  ", Style::default().fg(Color::DarkGray)));
    }
    spans.push(Span::styled(
        key,
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    ));
    spans.push(Span::raw(" "));
    spans.push(Span::styled(label, Style::default().fg(Color::Gray)));
}

fn draw_footer(frame: &mut Frame, app: &App, area: Rect) {
    let keys = if app.searching {
        Line::from(vec![
            Span::styled(
                " /",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                &app.search_query,
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "  ·  ←→ edit · >100M / .ext · Enter keep · Esc clear",
                Style::default().fg(Color::DarkGray),
            ),
        ])
    } else if app.is_search_active() {
        let mut r = vec![Span::raw(" ")];
        key_hint(&mut r, "↑↓", "move", true);
        key_hint(&mut r, "Enter", "open", false);
        key_hint(&mut r, "g", "locate", false);
        key_hint(&mut r, "/", "edit", false);
        key_hint(&mut r, "Esc", "clear", false);
        key_hint(&mut r, "?", "help", false);
        Line::from(r)
    } else {
        let mut r = vec![Span::raw(" ")];
        key_hint(&mut r, "Enter", "open", true);
        key_hint(&mut r, "Bs/b", "back", false);
        key_hint(&mut r, "/", "search", false);
        key_hint(&mut r, "t", "roots/list", false);
        if app.view_mode == ViewMode::Roots || app.view_mode == ViewMode::Treemap {
            key_hint(&mut r, "v", "style", false);
        }
        key_hint(&mut r, "g", "locate", false);
        key_hint(&mut r, "s", "shell", false);
        key_hint(&mut r, "d", "delete", false);
        key_hint(&mut r, "q", "quit", false);
        key_hint(&mut r, "?", "help", false);
        Line::from(r)
    };

    let status_line = if app.is_search_active() {
        let shown = app.search_results.len();
        let total = app.search_total_matches;
        let count_info = if total > shown {
            format!("showing {shown} of {total}")
        } else {
            format!("{total} matches")
        };
        Line::from(Span::styled(
            format!(" global search: '{}' ({count_info})", app.search_query),
            Style::default().fg(Color::Yellow),
        ))
    } else if app.view_mode == ViewMode::Extensions {
        Line::from(Span::styled(
            format!(
                " {} file types · Enter search .ext · e/b back",
                app.ext_stats.len()
            ),
            Style::default().fg(Color::Yellow),
        ))
    } else if app.view_mode == ViewMode::TopFiles {
        let shown = app.top_files.len();
        let total = app.top_files_total;
        let info = if total > shown {
            format!("top {shown} of {total} files")
        } else {
            format!("{total} files")
        };
        Line::from(Span::styled(
            format!(" {info} · Enter preview · g locate · f/b back"),
            Style::default().fg(Color::Yellow),
        ))
    } else if app.view_mode == ViewMode::Roots {
        if let Some(idx) = app.root_hover {
            if let Some(row) = app.last_root_rows.get(idx) {
                Line::from(Span::styled(
                    format!(" {}", app.root_display_path(row)),
                    Style::default().fg(Color::Yellow),
                ))
            } else {
                Line::from("")
            }
        } else {
            Line::from(Span::styled(
                " click branch to zoom/preview · right-click back · ━━ heavy  ── mid  ·· small",
                Style::default().fg(Color::DarkGray),
            ))
        }
    } else if app.view_mode == ViewMode::Treemap && app.selected == GROUPED_TILE_INDEX {
        Line::from(Span::styled(
            " +small items · click or press Enter to open full list",
            Style::default().fg(Color::Yellow),
        ))
    } else if let Some(ref msg) = app.status {
        Line::from(Span::styled(
            format!(" {msg}"),
            Style::default().fg(Color::Yellow),
        ))
    } else if let Some(sel) = app.current_dir().children.get(app.selected) {
        let mut p = app.current_path();
        p.push(&*sel.name);
        Line::from(Span::styled(
            format!(" {}", p.to_string_lossy()),
            Style::default().fg(Color::DarkGray),
        ))
    } else {
        Line::from("")
    };

    frame.render_widget(Paragraph::new(vec![status_line, keys]), area);

    if app.searching && area.height >= 2 {
        let prefix_cols = 2u16; // " /"
        let cursor_cols = app.search_cursor as u16;
        let x = (area.x + prefix_cols + cursor_cols).min(area.right().saturating_sub(1));
        frame.set_cursor_position((x, area.y + 1));
    }
}

fn draw_delete_modal(frame: &mut Frame, name: &str, is_dir: bool) {
    let area = centered_rect(60, 7, frame.area());
    frame.render_widget(Clear, area);

    let kind = if is_dir { "directory (recursively)" } else { "file" };
    let text = vec![
        Line::from(""),
        Line::from(vec![
            Span::raw("Delete "),
            Span::styled(kind, Style::default().fg(Color::Red)),
            Span::raw("?"),
        ]),
        Line::from(Span::styled(
            name,
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(" y ", Style::default().fg(Color::Black).bg(Color::Red)),
            Span::raw(" confirm   "),
            Span::styled(" n / Esc ", Style::default().fg(Color::Black).bg(Color::Gray)),
            Span::raw(" cancel"),
        ]),
    ];

    let block = Block::default()
        .title(" Confirm Delete ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Red));
    frame.render_widget(Paragraph::new(text).block(block), area);
}

fn help_row(key: &'static str, desc: &'static str) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!("  {key:<14}"),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(desc, Style::default().fg(Color::Reset)),
    ])
}

fn draw_help_modal(frame: &mut Frame) {
    let area = centered_rect(64, 21, frame.area());
    frame.render_widget(Clear, area);

    let section = |title: &'static str| {
        Line::from(Span::styled(
            format!(" {title}"),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ))
    };

    let text = vec![
        section("Navigation"),
        help_row("↑↓ / j / k", "move selection (arrows spatial in TREEMAP)"),
        help_row("Enter / l", "open directory / preview file / expand +N"),
        help_row("Bs / b / rclick", "go back (above $HOME requires sudo)"),
        help_row("g", "locate search/top-file result in its folder"),
        Line::from(""),
        section("Views"),
        help_row("t", "toggle LIST ↔ visual view (ROOTS / TREEMAP)"),
        help_row("v", "switch visual style (ROOTS ↔ TREEMAP)"),
        help_row("f", "top 200 largest files"),
        help_row("e", "file types / extension stats"),
        Line::from(""),
        section("Actions & Search"),
        help_row("/", "global search (e.g. >100M <=1G .log)"),
        help_row("o", "cycle sort (size / name / items)"),
        help_row("m", "toggle size mode (disk / apparent)"),
        help_row("d / Delete", "delete permanently (with confirmation)"),
        help_row("s / c", "open shell here / copy full path"),
        help_row("r / w / q", "rescan / save JSON snapshot / quit"),
        Line::from(Span::styled(
            " Press ?, Esc, q, or click to close",
            Style::default().fg(Color::DarkGray),
        )),
    ];

    let block = Block::default()
        .title(" dskra — Shortcuts ")
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::Cyan));
    frame.render_widget(Paragraph::new(text).block(block), area);
}

fn draw_preview_modal(
    frame: &mut Frame,
    title: &str,
    lines: &[String],
    scroll: usize,
    is_binary: bool,
    truncated: bool,
    file_size: u64,
) {
    let outer = frame.area();
    let w = (outer.width * 88 / 100).max(40).min(outer.width);
    let h = (outer.height * 84 / 100).max(10).min(outer.height);
    let area = Rect::new(
        outer.x + (outer.width.saturating_sub(w)) / 2,
        outer.y + (outer.height.saturating_sub(h)) / 2,
        w,
        h,
    );
    frame.render_widget(Clear, area);

    let trunc_label = if truncated { " [first 1 MiB]" } else { "" };
    let header_title = format!(" {title} ({}){trunc_label} ", fmt_bytes(file_size));
    let block = Block::default()
        .title(header_title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if is_binary {
        let info = vec![
            Line::from(""),
            Line::from(Span::styled(
                " Binary file — preview disabled.",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(format!(" Size: {}", fmt_bytes(file_size))),
            Line::from(""),
            Line::from(Span::styled(
                " Press Esc, q, or right-click to close.",
                Style::default().fg(Color::DarkGray),
            )),
        ];
        frame.render_widget(Paragraph::new(info), inner);
        return;
    }

    let body_rows = inner.height.saturating_sub(1) as usize;
    let mut visible_lines: Vec<Line> = Vec::with_capacity(inner.height as usize);
    for (idx, line) in lines.iter().enumerate().skip(scroll).take(body_rows) {
        visible_lines.push(Line::from(vec![
            Span::styled(
                format!("{:>5} ", idx + 1),
                Style::default().fg(Color::DarkGray),
            ),
            Span::raw(line.as_str()),
        ]));
    }
    if lines.is_empty() {
        visible_lines.push(Line::from(Span::styled(
            " (empty file)",
            Style::default().fg(Color::DarkGray),
        )));
    }
    while visible_lines.len() < body_rows {
        visible_lines.push(Line::from(""));
    }
    let hint = format!(
        " line {}/{}  |  ↑↓/scroll move  PgUp/PgDn jump  Esc/q/right-click close",
        (scroll + 1).min(lines.len().max(1)),
        lines.len()
    );
    visible_lines.push(Line::from(Span::styled(
        hint,
        Style::default().fg(Color::Black).bg(Color::Cyan),
    )));

    frame.render_widget(Paragraph::new(visible_lines), inner);
}

fn centered_rect(percent_x: u16, height: u16, area: Rect) -> Rect {
    let w = (area.width * percent_x / 100).max(30).min(area.width);
    let h = height.min(area.height);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect::new(x, y, w, h)
}
