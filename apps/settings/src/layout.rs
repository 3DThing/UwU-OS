//! Horizontal layout for Settings, independent of sidebar mode.
use crate::design::Rect;

pub(super) fn horizontal_bounds(rects: impl IntoIterator<Item = Rect>) -> Option<(f64, f64)> {
    rects
        .into_iter()
        .filter(|r| r.x.is_finite() && r.w.is_finite() && r.w > 0.0)
        .map(|r| (r.x, r.x + r.w))
        .reduce(|(left, right), (x, end)| (left.min(x), right.max(end)))
}

pub(super) struct ContentColumn {
    source_left: f64,
    left: f64,
    width: f64,
    pub(super) scale: f64,
}

impl ContentColumn {
    pub(super) fn new(
        source_left: f64,
        source_right: f64,
        reference_width: f64,
        sidebar_edge: f64,
        window_width: f64,
    ) -> Self {
        let available = (window_width - sidebar_edge).max(1.0);
        let inset = 24.0_f64.min(available / 4.0);
        let natural = (source_right - source_left).max(reference_width).max(1.0);
        let width = natural.min(available - 2.0 * inset);
        Self {
            source_left,
            left: sidebar_edge + (available - width) / 2.0,
            width,
            scale: width / natural,
        }
    }

    pub(super) fn map_x(&self, x: f64) -> f64 {
        self.left + (x - self.source_left).max(0.0) * self.scale
    }

    pub(super) fn right(&self) -> f64 {
        self.left + self.width
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn near(a: f64, b: f64) {
        assert!((a - b).abs() < 0.001, "{a} != {b}");
    }

    #[test]
    fn overview_is_centered_in_remaining_space() {
        for sidebar in [64.0, 88.0, 240.0, 360.0] {
            let column = ContentColumn::new(264.0, 968.0, 704.0, sidebar, 1176.0);
            near(column.scale, 1.0);
            near(column.map_x(264.0) - sidebar, 1176.0 - column.right());
            near(column.map_x(624.0) - column.map_x(264.0), 360.0);
            near(column.map_x(264.0) + 344.0 + 16.0, column.map_x(624.0));
        }
        let compact = ContentColumn::new(264.0, 968.0, 704.0, 64.0, 1176.0);
        near(compact.map_x(264.0), 268.0);
    }

    #[test]
    fn narrow_window_scales_once_and_keeps_equal_insets() {
        let column = ContentColumn::new(264.0, 968.0, 704.0, 320.0, 680.0);
        near(column.map_x(264.0), 344.0);
        near(column.right(), 656.0);
        near(column.scale, 312.0 / 704.0);
        near(
            column.map_x(624.0) - (column.map_x(264.0) + 344.0 * column.scale),
            16.0 * column.scale,
        );
    }

    #[test]
    fn short_page_uses_same_column_as_overview() {
        let overview = ContentColumn::new(264.0, 968.0, 704.0, 64.0, 1176.0);
        let short = ContentColumn::new(100.0, 444.0, 704.0, 64.0, 1176.0);
        near(short.map_x(100.0), overview.map_x(264.0));
        near(short.scale, overview.scale);
        near(short.right(), overview.right());
    }
}
