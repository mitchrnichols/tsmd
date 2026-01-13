//! Layout computation and rendering.

use log::debug;
use parley::editing::{Cursor as ParleyCursor, Selection as ParleySelection};
use parley::layout::Affinity;
use parley::Layout;
use peniko::Color;

use crate::painter::{first_baseline, Painter};
use crate::{
    Alignment, BlockKind, Brush, CursorPosition, HitTestResult, LayoutBlock, LayoutMetrics, Rect,
};

/// Compute the y-offset and height for each line in a layout.
/// Returns a Vec of (y_offset, line_height) tuples indexed by line number.
fn compute_line_bounds(layout: &Layout<Brush>) -> Vec<(f32, f32)> {
    let mut bounds = Vec::new();
    let mut y = 0.0_f32;
    for line in layout.lines() {
        let m = line.metrics();
        bounds.push((y, m.line_height));
        y += m.line_height;
    }
    bounds
}

impl LayoutBlock {
    pub(crate) fn first_text_baseline_abs(&self, metrics: &LayoutMetrics) -> Option<f32> {
        let frame = self.container_frame.as_ref()?;

        match &self.kind {
            BlockKind::Paragraph { content } => {
                first_baseline(&content.layout).map(|b| frame.y + b)
            }
            BlockKind::Heading { content, .. } => {
                first_baseline(&content.layout).map(|b| frame.y + b)
            }
            BlockKind::CodeBlock { layout } => {
                // code text is drawn at y + padding
                first_baseline(layout).map(|b| frame.y + metrics.code_block_padding + b)
            }
            BlockKind::TableCell { content } => {
                let pad = metrics.table_cell_padding;

                let inner_h = (frame.height - pad * 2.0).max(0.0);
                let text_h = content.layout.height();
                let y0 = frame.y + pad + ((inner_h - text_h) * 0.5).max(0.0);

                first_baseline(&content.layout).map(|b| y0 + b)
            }

            _ => self
                .children
                .iter()
                .find_map(|c| c.first_text_baseline_abs(metrics)),
        }
    }

    pub fn compute_layout(
        &mut self,
        x: f32,
        y: f32,
        available_width: f32,
        metrics: &LayoutMetrics,
    ) -> f32 {
        let mut frame = Rect {
            x,
            y,
            width: available_width,
            height: 0.0,
        };
        let mut content_frame = frame;

        let total_height = match &mut self.kind {
            BlockKind::Paragraph { content } => {
                content.layout.break_all_lines(Some(available_width));
                let h = content.layout.height();
                content_frame.height = h;
                h + metrics.paragraph_spacing
            }

            BlockKind::Heading { level, content } => {
                content.layout.break_all_lines(Some(available_width));
                let h = content.layout.height();
                content_frame.height = h;

                let spacing = match level {
                    1 => metrics.heading1_spacing,
                    2 => metrics.heading2_spacing,
                    _ => metrics.heading3_spacing,
                };
                h + spacing
            }

            BlockKind::CodeBlock { layout } => {
                let inner_width = available_width - (metrics.code_block_padding * 2.0);
                layout.break_all_lines(Some(inner_width.max(0.0)));
                let h = layout.height() + (metrics.code_block_padding * 2.0);

                content_frame.height = h;
                h + metrics.paragraph_spacing
            }

            BlockKind::BlockQuote => {
                let indent = metrics.blockquote_indent;
                let inner_width = available_width - indent;
                let mut child_y = 0.0;

                for child in &mut self.children {
                    child_y += child.compute_layout(
                        x + indent,
                        y + child_y,
                        inner_width.max(0.0),
                        metrics,
                    );
                }

                content_frame.height = child_y;
                child_y + metrics.paragraph_spacing
            }

            BlockKind::ListItem {
                marker_source_layout,
                ..
            } => {
                // Use marker_source_layout for width calculation to ensure consistent indent
                // regardless of whether we're displaying source text or bullet
                let marker_w = marker_source_layout
                    .as_ref()
                    .map(|l| l.full_width())
                    .unwrap_or(0.0);
                let gap = 8.0;
                let indent = metrics.list_indent.max(marker_w + gap);

                let content_x = x + indent;
                let inner_width = (available_width - indent).max(0.0);

                // Update content_frame to reflect the indented content area
                content_frame.x = content_x;
                content_frame.width = inner_width;

                let mut child_y = 0.0;
                for child in &mut self.children {
                    child_y += child.compute_layout(content_x, y + child_y, inner_width, metrics);
                }

                let h = child_y.max(metrics.list_item_min_height);
                content_frame.height = h;
                h
            }

            BlockKind::Table { col_alignments } => {
                let num_cols = col_alignments.len();
                if num_cols == 0 {
                    content_frame.height = 0.0;
                    metrics.paragraph_spacing
                } else {
                    // First pass: compute col widths by natural widths
                    let mut col_widths = vec![0.0f32; num_cols];

                    for row in &mut self.children {
                        if let BlockKind::TableRow { .. } = &row.kind {
                            for (col_idx, cell) in row.children.iter_mut().enumerate() {
                                if col_idx >= num_cols {
                                    break;
                                }
                                if let BlockKind::TableCell { content } = &mut cell.kind {
                                    content.layout.break_all_lines(None);
                                    let w =
                                        content.layout.width() + metrics.table_cell_padding * 2.0;
                                    col_widths[col_idx] = col_widths[col_idx].max(w);
                                }
                            }
                        }
                    }

                    let border_total = (num_cols + 1) as f32 * metrics.table_border_width;
                    let available_for_content = (available_width - border_total).max(0.0);

                    let total_natural: f32 = col_widths.iter().sum();
                    // Hybrid policy:
                    // - If it fits, keep natural widths and don't wrap cells.
                    // - If it doesn't fit, shrink columns proportionally and then wrap cells.
                    let wrap_cells = total_natural > available_for_content && total_natural > 0.0;
                    if wrap_cells {
                        // Scale columns proportionally to fit available space
                        let scale = available_for_content / total_natural;
                        for w in &mut col_widths {
                            *w *= scale;
                        }
                        // Fix float drift so right edge lands exactly on available width.
                        let sum_now: f32 = col_widths.iter().sum();
                        if let Some(last) = col_widths.last_mut() {
                            *last += available_for_content - sum_now;
                        }
                    }

                    // Table width should match the columns + borders:
                    // - If it fits: hug content (natural width)
                    // - If it wraps: fill available width (since we scaled to fit)
                    let used_cols: f32 = col_widths.iter().sum();
                    let used_w = border_total + used_cols;
                    let table_w = if wrap_cells {
                        available_width
                    } else {
                        used_w.min(available_width)
                    };
                    // Make the table block hug (or fill, when wrapping) horizontally.
                    frame.width = table_w;
                    content_frame.width = table_w;

                    // Column x positions
                    let mut col_x_positions = Vec::with_capacity(num_cols);
                    let mut current_x = x + metrics.table_border_width;
                    for &w in &col_widths {
                        col_x_positions.push(current_x);
                        current_x += w + metrics.table_border_width;
                    }

                    // Row layout
                    let mut table_y = y;

                    for row in &mut self.children {
                        if let BlockKind::TableRow { .. } = &row.kind {
                            let mut row_height = 0.0f32;

                            for (col_idx, cell) in row.children.iter_mut().enumerate() {
                                if col_idx >= num_cols {
                                    break;
                                }
                                if let BlockKind::TableCell { content } = &mut cell.kind {
                                    // Only wrap cell content if table doesn't fit
                                    if wrap_cells {
                                        let cell_w = (col_widths[col_idx]
                                            - metrics.table_cell_padding * 2.0)
                                            .max(0.0);
                                        content.layout.break_all_lines(Some(cell_w));
                                    }
                                    // If not wrapping, cells already have their natural width from first pass
                                    let cell_h =
                                        content.layout.height() + metrics.table_cell_padding * 2.0;
                                    row_height = row_height.max(cell_h);
                                }
                            }

                            row_height = row_height.max(metrics.table_row_min_height);

                            let row_frame = Rect {
                                x,
                                y: table_y,
                                width: used_w,
                                height: row_height,
                            };
                            row.container_frame = Some(row_frame);
                            row.content_frame = Some(row_frame);

                            for (col_idx, cell) in row.children.iter_mut().enumerate() {
                                if col_idx >= num_cols {
                                    break;
                                }
                                let cell_frame = Rect {
                                    x: col_x_positions[col_idx],
                                    y: table_y,
                                    width: col_widths[col_idx],
                                    height: row_height,
                                };
                                cell.container_frame = Some(cell_frame);
                                cell.content_frame = Some(cell_frame);
                            }

                            table_y += row_height;
                        }
                    }

                    let table_h = table_y - y;
                    content_frame.height = table_h;
                    table_h + metrics.paragraph_spacing
                }
            }

            BlockKind::TableRow { .. } => {
                content_frame.height = 0.0;
                0.0
            }

            BlockKind::TableCell { .. } => {
                content_frame.height = 0.0;
                0.0
            }

            BlockKind::BlankLine { line_count } => {
                let h = *line_count as f32 * metrics.base_line_height;
                content_frame.height = h;
                h
            }
        };

        frame.height = total_height;
        self.container_frame = Some(frame);
        self.content_frame = Some(content_frame);
        total_height
    }

    pub fn paint(&self, painter: &mut impl Painter, viewport: Rect, metrics: &LayoutMetrics) {
        let frame = self
            .container_frame
            .expect("tried to paint before computing layout!");
        let content = self
            .content_frame
            .expect("tried to paint before computing layout!");

        // viewport culling
        let frame_x1 = frame.x + frame.width;
        let frame_y1 = frame.y + frame.height;
        let vp_x1 = viewport.x + viewport.width;
        let vp_y1 = viewport.y + viewport.height;

        if frame_x1 < viewport.x || frame.x > vp_x1 || frame_y1 < viewport.y || frame.y > vp_y1 {
            debug!(
                "PAINT: culled block range={}..{}, frame_y1={}, viewport.y={}",
                self.range.0, self.range.1, frame_y1, viewport.y
            );
            return;
        }

        match &self.kind {
            BlockKind::Paragraph { content: ic } => {
                debug!(
                    "PAINT: Paragraph layout has {} lines",
                    ic.layout.lines().count()
                );
                debug!(
                    "PAINT Paragraph: range={}..{}, pos=({:.1}, {:.1}), frame=({:.1}, {:.1}, {:.1}x{:.1})",
                    self.range.0, self.range.1, content.x, content.y,
                    frame.x, frame.y, frame.width, frame.height
                );
                for (line_idx, line) in ic.layout.lines().enumerate() {
                    let m = line.metrics();
                    debug!(
                        "  paint line {}: baseline={:.1}, ascent={:.1}, descent={:.1}, leading={:.1}",
                        line_idx, m.baseline, m.ascent, m.descent, m.leading
                    );
                    for run in line.runs() {
                        debug!(
                            "    paint run {}..{}: font_size={:.1}",
                            run.text_range().start,
                            run.text_range().end,
                            run.font_size()
                        );
                    }
                }
                painter.draw_text(&ic.layout, content.x, content.y);
            }

            BlockKind::Heading { level, content: ic } => {
                debug!(
                    "PAINT Heading({}): range={}..{}, pos=({:.1}, {:.1}), frame=({:.1}, {:.1}, {:.1}x{:.1})",
                    level, self.range.0, self.range.1, content.x, content.y,
                    frame.x, frame.y, frame.width, frame.height
                );
                for (line_idx, line) in ic.layout.lines().enumerate() {
                    let m = line.metrics();
                    debug!(
                        "  paint line {}: baseline={:.1}, ascent={:.1}, descent={:.1}, leading={:.1}",
                        line_idx, m.baseline, m.ascent, m.descent, m.leading
                    );
                    for run in line.runs() {
                        debug!(
                            "    paint run {}..{}: font_size={:.1}",
                            run.text_range().start,
                            run.text_range().end,
                            run.font_size()
                        );
                    }
                }
                painter.draw_text(&ic.layout, content.x, content.y);
            }

            BlockKind::CodeBlock { layout } => {
                // background only for content area (not spacing)
                let bg = Color::from_rgba8(246, 248, 250, 255);
                painter.fill_rect(content, bg);

                let pad = metrics.code_block_padding;
                let inner = Rect {
                    x: content.x + pad,
                    y: content.y + pad,
                    width: (content.width - pad * 2.0).max(0.0),
                    height: (content.height - pad * 2.0).max(0.0),
                };

                painter.push_clip(inner);
                painter.draw_text(layout, inner.x, inner.y);
                painter.pop_clip();
            }

            BlockKind::BlockQuote => {
                // draw quote bar aligned with content height
                let bar_w = 3.0f32;
                let indent = metrics.blockquote_indent;
                let bar_x = content.x + (indent * 0.35).min(indent - bar_w).max(0.0);

                painter.fill_rect(
                    Rect {
                        x: bar_x,
                        y: content.y,
                        width: bar_w,
                        height: content.height,
                    },
                    Color::from_rgba8(210, 210, 210, 255),
                );

                for child in &self.children {
                    child.paint(painter, viewport, metrics);
                }
            }

            BlockKind::ListItem {
                marker,
                marker_layout,
                marker_source_layout,
                ..
            } => {
                let frame = self.container_frame.expect("layout not computed");
                let gap = 8.0;
                // Use marker_source_layout for consistent positioning
                let marker_w = marker_source_layout
                    .as_ref()
                    .map(|l| l.full_width())
                    .unwrap_or(0.0);
                let indent = metrics.list_indent.max(marker_w + gap);
                let content_x = frame.x + indent;

                // Get content baseline, or fall back to marker baseline for empty list items
                let content_baseline_y = self.first_text_baseline_abs(metrics).unwrap_or_else(|| {
                    // For empty list items, use marker's baseline as reference
                    marker_source_layout
                        .as_ref()
                        .and_then(|ml| first_baseline(ml))
                        .map(|b| frame.y + b)
                        .unwrap_or(frame.y)
                });

                match (marker, marker_layout.as_ref()) {
                    (crate::ListMarker::Default, _) => {}
                    (_, None) => {}
                    (_, Some(ml)) => {
                        let marker_base = first_baseline(ml).unwrap_or(0.0);
                        let marker_right = content_x - gap;
                        // Position marker at right edge minus its width
                        // (marker_layout may be different size than marker_source_layout)
                        let marker_x = marker_right - ml.full_width();
                        let marker_y = content_baseline_y - marker_base;
                        painter.draw_text(ml, marker_x, marker_y);
                    }
                }

                for child in &self.children {
                    child.paint(painter, viewport, metrics);
                }
            }
            BlockKind::Table { col_alignments } => {
                for row in &self.children {
                    let (is_header, row_frame) = match (&row.kind, row.container_frame) {
                        (BlockKind::TableRow { is_header }, Some(rf)) => (*is_header, rf),
                        _ => continue,
                    };

                    if is_header {
                        painter.fill_rect(
                            Rect {
                                x: content.x,
                                y: row_frame.y,
                                width: content.width,
                                height: row_frame.height,
                            },
                            Color::from_rgba8(245, 245, 245, 255),
                        );
                    }

                    for (col_idx, cell) in row.children.iter().enumerate() {
                        let Some(cell_frame) = cell.container_frame else {
                            continue;
                        };

                        if let BlockKind::TableCell { content: ic } = &cell.kind {
                            let pad = metrics.table_cell_padding;
                            let inner = Rect {
                                x: cell_frame.x + pad,
                                y: cell_frame.y + pad,
                                width: (cell_frame.width - pad * 2.0).max(0.0),
                                height: (cell_frame.height - pad * 2.0).max(0.0),
                            };

                            let align = col_alignments.get(col_idx).unwrap_or(&Alignment::Left);
                            let text_w = ic.layout.width();
                            let x = match align {
                                Alignment::Left => inner.x,
                                Alignment::Center => {
                                    inner.x + ((inner.width - text_w) * 0.5).max(0.0)
                                }
                                Alignment::Right => inner.x + (inner.width - text_w).max(0.0),
                            };

                            let text_h = ic.layout.height();
                            let y = inner.y + ((inner.height - text_h) * 0.5).max(0.0);

                            painter.push_clip(cell_frame);
                            painter.draw_text(&ic.layout, x, y);
                            painter.pop_clip();
                        }
                    }
                }

                // Borders (based on content rect and first row cell frames)
                let w = metrics.table_border_width;
                let c = Color::from_rgba8(210, 210, 210, 255);

                let top = content.y;
                let bottom = content.y + content.height;

                painter.stroke_line(content.x, top, content.x + content.width, top, w, c);

                for row in &self.children {
                    if let Some(rf) = row.container_frame {
                        let y = rf.y + rf.height;
                        if y >= top && y <= bottom + 0.5 {
                            painter.stroke_line(content.x, y, content.x + content.width, y, w, c);
                        }
                    }
                }

                if let Some(first_row) = self
                    .children
                    .iter()
                    .find(|r| matches!(r.kind, BlockKind::TableRow { .. }))
                {
                    let mut xs = Vec::new();
                    xs.push(content.x);
                    for cell in &first_row.children {
                        if let Some(cf) = cell.container_frame {
                            xs.push(cf.x + cf.width);
                        }
                    }
                    // ensure right border
                    if xs.last().copied().unwrap_or(content.x) != content.x + content.width {
                        xs.push(content.x + content.width);
                    }

                    for x in xs {
                        painter.stroke_line(x, top, x, bottom, w, c);
                    }
                }
            }

            BlockKind::TableRow { .. } => {}
            BlockKind::TableCell { content: ic } => {
                // Fallback: should normally be painted by Table
                painter.draw_text(&ic.layout, content.x, content.y);
            }
            BlockKind::BlankLine { .. } => {
                // Blank lines don't paint anything, they just take up space
            }
        }
    }

    /// Check if a point is within this block's container frame.
    pub(crate) fn contains_point(&self, x: f32, y: f32) -> bool {
        if let Some(frame) = &self.container_frame {
            x >= frame.x
                && x < frame.x + frame.width
                && y >= frame.y
                && y < frame.y + frame.height
        } else {
            false
        }
    }

    /// Hit test within this block, returning source byte offset.
    pub(crate) fn hit_test(&self, x: f32, y: f32, metrics: &LayoutMetrics) -> Option<HitTestResult> {
        let content_frame = self.content_frame.as_ref()?;

        match &self.kind {
            BlockKind::Paragraph { content } | BlockKind::Heading { content, .. } => {
                // Convert to layout-local coordinates
                let local_x = x - content_frame.x;
                let local_y = y - content_frame.y;

                // Use parley's hit testing
                let cursor = ParleyCursor::from_point(&content.layout, local_x, local_y);

                let (_block_start, block_end) = self.range;

                // Map layout offset to source offset using source_mapping
                // (layout may not include syntax tokens like heading markers, *, **, etc.)
                let source_offset = content.source_mapping.layout_to_source(cursor.index());
                let clamped_offset = source_offset.min(block_end);

                Some(HitTestResult {
                    byte_offset: clamped_offset,
                    is_trailing: cursor.affinity() == Affinity::Upstream,
                })
            }
            BlockKind::CodeBlock { layout } => {
                let pad = metrics.code_block_padding;
                let local_x = (x - content_frame.x - pad).max(0.0);
                let local_y = (y - content_frame.y - pad).max(0.0);

                let cursor = ParleyCursor::from_point(layout, local_x, local_y);
                let (block_start, block_end) = self.range;

                Some(HitTestResult {
                    byte_offset: (block_start + cursor.index()).min(block_end),
                    is_trailing: cursor.affinity() == Affinity::Upstream,
                })
            }
            BlockKind::BlockQuote | BlockKind::ListItem { .. } => {
                // Recurse into children
                for child in &self.children {
                    if child.contains_point(x, y) {
                        if let Some(result) = child.hit_test(x, y, metrics) {
                            return Some(result);
                        }
                    }
                }
                // If no child matched, return start of block
                Some(HitTestResult {
                    byte_offset: self.range.0,
                    is_trailing: false,
                })
            }
            BlockKind::Table { .. } => {
                // Check rows and cells for exact match
                for row in &self.children {
                    for cell in &row.children {
                        if cell.contains_point(x, y) {
                            if let Some(result) = cell.hit_test(x, y, metrics) {
                                return Some(result);
                            }
                        }
                    }
                }

                // Click might be on border, pipe, or between cells.
                // Find the row at this y-coordinate and the closest cell horizontally.
                for row in &self.children {
                    if let Some(row_frame) = &row.content_frame {
                        if y >= row_frame.y && y < row_frame.y + row_frame.height {
                            // Find closest cell horizontally
                            let mut best_cell: Option<&LayoutBlock> = None;
                            let mut best_dist: f32 = f32::MAX;

                            for cell in &row.children {
                                if let Some(cell_frame) = &cell.content_frame {
                                    let cell_center_x = cell_frame.x + cell_frame.width / 2.0;
                                    let dist = (x - cell_center_x).abs();
                                    if dist < best_dist {
                                        best_dist = dist;
                                        best_cell = Some(cell);
                                    }
                                }
                            }

                            if let Some(cell) = best_cell {
                                // Hit test within the closest cell
                                if let Some(result) = cell.hit_test(x, y, metrics) {
                                    return Some(result);
                                }
                                // Fallback to start of cell
                                return Some(HitTestResult {
                                    byte_offset: cell.range.0,
                                    is_trailing: false,
                                });
                            }

                            // No cells in this row, return row start
                            return Some(HitTestResult {
                                byte_offset: row.range.0,
                                is_trailing: false,
                            });
                        }
                    }
                }

                Some(HitTestResult {
                    byte_offset: self.range.0,
                    is_trailing: false,
                })
            }
            BlockKind::TableRow { .. } => None,
            BlockKind::TableCell { content } => {
                let pad = metrics.table_cell_padding;
                let local_x = (x - content_frame.x - pad).max(0.0);
                let local_y = (y - content_frame.y - pad).max(0.0);

                let cursor = ParleyCursor::from_point(&content.layout, local_x, local_y);
                let (_block_start, block_end) = self.range;

                Some(HitTestResult {
                    byte_offset: content
                        .source_mapping
                        .layout_to_source(cursor.index())
                        .min(block_end),
                    is_trailing: cursor.affinity() == Affinity::Upstream,
                })
            }
            BlockKind::BlankLine { .. } => {
                // Return start of the blank line range
                Some(HitTestResult {
                    byte_offset: self.range.0,
                    is_trailing: false,
                })
            }
        }
    }

    /// Get cursor position for a byte offset within this block.
    pub(crate) fn cursor_position(
        &self,
        byte_offset: usize,
        metrics: &LayoutMetrics,
    ) -> Option<CursorPosition> {
        let content_frame = self.content_frame.as_ref()?;
        let (block_start, block_end) = self.range;

        if byte_offset < block_start || byte_offset > block_end {
            return None;
        }

        match &self.kind {
            BlockKind::Paragraph { content } => {
                // Handle empty content - return None to let parent handle positioning.
                // This is important for list items where the paragraph is empty but
                // the cursor might be in the marker area.
                if content.layout.height() <= 0.0 {
                    return None;
                }

                // Check if byte_offset is before the mapped inline content starts.
                // This can happen for list items where the block range includes the marker
                // but the paragraph content starts after the marker.
                let source_content_start = content.source_mapping.source_content_start();
                if byte_offset < source_content_start {
                    return None; // Let parent (ListItem) handle marker area positioning
                }

                // Check if byte_offset is past the mapped inline content (e.g., at trailing newlines).
                // The block's range may include trailing newlines, but the layout doesn't.
                // In this case, position cursor at the start of a new line below the content.
                let source_content_end = content.source_mapping.source_content_end();
                if byte_offset > source_content_end {
                    return Some(CursorPosition {
                        x: content_frame.x,
                        y: content_frame.y + content_frame.height,
                        height: metrics.base_line_height,
                    });
                }

                // Use source_mapping to correctly map source bytes to layout indices.
                // The layout may not include syntax tokens (heading markers, *, **, etc.)
                let layout_offset = content.source_mapping.source_to_layout(byte_offset);

                // Create a cursor at this position
                let cursor = ParleyCursor::from_byte_index(
                    &content.layout,
                    layout_offset,
                    Affinity::Downstream,
                );

                // Get the geometry
                let rect = cursor.geometry(&content.layout, 1.5);
                Some(CursorPosition {
                    x: content_frame.x + rect.x0 as f32,
                    y: content_frame.y + rect.y0 as f32,
                    height: (rect.y1 - rect.y0).max(metrics.base_line_height as f64) as f32,
                })
            }
            BlockKind::Heading { content, .. } => {
                // Handle empty content
                if content.layout.height() <= 0.0 {
                    return Some(CursorPosition {
                        x: content_frame.x,
                        y: content_frame.y,
                        height: metrics.base_line_height,
                    });
                }

                let source_content_start = content.source_mapping.source_content_start();
                let source_content_end = content.source_mapping.source_content_end();

                // If byte_offset is before the content (in the marker area like "# "),
                // return position at content start. Headings are root blocks, so there's
                // no parent to handle the marker area.
                if byte_offset < source_content_start {
                    return Some(CursorPosition {
                        x: content_frame.x,
                        y: content_frame.y,
                        height: content_frame.height.max(metrics.base_line_height),
                    });
                }

                // If byte_offset is past the content (trailing newlines),
                // position cursor at the start of a new line below the content.
                if byte_offset > source_content_end {
                    return Some(CursorPosition {
                        x: content_frame.x,
                        y: content_frame.y + content_frame.height,
                        height: metrics.base_line_height,
                    });
                }

                // Use source_mapping to correctly map source bytes to layout indices.
                let layout_offset = content.source_mapping.source_to_layout(byte_offset);

                let cursor = ParleyCursor::from_byte_index(
                    &content.layout,
                    layout_offset,
                    Affinity::Downstream,
                );
                let rect = cursor.geometry(&content.layout, 1.5);

                Some(CursorPosition {
                    x: content_frame.x + rect.x0 as f32,
                    y: content_frame.y + rect.y0 as f32,
                    height: (rect.y1 - rect.y0).max(metrics.base_line_height as f64) as f32,
                })
            }
            BlockKind::CodeBlock { layout } => {
                let pad = metrics.code_block_padding;
                let layout_offset = byte_offset - block_start;

                let cursor =
                    ParleyCursor::from_byte_index(layout, layout_offset, Affinity::Downstream);
                let rect = cursor.geometry(layout, 1.5);

                Some(CursorPosition {
                    x: content_frame.x + pad + rect.x0 as f32,
                    y: content_frame.y + pad + rect.y0 as f32,
                    height: (rect.y1 - rect.y0).max(metrics.base_line_height as f64) as f32,
                })
            }
            BlockKind::BlockQuote => {
                for child in &self.children {
                    if let Some(pos) = child.cursor_position(byte_offset, metrics) {
                        return Some(pos);
                    }
                }
                // If no children claimed the position, return content start position.
                // This handles empty blockquotes like "> " where cursor should be
                // at the content area, not below all blocks.
                Some(CursorPosition {
                    x: content_frame.x,
                    y: content_frame.y,
                    height: metrics.base_line_height,
                })
            }
            BlockKind::ListItem {
                marker_source_range,
                marker_source_layout,
                ..
            } => {
                // First try to find cursor position in children
                for child in &self.children {
                    if let Some(pos) = child.cursor_position(byte_offset, metrics) {
                        return Some(pos);
                    }
                }
                // If cursor is within list item range but not in any child (e.g., within marker "- "),
                // use marker_source_layout for accurate cursor positioning

                // Calculate marker x position (same as paint code)
                let gap = 8.0;
                let marker_w = marker_source_layout
                    .as_ref()
                    .map(|l| l.full_width())
                    .unwrap_or(0.0);
                let marker_right = content_frame.x - gap;
                let marker_x = marker_right - marker_w;

                if let (Some((marker_start, marker_end)), Some(layout)) =
                    (marker_source_range, marker_source_layout)
                {
                    if byte_offset >= *marker_start && byte_offset < *marker_end {
                        // Cursor is within marker range - use layout for precise positioning
                        let offset_in_marker = byte_offset - marker_start;
                        let cursor = ParleyCursor::from_byte_index(
                            layout,
                            offset_in_marker,
                            Affinity::Downstream,
                        );
                        let rect = cursor.geometry(layout, 1.5);

                        return Some(CursorPosition {
                            x: marker_x + rect.x0 as f32,
                            y: content_frame.y + rect.y0 as f32,
                            height: (rect.y1 - rect.y0).max(metrics.base_line_height as f64) as f32,
                        });
                    }

                    // If cursor is exactly at marker_end (content start position),
                    // return content start - but only if no other block should claim this.
                    // This handles empty list items like "- " where cursor at position 2
                    // should be at content start.
                    if byte_offset == *marker_end {
                        return Some(CursorPosition {
                            x: content_frame.x,
                            y: content_frame.y,
                            height: metrics.base_line_height,
                        });
                    }

                    // For positions beyond marker_end that weren't claimed by children
                    // (e.g., cursor at trailing newline after "- \n"), position at the
                    // bottom of the content area to show cursor on the next line.
                    if byte_offset > *marker_end && byte_offset <= block_end {
                        return Some(CursorPosition {
                            x: content_frame.x,
                            y: content_frame.y + content_frame.height,
                            height: metrics.base_line_height,
                        });
                    }
                }

                // For positions outside the block range, return None to let
                // sibling blocks handle this position.
                None
            }
            BlockKind::Table { .. } => {
                // First try exact match in a cell
                for row in &self.children {
                    for cell in &row.children {
                        if let Some(pos) = cell.cursor_position(byte_offset, metrics) {
                            return Some(pos);
                        }
                    }
                }

                // Byte offset might be on a pipe character, space, or delimiter row.
                // Find the row containing this offset and position cursor appropriately.
                for row in &self.children {
                    if byte_offset >= row.range.0 && byte_offset <= row.range.1 {
                        if let Some(row_frame) = &row.content_frame {
                            // Find target cell: the cell containing the offset, or the first
                            // cell after it. When cursor is in a gap between cells (on a pipe),
                            // we want to position at the START of the next cell, not the end
                            // of the previous cell.
                            let mut target_cell: Option<&LayoutBlock> = None;
                            let mut is_past_all_cells = false;

                            for cell in &row.children {
                                let (cell_start, cell_end) = cell.range;
                                if byte_offset >= cell_start && byte_offset <= cell_end {
                                    // Inside this cell
                                    target_cell = Some(cell);
                                    is_past_all_cells = false;
                                    break;
                                } else if byte_offset < cell_start {
                                    // Before this cell - cursor is in the gap, use this cell
                                    target_cell = Some(cell);
                                    is_past_all_cells = false;
                                    break;
                                }
                                // After this cell - keep as fallback and continue
                                target_cell = Some(cell);
                                is_past_all_cells = true;
                            }

                            if let Some(cell) = target_cell {
                                if let Some(cell_frame) = &cell.content_frame {
                                    let pad = metrics.table_cell_padding;
                                    // Position based on where byte_offset is relative to cell
                                    let x = if byte_offset < cell.range.0 {
                                        // Before cell content - position in left padding area
                                        // The gap between pipe and cell content maps to padding
                                        cell_frame.x
                                    } else if byte_offset > cell.range.1 {
                                        // After cell content - position in right padding area
                                        if is_past_all_cells {
                                            // Past the last cell - position at right edge
                                            cell_frame.x + cell_frame.width
                                        } else {
                                            // Between cells - position at start of right padding
                                            cell_frame.x + cell_frame.width - pad
                                        }
                                    } else {
                                        // Inside cell content - position at content start
                                        cell_frame.x + pad
                                    };
                                    return Some(CursorPosition {
                                        x,
                                        y: cell_frame.y + pad,
                                        height: (cell_frame.height - pad * 2.0)
                                            .max(metrics.base_line_height),
                                    });
                                }
                            }

                            // No cells in row (e.g., delimiter row), position at row start
                            return Some(CursorPosition {
                                x: row_frame.x,
                                y: row_frame.y,
                                height: row_frame.height.max(metrics.base_line_height),
                            });
                        }
                    }
                }
                None
            }
            BlockKind::TableRow { .. } => None,
            BlockKind::TableCell { content } => {
                let pad = metrics.table_cell_padding;
                let layout_offset = content.source_mapping.source_to_layout(byte_offset);

                let cursor = ParleyCursor::from_byte_index(
                    &content.layout,
                    layout_offset,
                    Affinity::Downstream,
                );
                let rect = cursor.geometry(&content.layout, 1.5);

                Some(CursorPosition {
                    x: content_frame.x + pad + rect.x0 as f32,
                    y: content_frame.y + pad + rect.y0 as f32,
                    height: (rect.y1 - rect.y0).max(metrics.base_line_height as f64) as f32,
                })
            }
            BlockKind::BlankLine { line_count } => {
                // Position cursor at the appropriate line within the blank lines
                let offset_in_block = byte_offset - block_start;
                // Each newline character advances one line
                let line_index = offset_in_block.min(*line_count);
                Some(CursorPosition {
                    x: content_frame.x,
                    y: content_frame.y + (line_index as f32 * metrics.base_line_height),
                    height: metrics.base_line_height,
                })
            }
        }
    }

    /// Get selection rectangles for a byte range within this block.
    pub(crate) fn selection_rects(
        &self,
        start: usize,
        end: usize,
        metrics: &LayoutMetrics,
    ) -> Vec<Rect> {
        let mut rects = Vec::new();
        let content_frame = match self.content_frame.as_ref() {
            Some(f) => f,
            None => return rects,
        };
        let (block_start, block_end) = self.range;

        // Check if selection overlaps with this block
        if end <= block_start || start >= block_end {
            return rects;
        }

        match &self.kind {
            BlockKind::Paragraph { content } | BlockKind::Heading { content, .. } => {
                // Use source_mapping to correctly map source bytes to layout indices
                // (layout may not include syntax tokens like heading markers, *, **, etc.)
                let sel_start = content
                    .source_mapping
                    .source_to_layout(start.max(block_start));
                let sel_end = content.source_mapping.source_to_layout(end.min(block_end));

                let anchor = ParleyCursor::from_byte_index(
                    &content.layout,
                    sel_start,
                    Affinity::Downstream,
                );
                let focus =
                    ParleyCursor::from_byte_index(&content.layout, sel_end, Affinity::Downstream);
                let selection = ParleySelection::new(anchor, focus);

                // Precompute line bounds so selection boxes span the full line height
                // (Parley's geometry uses min_coord/max_coord which excludes leading)
                let line_bounds = compute_line_bounds(&content.layout);

                for (geom, line_idx) in selection.geometry(&content.layout) {
                    // Use line bounds for y and height to avoid gaps between lines
                    let (line_y, line_height) = line_bounds
                        .get(line_idx)
                        .copied()
                        .unwrap_or((geom.y0 as f32, (geom.y1 - geom.y0) as f32));

                    rects.push(Rect {
                        x: content_frame.x + geom.x0 as f32,
                        y: content_frame.y + line_y,
                        width: (geom.x1 - geom.x0) as f32,
                        height: line_height,
                    });
                }
            }
            BlockKind::CodeBlock { layout } => {
                let pad = metrics.code_block_padding;
                let sel_start = start.max(block_start) - block_start;
                let sel_end = end.min(block_end) - block_start;

                let anchor =
                    ParleyCursor::from_byte_index(layout, sel_start, Affinity::Downstream);
                let focus = ParleyCursor::from_byte_index(layout, sel_end, Affinity::Downstream);
                let selection = ParleySelection::new(anchor, focus);

                // Precompute line bounds so selection boxes span the full line height
                let line_bounds = compute_line_bounds(layout);

                for (geom, line_idx) in selection.geometry(layout) {
                    let (line_y, line_height) = line_bounds
                        .get(line_idx)
                        .copied()
                        .unwrap_or((geom.y0 as f32, (geom.y1 - geom.y0) as f32));

                    rects.push(Rect {
                        x: content_frame.x + pad + geom.x0 as f32,
                        y: content_frame.y + pad + line_y,
                        width: (geom.x1 - geom.x0) as f32,
                        height: line_height,
                    });
                }
            }
            BlockKind::BlockQuote | BlockKind::ListItem { .. } => {
                for child in &self.children {
                    rects.extend(child.selection_rects(start, end, metrics));
                }
            }
            BlockKind::Table { .. } => {
                for row in &self.children {
                    for cell in &row.children {
                        rects.extend(cell.selection_rects(start, end, metrics));
                    }
                }
            }
            BlockKind::TableRow { .. } => {}
            BlockKind::TableCell { content } => {
                let pad = metrics.table_cell_padding;
                let sel_start = content
                    .source_mapping
                    .source_to_layout(start.max(block_start));
                let sel_end = content.source_mapping.source_to_layout(end.min(block_end));

                let anchor = ParleyCursor::from_byte_index(
                    &content.layout,
                    sel_start,
                    Affinity::Downstream,
                );
                let focus =
                    ParleyCursor::from_byte_index(&content.layout, sel_end, Affinity::Downstream);
                let selection = ParleySelection::new(anchor, focus);

                // Precompute line bounds so selection boxes span the full line height
                let line_bounds = compute_line_bounds(&content.layout);

                for (geom, line_idx) in selection.geometry(&content.layout) {
                    let (line_y, line_height) = line_bounds
                        .get(line_idx)
                        .copied()
                        .unwrap_or((geom.y0 as f32, (geom.y1 - geom.y0) as f32));

                    rects.push(Rect {
                        x: content_frame.x + pad + geom.x0 as f32,
                        y: content_frame.y + pad + line_y,
                        width: (geom.x1 - geom.x0) as f32,
                        height: line_height,
                    });
                }
            }
            BlockKind::BlankLine { line_count } => {
                // For blank lines, create rectangles for each selected line
                let sel_start = start.max(block_start) - block_start;
                let sel_end = end.min(block_end) - block_start;

                for i in sel_start..sel_end.min(*line_count) {
                    rects.push(Rect {
                        x: content_frame.x,
                        y: content_frame.y + (i as f32 * metrics.base_line_height),
                        width: content_frame.width,
                        height: metrics.base_line_height,
                    });
                }
            }
        }

        rects
    }
}

fn block_top(b: &LayoutBlock) -> f32 {
    b.container_frame.as_ref().expect("layout not computed").y
}

fn block_bottom(b: &LayoutBlock) -> f32 {
    let f = b.container_frame.as_ref().expect("layout not compuated");
    f.y + f.height
}

fn visible_roots(roots: &[LayoutBlock], y0: f32, y1: f32) -> impl Iterator<Item = &LayoutBlock> {
    let start = roots.partition_point(|b| block_bottom(b) < y0);
    roots[start..]
        .iter()
        .take_while(move |b| block_top(b) <= y1)
}

/// The layout state for a document.
pub struct LayoutState {
    pub root_blocks: Vec<LayoutBlock>,
    pub height: f32,
    /// Copy of source text for debugging (with escaped newlines)
    pub(crate) debug_source: String,
}

impl LayoutState {
    /// Create a new LayoutState.
    pub(crate) fn new(
        root_blocks: Vec<LayoutBlock>,
        height: f32,
        debug_source: String,
    ) -> Self {
        Self {
            root_blocks,
            height,
            debug_source,
        }
    }

    pub fn paint(&self, painter: &mut impl Painter, viewport: Rect, metrics: &LayoutMetrics) {
        debug!("=== PAINT PHASE ===");
        debug!("Source text: {:?}", self.debug_source);
        debug!(
            "Root blocks: {}, total height: {}",
            self.root_blocks.len(),
            self.height
        );
        for (i, block) in self.root_blocks.iter().enumerate() {
            let kind = match &block.kind {
                BlockKind::Paragraph { .. } => "Paragraph".to_string(),
                BlockKind::Heading { level, .. } => format!("Heading({})", level),
                BlockKind::CodeBlock { .. } => "CodeBlock".to_string(),
                BlockKind::BlockQuote => "BlockQuote".to_string(),
                BlockKind::ListItem { .. } => "ListItem".to_string(),
                BlockKind::Table { .. } => "Table".to_string(),
                BlockKind::TableRow { .. } => "TableRow".to_string(),
                BlockKind::TableCell { .. } => "TableCell".to_string(),
                BlockKind::BlankLine { line_count } => format!("BlankLine({})", line_count),
            };
            debug!(
                "  block {}: {} range={}..{} frame={:?}",
                i, kind, block.range.0, block.range.1, block.container_frame
            );
        }
        debug!("===================");
        painter.push_clip(viewport);
        let y0 = viewport.y;
        let y1 = viewport.y + viewport.height;
        debug!("Viewport: y0={}, y1={}", y0, y1);

        let visible: Vec<_> = visible_roots(&self.root_blocks, y0, y1).collect();
        debug!("Visible blocks: {}", visible.len());
        for block in visible {
            block.paint(painter, viewport, metrics);
        }
        painter.pop_clip();
    }

    /// Hit test at the given coordinates, returning the source byte offset.
    pub fn hit_test(&self, x: f32, y: f32, metrics: &LayoutMetrics) -> Option<HitTestResult> {
        // Find the block containing this point
        for block in &self.root_blocks {
            if block.contains_point(x, y) {
                if let Some(result) = block.hit_test(x, y, metrics) {
                    return Some(result);
                }
            }
        }

        // If no block contains the point, find the closest block
        // If y is above all blocks, return start of first block
        if let Some(first) = self.root_blocks.first() {
            if let Some(frame) = &first.container_frame {
                if y < frame.y {
                    return Some(HitTestResult {
                        byte_offset: first.range.0,
                        is_trailing: false,
                    });
                }
            }
        }

        // If y is below all blocks, return end of last block
        if let Some(last) = self.root_blocks.last() {
            if let Some(frame) = &last.container_frame {
                if y >= frame.y + frame.height {
                    return Some(HitTestResult {
                        byte_offset: last.range.1,
                        is_trailing: true,
                    });
                }
            }
        }

        None
    }

    /// Get the cursor position for a byte offset in the source.
    pub fn cursor_position(&self, byte_offset: usize, metrics: &LayoutMetrics) -> Option<CursorPosition> {
        // Handle empty document - return default position at origin
        if self.root_blocks.is_empty() {
            return Some(CursorPosition {
                x: 0.0,
                y: 0.0,
                height: metrics.base_line_height,
            });
        }

        // Prefer the LAST block that contains this position.
        // This ensures that at block boundaries (e.g., end of heading, start of paragraph),
        // the later block wins, giving the correct cursor height for the new block.
        let mut result = None;
        let mut containing_block: Option<&LayoutBlock> = None;
        for block in &self.root_blocks {
            if byte_offset >= block.range.0 && byte_offset <= block.range.1 {
                containing_block = Some(block);
                if let Some(pos) = block.cursor_position(byte_offset, metrics) {
                    result = Some(pos);
                }
            }
        }

        if result.is_some() {
            return result;
        }

        // If a block contains the byte_offset but didn't return a cursor position,
        // use that block's container_frame to position the cursor.
        // This handles cases like incomplete list markers where the block exists
        // but cursor_position returns None.
        if let Some(block) = containing_block {
            if let Some(container_frame) = &block.container_frame {
                return Some(CursorPosition {
                    x: container_frame.x,
                    y: container_frame.y,
                    height: metrics.base_line_height,
                });
            }
        }

        // If offset is beyond all blocks, position at start of new paragraph
        // Use container_frame which includes paragraph spacing
        if let Some(last) = self.root_blocks.last() {
            if let Some(container_frame) = &last.container_frame {
                // Count trailing newlines from cursor position backwards to find
                // how many blank lines the cursor is on. This handles the case where
                // the block's range includes trailing whitespace that the block
                // doesn't actually render.
                let trailing_newlines = if byte_offset > 0 {
                    // Count consecutive newlines before cursor position
                    let source_before = self
                        .debug_source
                        .get(..byte_offset.min(self.debug_source.len()))
                        .unwrap_or("");
                    source_before
                        .chars()
                        .rev()
                        .take_while(|&c| c == '\n')
                        .count()
                } else {
                    0
                };

                let extra_y = trailing_newlines as f32 * metrics.base_line_height;

                return Some(CursorPosition {
                    x: container_frame.x,
                    y: container_frame.y + container_frame.height + extra_y,
                    height: metrics.base_line_height,
                });
            }
        }

        // Fallback for edge cases
        Some(CursorPosition {
            x: 0.0,
            y: 0.0,
            height: metrics.base_line_height,
        })
    }

    /// Get selection rectangles for a byte range.
    pub fn selection_rects(&self, start: usize, end: usize, metrics: &LayoutMetrics) -> Vec<Rect> {
        let mut rects = Vec::new();
        let (sel_start, sel_end) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };

        for block in &self.root_blocks {
            rects.extend(block.selection_rects(sel_start, sel_end, metrics));
        }

        rects
    }
}
