//! Tab-bar geometry shared by the renderer and the app's mouse
//! hit-testing, so drawn tabs and click targets cannot drift.
//!
//! Each tab is `" " + label + " " + marker + " "` — `label_width + 4`
//! cells, with the marker (`●` dirty / `×` close) at column
//! `label_width + 2` of the tab. Positions are relative to the left
//! edge of the tab bar.

/// Blank cells between neighbouring tabs.
pub const TAB_GAP: usize = 1;

/// One open document as shown in the tab bar.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TabItem {
    /// Display label (file name), already truncated by the app.
    pub label: String,
    /// Terminal-cell width of `label`.
    pub label_width: usize,
    /// Unsaved changes (drawn as `●` instead of `×`).
    pub dirty: bool,
    /// The tab of the document being edited.
    pub active: bool,
}

/// Where one tab sits in the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TabSlot {
    /// Index into the tab list.
    pub index: usize,
    /// Left cell (relative to the bar).
    pub x: usize,
    /// Cells actually visible (the last tab may be clipped).
    pub width: usize,
    /// Cell of the close/dirty marker, when it is visible.
    pub marker_x: Option<usize>,
}

impl TabItem {
    /// Full (unclipped) width of this tab in cells.
    #[must_use]
    pub const fn full_width(&self) -> usize {
        self.label_width + 4
    }
}

/// Lays `items` out in a bar `width` cells wide. The window scrolls so
/// the active tab is always fully visible (when it fits at all); tabs
/// before it are dropped from the left as needed.
#[must_use]
pub fn tab_layout(items: &[TabItem], width: usize) -> Vec<TabSlot> {
    if items.is_empty() || width == 0 {
        return Vec::new();
    }
    let active = items.iter().position(|item| item.active).unwrap_or(0);
    // Smallest first index such that tabs first..=active fit.
    let mut first = 0;
    while first < active
        && items[first..=active]
            .iter()
            .map(|item| item.full_width() + TAB_GAP)
            .sum::<usize>()
            - TAB_GAP
            > width
    {
        first += 1;
    }
    let mut slots = Vec::new();
    let mut x = 0;
    for (index, item) in items.iter().enumerate().skip(first) {
        if x >= width {
            break;
        }
        let full = item.full_width();
        let visible = full.min(width - x);
        let marker = x + item.label_width + 2;
        slots.push(TabSlot {
            index,
            x,
            width: visible,
            marker_x: (marker < x + visible).then_some(marker),
        });
        x += full + TAB_GAP;
    }
    slots
}

/// What a click at bar column `column` hits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabHit {
    /// Activate this tab.
    Activate(usize),
    /// Close this tab (the marker cell).
    Close(usize),
}

/// Hit-tests a click at `column` (relative to the bar's left edge).
#[must_use]
pub fn tab_hit(items: &[TabItem], width: usize, column: usize) -> Option<TabHit> {
    tab_layout(items, width)
        .into_iter()
        .find(|slot| column >= slot.x && column < slot.x + slot.width)
        .map(|slot| {
            if slot.marker_x == Some(column) {
                TabHit::Close(slot.index)
            } else {
                TabHit::Activate(slot.index)
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(labels: &[&str], active: usize) -> Vec<TabItem> {
        labels
            .iter()
            .enumerate()
            .map(|(i, label)| TabItem {
                label: (*label).to_owned(),
                label_width: label.chars().count(),
                dirty: false,
                active: i == active,
            })
            .collect()
    }

    #[test]
    fn tabs_have_a_gap_and_hit_test_matches_layout() {
        let tabs = items(&["a.md", "bb.rs"], 0);
        let slots = tab_layout(&tabs, 40);
        assert_eq!(slots.len(), 2);
        assert_eq!((slots[0].x, slots[0].width), (0, 8));
        assert_eq!((slots[1].x, slots[1].width), (9, 9));
        // "a.md" marker at 4 + 2 = 6.
        assert_eq!(tab_hit(&tabs, 40, 6), Some(TabHit::Close(0)));
        assert_eq!(tab_hit(&tabs, 40, 1), Some(TabHit::Activate(0)));
        assert_eq!(tab_hit(&tabs, 40, 8), None, "the gap is not a tab");
        assert_eq!(tab_hit(&tabs, 40, 10), Some(TabHit::Activate(1)));
        assert_eq!(tab_hit(&tabs, 40, 30), None);
    }

    #[test]
    fn window_scrolls_so_the_active_tab_is_visible() {
        let tabs = items(&["aaaa", "bbbb", "cccc", "dddd"], 3);
        // Each tab is 8 cells; 20 cells fit two and a half.
        let slots = tab_layout(&tabs, 20);
        assert!(slots.iter().any(|s| s.index == 3 && s.width == 8));
        assert_eq!(slots[0].x, 0);
        assert!(slots[0].index >= 2);
    }

    #[test]
    fn last_tab_is_clipped_and_degenerate_widths_are_safe() {
        let tabs = items(&["aaaa", "bbbb"], 0);
        let slots = tab_layout(&tabs, 12);
        assert_eq!(slots[1].x, 9);
        assert_eq!(slots[1].width, 3);
        assert_eq!(slots[1].marker_x, None);
        assert!(tab_layout(&tabs, 0).is_empty());
        assert!(tab_layout(&[], 10).is_empty());
        assert_eq!(tab_layout(&tabs, 1).len(), 1);
    }
}
