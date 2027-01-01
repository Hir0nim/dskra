use ratatui::layout::Rect;

pub const GROUPED_TILE_INDEX: usize = usize::MAX;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreemapTile {
    pub child_index: usize,
    pub rect: Rect,
}

/// Keeps up to `max_visible` largest items (plus anything >= `min_pct` within that cap)
/// and collapses remaining tiny items into `(grouped_count, grouped_size)`.
pub fn group_small_items(
    items: &[(usize, u64)],
    max_visible: usize,
    min_pct: f64,
) -> (Vec<(usize, u64)>, usize, u64) {
    let mut active: Vec<(usize, u64)> = items.iter().copied().filter(|&(_, v)| v > 0).collect();
    if active.is_empty() {
        return (Vec::new(), 0, 0);
    }
    active.sort_by(|a, b| b.1.cmp(&a.1));
    let total: u64 = active.iter().map(|&(_, v)| v).sum();
    if total == 0 {
        return (Vec::new(), 0, 0);
    }

    let mut visible = Vec::new();
    let mut grouped_count = 0usize;
    let mut grouped_size = 0u64;

    for (idx, val) in active {
        let pct = val as f64 / total as f64 * 100.0;
        let keep = visible.len() < max_visible && (pct >= min_pct || visible.len() < 8);
        if keep {
            visible.push((idx, val));
        } else {
            grouped_count += 1;
            grouped_size = grouped_size.saturating_add(val);
        }
    }

    // Don't replace a single remaining item with "+1 small items".
    if grouped_count == 1 {
        let last = items
            .iter()
            .copied()
            .filter(|&(_, v)| v > 0)
            .min_by_key(|&(_, v)| v);
        if let Some(item) = last {
            visible.push(item);
            return (visible, 0, 0);
        }
    }

    (visible, grouped_count, grouped_size)
}

/// Computes a slice-and-dice / balanced treemap layout for `(child_index, value)` pairs
/// inside `area`. Entries with value 0 are skipped.
pub fn layout_treemap(area: Rect, items: &[(usize, u64)]) -> Vec<TreemapTile> {
    let mut active: Vec<(usize, u64)> = items.iter().copied().filter(|&(_, v)| v > 0).collect();
    if active.is_empty() || area.width == 0 || area.height == 0 {
        return Vec::new();
    }
    active.sort_by(|a, b| b.1.cmp(&a.1));

    let total: u64 = active.iter().map(|&(_, v)| v).sum();
    let mut out = Vec::with_capacity(active.len());
    subdivide(area, &active, total, &mut out);
    out
}

fn subdivide(area: Rect, items: &[(usize, u64)], total: u64, out: &mut Vec<TreemapTile>) {
    if items.is_empty() || area.width == 0 || area.height == 0 || total == 0 {
        return;
    }
    if items.len() == 1 {
        out.push(TreemapTile {
            child_index: items[0].0,
            rect: area,
        });
        return;
    }

    // Split items near 50% of total weight so tiles stay compact and readable.
    let half = total / 2;
    let mut acc = 0u64;
    let mut split = 1;
    for (i, &(_, v)) in items.iter().enumerate() {
        acc = acc.saturating_add(v);
        if acc >= half && i + 1 < items.len() {
            split = i + 1;
            break;
        }
    }
    let left_items = &items[..split];
    let right_items = &items[split..];
    let left_total: u64 = left_items.iter().map(|&(_, v)| v).sum();
    let right_total = total.saturating_sub(left_total);

    // Character cells are roughly twice as tall as they are wide.
    let split_horizontally = (area.width as f64) >= (area.height as f64) * 2.0;

    if split_horizontally && area.width >= 2 {
        let ratio = left_total as f64 / total as f64;
        let lw = ((area.width as f64 * ratio).round() as u16)
            .clamp(1, area.width.saturating_sub(1));
        let left_area = Rect::new(area.x, area.y, lw, area.height);
        let right_area = Rect::new(area.x + lw, area.y, area.width - lw, area.height);
        subdivide(left_area, left_items, left_total, out);
        subdivide(right_area, right_items, right_total, out);
    } else if area.height >= 2 {
        let ratio = left_total as f64 / total as f64;
        let lh = ((area.height as f64 * ratio).round() as u16)
            .clamp(1, area.height.saturating_sub(1));
        let top_area = Rect::new(area.x, area.y, area.width, lh);
        let bottom_area = Rect::new(area.x, area.y + lh, area.width, area.height - lh);
        subdivide(top_area, left_items, left_total, out);
        subdivide(bottom_area, right_items, right_total, out);
    } else if area.width >= 2 {
        let ratio = left_total as f64 / total as f64;
        let lw = ((area.width as f64 * ratio).round() as u16)
            .clamp(1, area.width.saturating_sub(1));
        let left_area = Rect::new(area.x, area.y, lw, area.height);
        let right_area = Rect::new(area.x + lw, area.y, area.width - lw, area.height);
        subdivide(left_area, left_items, left_total, out);
        subdivide(right_area, right_items, right_total, out);
    } else {
        out.push(TreemapTile {
            child_index: items[0].0,
            rect: area,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_tiny_items_into_single_summary() {
        let mut items: Vec<(usize, u64)> = (0..30).map(|i| (i, if i < 3 { 400 } else { 10 })).collect();
        let (vis, count, size) = group_small_items(&items, 12, 1.5);
        assert_eq!(vis.len(), 8);
        assert_eq!(count, 22);
        assert_eq!(size, 220);

        // Single leftover item is kept as-is instead of "+1 small items".
        items.truncate(9);
        let (vis2, count2, size2) = group_small_items(&items, 8, 50.0);
        assert_eq!(vis2.len(), 9);
        assert_eq!(count2, 0);
        assert_eq!(size2, 0);
    }

    #[test]
    fn treemap_tiles_stay_within_bounds() {
        let area = Rect::new(0, 0, 80, 24);
        let items = vec![(0, 500), (1, 300), (2, 150), (3, 50), (4, 0)];
        let tiles = layout_treemap(area, &items);

        assert_eq!(tiles.len(), 4);
        for t in &tiles {
            assert!(t.rect.width > 0 && t.rect.height > 0);
            assert!(t.rect.right() <= area.right());
            assert!(t.rect.bottom() <= area.bottom());
        }
    }
}
