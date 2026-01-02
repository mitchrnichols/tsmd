pub mod vello_painter;
use anyhow::Result;
use log::{trace, debug};
use parley::editing::{Cursor as ParleyCursor, Selection as ParleySelection};
use parley::layout::Affinity;
use parley::LineHeight;
use parley::TextStyle;
pub use parley::fontique;
pub use parley::{FontContext, LayoutContext};
use parley::{
    FontStack, FontStyle, FontWeight, GenericFamily, Layout, StyleProperty,
};
use peniko::Color;
pub use ropey::Rope;
use tree_sitter::{Language, Parser, Range, Tree, TreeCursor};
use tree_sitter_md::{INLINE_LANGUAGE, LANGUAGE};

pub struct Metrics {
    pub font_size: f32,
    pub line_height: f32,
}

impl Metrics {
    pub fn new(font_size: f32, line_height: f32) -> Self {
        Self {
            font_size,
            line_height,
        }
    }
}

pub struct DocumentState {
    pub source: Rope,
    pub parser: Parser,
    pub blk_lang: Language,
    pub inl_lang: Language,
    pub blk_tree: Tree,
    pub inl_trees: Vec<(Range, Tree)>,
    pub base_metrics: Metrics,
}

pub struct StyleStack<'a> {
    stack: Vec<TextStyle<'a, Brush>>,
}

impl<'a> StyleStack<'a> {
    pub fn new() -> Self {
        Self {
            stack: vec![TextStyle::default()],
        }
    }

    pub fn with_base_style(font_size: f32, line_height: f32) -> Self {
        let mut base = TextStyle::default();
        base.font_size = font_size;
        base.line_height = LineHeight::FontSizeRelative(line_height / font_size);
        Self { stack: vec![base] }
    }

    pub fn current(&self) -> &TextStyle<'a, Brush> {
        self.stack
            .last()
            .expect("style stack should never be empty")
    }

    pub fn current_mut(&mut self) -> &mut TextStyle<'a, Brush> {
        self.stack
            .last_mut()
            .expect("style stack should never be empty")
    }

    pub fn push(&mut self) -> &mut TextStyle<'a, Brush> {
        let current = self.current().clone();
        self.stack.push(current);
        self.stack.last_mut().unwrap()
    }

    pub fn push_heading(&mut self, level: u32) -> &mut TextStyle<'a, Brush> {
        let style = self.push();
        style.font_size = match level {
            1 => 32.0,
            2 => 28.0,
            3 => 24.0,
            4 => 20.0,
            5 => 18.0,
            _ => 16.0,
        };

        style.font_weight = FontWeight::SEMI_BOLD;
        style.line_height = LineHeight::FontSizeRelative(1.3);
        style
    }

    pub fn push_bold(&mut self) -> &mut TextStyle<'a, Brush> {
        let style = self.push();
        style.font_weight = FontWeight::BOLD;
        style
    }

    pub fn push_italic(&mut self) -> &mut TextStyle<'a, Brush> {
        let style = self.push();
        style.font_style = FontStyle::Italic;
        style
    }

    pub fn push_link(&mut self) -> &mut TextStyle<'a, Brush> {
        let style = self.push();
        style.brush = Brush(peniko::Color::from_rgba8(0, 102, 204, 255));
        style
    }

    pub fn push_with_color(&mut self, color: peniko::Color) -> &mut TextStyle<'a, Brush> {
        let style = self.push();
        style.brush = Brush(color);
        style
    }

    pub fn pop(&mut self) -> TextStyle<'a, Brush> {
        if self.stack.len() <= 1 {
            panic!("cannot pop the base style from the stack");
        }

        self.stack.pop().unwrap()
    }

    pub fn try_pop(&mut self) -> Option<TextStyle<'a, Brush>> {
        if self.stack.len() <= 1 {
            None
        } else {
            self.stack.pop()
        }
    }
}

impl Default for StyleStack<'_> {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Brush(pub Color);

impl Default for Brush {
    fn default() -> Self {
        Brush(Color::BLACK)
    }
}

impl From<Color> for Brush {
    fn from(color: Color) -> Self {
        Brush(color)
    }
}

pub enum ListMarker {
    Default,
    Bullet,
    Number(u32),
}

#[derive(Clone)]
pub enum Alignment {
    Left,
    Center,
    Right,
}

/// Maps between source byte offsets and layout byte indices.
///
/// The layout text may differ from the source text because markdown syntax
/// tokens (like `*`, `**`, `` ` ``, `[`, `]`, etc.) are not included in the
/// rendered layout. This struct tracks which source ranges map to which
/// layout ranges, enabling correct cursor positioning and hit testing.
#[derive(Default)]
pub struct SourceMapping {
    /// List of (source_start, source_end, layout_start, layout_end) ranges.
    /// These are the "copy" operations: source[source_start..source_end] was
    /// copied to layout[layout_start..layout_end].
    /// Sorted by source_start.
    ranges: Vec<(usize, usize, usize, usize)>,
}

impl SourceMapping {
    pub fn new() -> Self {
        Self { ranges: Vec::new() }
    }

    /// Record that source[src_start..src_end] maps to layout[lay_start..lay_end].
    pub fn push(&mut self, src_start: usize, src_end: usize, lay_start: usize, lay_end: usize) {
        if src_end > src_start {
            self.ranges.push((src_start, src_end, lay_start, lay_end));
        }
    }

    /// Convert a source byte offset to a layout byte index.
    /// Returns 0 if the offset is before all mapped ranges.
    /// Returns the end of the last range if offset is after all ranges.
    pub fn source_to_layout(&self, source_idx: usize) -> usize {
        if self.ranges.is_empty() {
            return source_idx;
        }

        // Find the range containing or preceding this source index
        for &(src_start, src_end, lay_start, _lay_end) in &self.ranges {
            if source_idx < src_start {
                // Before this range - clamp to start of this range's layout position
                return lay_start;
            }
            if source_idx < src_end {
                // Within this range
                return lay_start + (source_idx - src_start);
            }
            // After this range, continue to check next
        }

        // After all ranges - return end of last range
        self.ranges.last().map(|&(_, _, _, lay_end)| lay_end).unwrap_or(0)
    }

    /// Convert a layout byte index to a source byte offset.
    /// Returns the start of the first range if index is before all ranges.
    /// Returns the end of the last source range if index is after all ranges.
    pub fn layout_to_source(&self, layout_idx: usize) -> usize {
        if self.ranges.is_empty() {
            return layout_idx;
        }

        // Find the range containing or preceding this layout index
        for &(src_start, _src_end, lay_start, lay_end) in &self.ranges {
            if layout_idx < lay_start {
                // Before this range - return start of this range's source position
                return src_start;
            }
            if layout_idx < lay_end {
                // Within this range
                return src_start + (layout_idx - lay_start);
            }
            // After this range, continue to check next
        }

        // After all ranges - return end of last source range
        self.ranges.last().map(|&(_, src_end, _, _)| src_end).unwrap_or(0)
    }

    /// Get the source start offset (for backwards compatibility).
    pub fn content_start_offset(&self) -> usize {
        self.ranges.first().map(|&(src_start, _, _, _)| src_start).unwrap_or(0)
    }

    /// Get the source end offset (end of last mapped source range).
    /// This is the end of the inline content, excluding trailing newlines.
    pub fn source_content_end(&self) -> usize {
        self.ranges.last().map(|&(_, src_end, _, _)| src_end).unwrap_or(0)
    }
}

pub struct InlineContent {
    pub layout: Layout<Brush>,
    pub links: Vec<Link>,
    pub code_spans: Vec<(usize, usize)>,
    pub strikethroughs: Vec<(usize, usize)>,
    pub images: Vec<Image>,
    /// Mapping between source byte offsets and layout byte indices.
    pub source_mapping: SourceMapping,
}

pub struct Image {
    pub range: (usize, usize),
    pub src: String,
    pub alt: String,
}

pub struct Link {
    pub byte_range: (usize, usize),
    pub url: String,
}

pub enum BlockKind {
    Paragraph {
        content: InlineContent,
    },
    Heading {
        level: u32,
        content: InlineContent,
    },
    CodeBlock {
        layout: Layout<Brush>,
    },
    BlockQuote,
    ListItem {
        marker: ListMarker,
        marker_layout: Option<Layout<Brush>>,
    },
    Table {
        col_alignments: Vec<Alignment>,
    },
    TableRow {
        is_header: bool,
    },
    TableCell {
        content: InlineContent,
    },
    /// Represents blank lines (gaps) between blocks in the source.
    /// These are inferred from gaps in byte ranges between adjacent blocks.
    BlankLine {
        /// Number of blank lines (newline characters) in this gap
        line_count: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

pub struct LayoutBlock {
    pub kind: BlockKind,
    pub range: (usize, usize),
    pub children: Vec<LayoutBlock>,
    pub container_frame: Option<Rect>,
    pub content_frame: Option<Rect>,
}

pub struct LayoutMetrics {
    pub paragraph_spacing: f32,
    pub heading1_spacing: f32,
    pub heading2_spacing: f32,
    pub heading3_spacing: f32,
    pub blockquote_indent: f32,
    pub list_indent: f32,
    pub bullet_width: f32,
    pub number_width_per_digit: f32,
    pub number_suffix_width: f32,
    pub list_item_min_height: f32,
    pub code_block_padding: f32,
    pub table_cell_padding: f32,
    pub table_border_width: f32,
    pub table_row_min_height: f32,
}

impl Default for LayoutMetrics {
    fn default() -> Self {
        Self {
            paragraph_spacing: 0.0,
            heading1_spacing: 0.0,
            heading2_spacing: 0.0,
            heading3_spacing: 0.0,
            blockquote_indent: 24.0,
            list_indent: 24.0,
            bullet_width: 8.0,
            number_width_per_digit: 8.0,
            number_suffix_width: 12.0,
            list_item_min_height: 20.0,
            code_block_padding: 12.0,
            table_cell_padding: 8.0,
            table_border_width: 1.0,
            table_row_min_height: 24.0,
        }
    }
}

impl LayoutMetrics {
    pub fn scaled(&self, s: f32) -> Self {
        Self {
            paragraph_spacing: self.paragraph_spacing * s,
            heading1_spacing: self.heading1_spacing * s,
            heading2_spacing: self.heading2_spacing * s,
            heading3_spacing: self.heading3_spacing * s,
            blockquote_indent: self.blockquote_indent * s,
            list_indent: self.list_indent * s,
            bullet_width: self.bullet_width * s,
            number_width_per_digit: self.number_width_per_digit * s,
            number_suffix_width: self.number_suffix_width * s,
            list_item_min_height: self.list_item_min_height * s,
            code_block_padding: self.code_block_padding * s,
            table_cell_padding: self.table_cell_padding * s,
            table_border_width: self.table_border_width * s,
            table_row_min_height: self.table_row_min_height * s,
        }
    }
}

pub trait Painter {
    fn push_clip(&mut self, rect: Rect);
    fn pop_clip(&mut self);
    fn fill_rect(&mut self, rect: Rect, color: Color);
    fn stroke_line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, w: f32, color: Color);
    fn fill_circle(&mut self, x: f32, y: f32, r: f32, color: Color);
    fn draw_text(&mut self, layout: &parley::Layout<Brush>, x: f32, y: f32);
}

fn first_baseline(layout: &parley::Layout<Brush>) -> Option<f32> {
    layout.lines().next().map(|line| line.metrics().baseline)
}

impl LayoutBlock {
    fn first_text_baseline_abs(&self, metrics: &LayoutMetrics) -> Option<f32> {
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

            BlockKind::ListItem { marker_layout, .. } => {
                let marker_w = marker_layout
                    .as_ref()
                    .map(|l| l.full_width())
                    .unwrap_or(0.0);
                let gap = 8.0;
                let indent = metrics.list_indent.max(marker_w + gap);

                let content_x = x + indent;
                let inner_width = (available_width - indent).max(0.0);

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

                            row.container_frame = Some(Rect {
                                x,
                                y: table_y,
                                width: used_w,
                                height: row_height,
                            });

                            for (col_idx, cell) in row.children.iter_mut().enumerate() {
                                if col_idx >= num_cols {
                                    break;
                                }
                                cell.container_frame = Some(Rect {
                                    x: col_x_positions[col_idx],
                                    y: table_y,
                                    width: col_widths[col_idx],
                                    height: row_height,
                                });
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
                // Default line height for blank lines (matches base paragraph metrics)
                let default_line_height = 20.0f32;
                let h = *line_count as f32 * default_line_height;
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
            debug!("PAINT: culled block range={}..{}, frame_y1={}, viewport.y={}", self.range.0, self.range.1, frame_y1, viewport.y);
            return;
        }

        match &self.kind {
            BlockKind::Paragraph { content: ic } => {
                debug!("PAINT: Paragraph layout has {} lines", ic.layout.lines().count());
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
                            run.text_range().start, run.text_range().end, run.font_size()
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
                            run.text_range().start, run.text_range().end, run.font_size()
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
            } => {
                let frame = self.container_frame.expect("layout not computed");
                let gap = 8.0;
                let marker_w = marker_layout
                    .as_ref()
                    .map(|l| l.full_width())
                    .unwrap_or(0.0);
                let indent = metrics.list_indent.max(marker_w + gap);
                let content_x = frame.x + indent;

                let Some(content_baseline_y) = self.first_text_baseline_abs(metrics) else {
                    for child in &self.children {
                        child.paint(painter, viewport, metrics);
                    }
                    return;
                };

                match (marker, marker_layout.as_ref()) {
                    (ListMarker::Default, _) => {}
                    (_, None) => {}
                    (_, Some(ml)) => {
                        let marker_base = first_baseline(ml).unwrap_or(0.0);
                        let marker_right = content_x - gap;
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
}

pub struct LayoutState {
    pub root_blocks: Vec<LayoutBlock>,
    pub height: f32,
    metrics: LayoutMetrics,
    /// Copy of source text for debugging
    debug_source: String,
}

impl DocumentState {
    pub fn new(source: Rope) -> Result<Self> {
        let mut parser = Parser::new();
        let blk_lang = LANGUAGE.into();
        let inl_lang = INLINE_LANGUAGE.into();
        let len = source.len_bytes();

        // Debug: print source being parsed
        let source_str: String = source.chars().collect();
        let escaped: String = source_str.chars().map(|c| match c {
            '\n' => '␊',
            '\r' => '␍',
            '\t' => '␉',
            _ => c,
        }).collect();
        debug!("PARSE: source={:?} ({} bytes)", escaped, len);

        parser
            .set_language(&blk_lang)
            .expect("failed to configure the block parser");
        let blk_tree = parser
            .parse_with_options(
                &mut |byte, _| {
                    if byte >= len {
                        &[]
                    } else {
                        let (_, chunk_byte_start, _, _) = source.chunk_at_byte(byte);
                        let start = byte - chunk_byte_start;
                        &source.chunk_at_byte(byte).0.as_bytes()[start..]
                    }
                },
                None,
                None,
            )
            .unwrap();

        // Debug: print the block tree structure
        debug!("PARSE: block tree root: {:?}", blk_tree.root_node());
        fn print_tree(node: tree_sitter::Node, depth: usize) {
            let indent = "  ".repeat(depth);
            debug!("PARSE: {}{} [{}..{}]", indent, node.kind(), node.range().start_byte, node.range().end_byte);
            let mut cursor = node.walk();
            if cursor.goto_first_child() {
                loop {
                    print_tree(cursor.node(), depth + 1);
                    if !cursor.goto_next_sibling() {
                        break;
                    }
                }
            }
        }
        print_tree(blk_tree.root_node(), 0);
        parser
            .set_language(&inl_lang)
            .expect("failed to configure the inline parser");
        let mut inl_trees: Vec<(Range, Tree)> = Vec::new();
        let mut cursor = blk_tree.walk();
        let inline_id = blk_lang.id_for_node_kind("inline", true);
        let cell_id = blk_lang.id_for_node_kind("pipe_table_cell", true);
        'outer: loop {
            let node = loop {
                let nid = cursor.node().kind_id();
                if nid == inline_id || nid == cell_id || !cursor.goto_first_child() {
                    while !cursor.goto_next_sibling() {
                        if !cursor.goto_parent() {
                            break 'outer;
                        }
                    }
                }
                let nid = cursor.node().kind_id();
                if nid == inline_id || nid == cell_id {
                    break cursor.node();
                }
            };
            let range = node.range();

            parser.set_included_ranges(&[range])?;
            trace!(
                "Found inline node: {}",
                source
                    .get_byte_slice(range.start_byte..range.end_byte)
                    .unwrap()
                    .as_str()
                    .unwrap()
            );
            let inl_tree = parser
                .parse_with_options(
                    &mut |byte, _| {
                        if byte >= len {
                            &[]
                        } else {
                            let (_, chunk_byte_start, _, _) = source.chunk_at_byte(byte);
                            let start = byte - chunk_byte_start;
                            &source.chunk_at_byte(byte).0.as_bytes()[start..]
                        }
                    },
                    None,
                    None,
                )
                .unwrap();
            inl_trees.push((range, inl_tree));
        }
        drop(cursor);
        Ok(Self {
            source,
            parser,
            blk_lang,
            inl_lang,
            blk_tree,
            inl_trees,
            base_metrics: Metrics::new(15.0, 20.0),
        })
    }

    // invariant: cursor points to atx_heading node
    fn extract_atx_heading_level(&self, cursor: &mut TreeCursor) -> u32 {
        cursor.goto_first_child();
        let kind_str = cursor.node().kind();
        cursor.goto_parent();
        kind_str
            .strip_prefix("atx_h")
            .and_then(|s| s.chars().next())
            .and_then(|c| c.to_digit(10))
            .expect("failed to extract atx heading level")
    }

    // Check if an ERROR node contains a heading marker and return the level
    fn extract_heading_level_from_error(&self, cursor: &mut TreeCursor) -> Option<u32> {
        if !cursor.goto_first_child() {
            return None;
        }

        let mut level = None;
        loop {
            let kind = cursor.node().kind();
            // Check for atx_h1_marker, atx_h2_marker, etc.
            if let Some(rest) = kind.strip_prefix("atx_h") {
                if let Some(suffix) = rest.strip_suffix("_marker") {
                    if let Some(l) = suffix.chars().next().and_then(|c| c.to_digit(10)) {
                        level = Some(l);
                        break;
                    }
                }
            }
            if !cursor.goto_next_sibling() {
                break;
            }
        }

        cursor.goto_parent();
        level
    }

    // Extract code content from a fenced_code_block node
    fn extract_fenced_code_content(&self, cursor: &mut TreeCursor) -> String {
        cursor.goto_first_child();
        let mut content = String::new();
        loop {
            let node = cursor.node();
            if node.kind() == "code_fence_content" {
                let range = node.range();
                let text = self.source.byte_slice(range.start_byte..range.end_byte);
                content = text.as_str().unwrap_or("").to_string();
                break;
            }
            if !cursor.goto_next_sibling() {
                break;
            }
        }
        cursor.goto_parent();
        content
    }

    // Extract code content from an indented_code_block node
    fn extract_indented_code_content(&self, cursor: &mut TreeCursor) -> String {
        let range = cursor.node().range();
        let text = self.source.byte_slice(range.start_byte..range.end_byte);
        // Remove the 4-space indentation from each line
        text.as_str()
            .unwrap_or("")
            .lines()
            .map(|line| {
                if line.len() >= 4 && line.chars().take(4).all(|c| c == ' ') {
                    &line[4..]
                } else {
                    line
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn layout_inline_node(
        &self,
        block_range: &Range,
        style: &TextStyle<Brush>,
        _base_style: &TextStyle<Brush>,
        fcx: &mut parley::FontContext,
        lcx: &mut LayoutContext<Brush>,
        display_scale: f32,
    ) -> InlineContent {
        // Find the inline tree for this block - its range naturally excludes
        // block-level syntax (heading markers, trailing newlines, etc.)
        let inline_trees = self.inline_trees_in_range(block_range);

        debug!(
            "layout_inline_node: block_range={}..{}, found {} inline trees",
            block_range.start_byte, block_range.end_byte, inline_trees.len()
        );

        // Parley layout stuff
        let mut builder = lcx.tree_builder(fcx, display_scale, true, style);
        let bold_style = StyleProperty::FontWeight(FontWeight::BOLD);
        let italic_style = StyleProperty::FontStyle(FontStyle::Italic);
        let monospace_style: StyleProperty<_> = GenericFamily::Monospace.into();
        let link_style: StyleProperty<_> =
            StyleProperty::Brush(Brush(Color::from_rgba8(0, 102, 204, 255)));

        // Handle blocks without inline tree (e.g., heading being typed without trailing space)
        // Fall back to rendering the raw text content
        if inline_trees.is_empty() {
            debug!("  no inline tree - using fallback path");

            // Strip trailing newlines for fallback
            let mut layout_end = block_range.end_byte;
            while layout_end > block_range.start_byte {
                let char_idx = self.source.byte_to_char(layout_end - 1);
                if let Some(ch) = self.source.get_char(char_idx) {
                    if ch == '\n' || ch == '\r' {
                        layout_end -= 1;
                    } else {
                        break;
                    }
                } else {
                    break;
                }
            }

            let text = self.source.byte_slice(block_range.start_byte..layout_end);
            let text_str = text.as_str().unwrap_or("");

            // For headings, skip the marker (e.g., "# ", "## ", etc.)
            let content = if let Some(rest) = text_str.strip_prefix('#') {
                rest.trim_start_matches('#').strip_prefix(' ').unwrap_or(rest.trim_start_matches('#'))
            } else {
                text_str
            };

            let marker_len = text_str.len() - content.len();
            let content_start_offset = block_range.start_byte + marker_len;

            debug!("  fallback content: {:?}", content);

            let mut source_mapping = SourceMapping::new();
            source_mapping.push(content_start_offset, content_start_offset + content.len(), 0, content.len());

            builder.push_text(content);
            let (layout, _) = builder.build();

            return InlineContent {
                layout,
                links: Vec::new(),
                code_spans: Vec::new(),
                strikethroughs: Vec::new(),
                images: Vec::new(),
                source_mapping,
            };
        }

        assert!(inline_trees.len() == 1, "expected exactly one inline tree, found {}", inline_trees.len());
        let (inline_range, tree) = inline_trees[0];

        debug!(
            "  using inline range={}..{} (block was {}..{})",
            inline_range.start_byte, inline_range.end_byte,
            block_range.start_byte, block_range.end_byte
        );

        let mut links: Vec<Link> = Vec::new();
        let mut code_spans: Vec<(usize, usize)> = Vec::new();
        let strikethroughs: Vec<(usize, usize)> = Vec::new();
        let images: Vec<Image> = Vec::new();
        let mut source_mapping = SourceMapping::new();
        let mut layout_pos: usize = 0;

        // Helper to push text and record the source mapping
        let push_text_span = |builder: &mut parley::TreeBuilder<'_, Brush>,
                                   source: &Rope,
                                   src_start: usize,
                                   src_end: usize,
                                   mapping: &mut SourceMapping,
                                   lay_pos: &mut usize| {
            if src_end > src_start {
                let slice = source.byte_slice(src_start..src_end);
                let len = src_end - src_start;
                let text_preview: String = slice.chars().take(50).collect();
                let escaped: String = text_preview.chars().map(|c| {
                    match c {
                        '\n' => '␊',
                        '\r' => '␍',
                        '\t' => '␉',
                        _ => c,
                    }
                }).collect();
                debug!(
                    "  push_text_span: src={}..{}, layout={}..{}, text={:?}",
                    src_start, src_end, *lay_pos, *lay_pos + len, escaped
                );
                mapping.push(src_start, src_end, *lay_pos, *lay_pos + len);
                for chunk in slice.chunks() {
                    builder.push_text(chunk);
                }
                *lay_pos += len;
            }
        };

        trace!("laying out inline tree");
        let mut entering = true;
        let mut cursor = tree.walk();
        let mut span_start = cursor.node().range().start_byte;
        loop {
            let node = cursor.node();
            trace!("visiting inline node: {:?}, entering={}", node, entering);
            if entering {
                match node.kind() {
                    "emphasis" | "strong_emphasis" => {
                        let is_strong = node.kind() == "strong_emphasis";
                        let delim_len = if is_strong { 2 } else { 1 };
                        let span_stop = node.range().start_byte;

                        push_text_span(&mut builder, &self.source, span_start, span_stop, &mut source_mapping, &mut layout_pos);

                        if is_strong {
                            builder.push_style_modification_span(&[bold_style.clone()]);
                        } else {
                            builder.push_style_modification_span(&[italic_style.clone()]);
                        };

                        span_start = node.range().start_byte + delim_len;
                    }
                    "code_span" => {
                        let span_stop = node.range().start_byte;
                        push_text_span(&mut builder, &self.source, span_start, span_stop, &mut source_mapping, &mut layout_pos);
                        builder.push_style_modification_span(&[monospace_style.clone()]);
                        span_start = node.range().start_byte + 1;
                        let span_stop = node.range().end_byte - 1;
                        code_spans.push((span_start, span_stop));
                    }
                    "inline_link" => {
                        // Output text before the link
                        let span_stop = node.range().start_byte;
                        push_text_span(&mut builder, &self.source, span_start, span_stop, &mut source_mapping, &mut layout_pos);

                        builder.push_style_modification_span(&[link_style.clone()]);

                        // Extract the URL from link_destination child
                        let mut link_url = String::new();
                        let mut child_cursor = node.walk();
                        if child_cursor.goto_first_child() {
                            loop {
                                if child_cursor.node().kind() == "link_destination" {
                                    let dest_range = child_cursor.node().range();
                                    link_url = self
                                        .source
                                        .byte_slice(dest_range.start_byte..dest_range.end_byte)
                                        .as_str()
                                        .unwrap_or("")
                                        .to_string();
                                    break;
                                }
                                if !child_cursor.goto_next_sibling() {
                                    break;
                                }
                            }
                        }

                        // Skip the opening and closing braces
                        span_start = node.range().start_byte + 1;
                        let span_stop = node.range().end_byte - 1;
                        links.push(Link {
                            byte_range: (span_start, span_stop),
                            url: link_url,
                        });
                    }
                    "[" | "]" | "(" | ")" => {
                        // Skip link syntax tokens (brackets and parens)
                        let span_stop = node.range().start_byte;
                        push_text_span(&mut builder, &self.source, span_start, span_stop, &mut source_mapping, &mut layout_pos);
                        span_start = node.range().end_byte;
                    }
                    "link_destination" => {
                        // Skip the URL entirely
                        let span_stop = node.range().start_byte;
                        push_text_span(&mut builder, &self.source, span_start, span_stop, &mut source_mapping, &mut layout_pos);
                        span_start = node.range().end_byte;
                    }
                    ">" => {
                        // Block quote continuation marker - output text before it, then skip it and any following space
                        let span_stop = node.range().start_byte;
                        push_text_span(&mut builder, &self.source, span_start, span_stop, &mut source_mapping, &mut layout_pos);
                        // Skip the ">" and any following whitespace (typically "> ")
                        let mut skip_end = node.range().end_byte;
                        while skip_end < inline_range.end_byte {
                            if let Some(ch) =
                                self.source.get_char(self.source.byte_to_char(skip_end))
                            {
                                if ch == ' ' || ch == '\t' {
                                    skip_end += 1;
                                } else {
                                    break;
                                }
                            } else {
                                break;
                            }
                        }
                        span_start = skip_end;
                    }
                    _ => {}
                }
                if !cursor.goto_first_child() {
                    entering = false;
                }
            } else {
                match node.kind() {
                    "strong_emphasis" => {
                        let span_stop = node.range().end_byte - 2;
                        push_text_span(&mut builder, &self.source, span_start, span_stop, &mut source_mapping, &mut layout_pos);
                        builder.pop_style_span();
                        span_start = node.range().end_byte;
                    }
                    "emphasis" => {
                        let span_stop = node.range().end_byte - 1;
                        push_text_span(&mut builder, &self.source, span_start, span_stop, &mut source_mapping, &mut layout_pos);
                        builder.pop_style_span();
                        span_start = node.range().end_byte;
                    }
                    "code_span" => {
                        let span_stop = node.range().end_byte - 1;
                        push_text_span(&mut builder, &self.source, span_start, span_stop, &mut source_mapping, &mut layout_pos);
                        builder.pop_style_span();
                        span_start = node.range().end_byte;
                    }
                    "inline_link" => {
                        // Pop the blue color attrs
                        builder.pop_style_span();
                        // Skip past "](...)" to the end of the link
                        span_start = node.range().end_byte;
                    }
                    "inline" => {
                        let span_stop = node.range().end_byte;
                        push_text_span(&mut builder, &self.source, span_start, span_stop, &mut source_mapping, &mut layout_pos);
                        span_start = node.range().end_byte;
                    }
                    _ => {}
                }
                if cursor.goto_next_sibling() {
                    entering = true;
                    continue;
                } else if cursor.goto_parent() {
                    entering = false;
                    continue;
                } else {
                    break;
                }
            }
        }

        // Add any trailing content up to the end of the inline range
        // The inline range naturally excludes trailing newlines
        if span_start < inline_range.end_byte {
            let src_start = span_start;
            let src_end = inline_range.end_byte;
            let len = src_end - src_start;
            source_mapping.push(src_start, src_end, layout_pos, layout_pos + len);
            let slice = self.source.byte_slice(src_start..src_end);
            for chunk in slice.chunks() {
                builder.push_text(chunk);
            }
            layout_pos += len;
        }

        // Also include trailing whitespace between inline_range.end_byte and block_range.end_byte
        // (but NOT newlines). Tree-sitter's inline tree excludes trailing whitespace before
        // newlines, but we need to include it for correct cursor positioning.
        let mut trailing_ws_end = inline_range.end_byte;
        while trailing_ws_end < block_range.end_byte {
            let char_idx = self.source.byte_to_char(trailing_ws_end);
            if let Some(ch) = self.source.get_char(char_idx) {
                if ch == ' ' || ch == '\t' {
                    trailing_ws_end += ch.len_utf8();
                } else {
                    break; // Stop at newline or other non-whitespace
                }
            } else {
                break;
            }
        }
        if trailing_ws_end > inline_range.end_byte {
            let src_start = inline_range.end_byte;
            let src_end = trailing_ws_end;
            let len = src_end - src_start;
            debug!(
                "  adding trailing whitespace: src={}..{}, layout={}..{}",
                src_start, src_end, layout_pos, layout_pos + len
            );
            source_mapping.push(src_start, src_end, layout_pos, layout_pos + len);
            let slice = self.source.byte_slice(src_start..src_end);
            for chunk in slice.chunks() {
                builder.push_text(chunk);
            }
        }

        let (layout, _) = builder.build();

        // Debug: Print layout structure
        debug!("  layout built: {} lines, width={}, height={}", layout.lines().count(), layout.width(), layout.height());
        for (line_idx, line) in layout.lines().enumerate() {
            let line_metrics = line.metrics();
            let line_height = line_metrics.ascent + line_metrics.descent + line_metrics.leading;
            debug!(
                "    line {}: ascent={:.1}, descent={:.1}, leading={:.1}, baseline={:.1}, height={:.1}",
                line_idx, line_metrics.ascent, line_metrics.descent, line_metrics.leading, line_metrics.baseline, line_height
            );
            for run in line.runs() {
                let run_start = run.text_range().start;
                let run_end = run.text_range().end;
                debug!(
                    "      run {}..{}: font_size={:.1}",
                    run_start, run_end, run.font_size()
                );
            }
        }

        InlineContent {
            layout,
            links,
            code_spans,
            strikethroughs,
            images,
            source_mapping,
        }
    }

    fn inline_trees_in_range(&self, range: &Range) -> Vec<(&Range, &Tree)> {
        self.inl_trees
            .iter()
            .filter(|(r, _)| range.start_byte <= r.start_byte && r.end_byte <= range.end_byte)
            .map(|(r, t)| (r, t))
            .collect()
    }

    fn build_marker_layout(
        &self,
        text: &str,
        style: &TextStyle<Brush>,
        fcx: &mut parley::FontContext,
        lcx: &mut parley::LayoutContext<Brush>,
        display_scale: f32,
    ) -> parley::Layout<Brush> {
        let mut tb = lcx.tree_builder(fcx, display_scale, true, style);
        tb.push_text(text);
        let (mut layout, _) = tb.build();
        layout.break_all_lines(None);
        layout
    }

    /// Helper to count newlines in a byte range
    fn count_newlines_in_range(&self, start: usize, end: usize) -> usize {
        if end <= start {
            return 0;
        }
        self.source.byte_slice(start..end).chars().filter(|&c| c == '\n').count()
    }

    pub fn layout(
        &mut self,
        fcx: &mut parley::FontContext,
        lcx: &mut LayoutContext<Brush>,
        width: f32,
        display_scale: f32,
    ) -> LayoutState {
        let metrics = LayoutMetrics::default().scaled(display_scale);
        let mut cursor = self.blk_tree.walk();
        let mut entering = true;
        let mut style_stack = StyleStack::new();
        let mut block_stack: Vec<LayoutBlock> = vec![];
        let mut roots: Vec<LayoutBlock> = vec![];
        let mut height = 0.0;
        // Track end of last root block to detect gaps (blank lines)
        let mut last_root_block_end: usize = 0;

        loop {
            let node = cursor.node();
            debug!("LAYOUT: visiting node kind={:?}, range={}..{}, entering={}", node.kind(), node.range().start_byte, node.range().end_byte, entering);
            if entering {
                match node.kind() {
                    "atx_heading" => {
                        debug!("LAYOUT: Creating atx_heading block, range={}..{}", node.range().start_byte, node.range().end_byte);
                        let level = self.extract_atx_heading_level(&mut cursor);
                        let base_style = style_stack.current().clone();
                        let style = style_stack.push_heading(level);
                        let content =
                            self.layout_inline_node(&node.range(), style, &base_style, fcx, lcx, display_scale);
                        style_stack.pop();
                        debug!("LAYOUT: Heading content layout height={}", content.layout.height());
                        let block_start = node.range().start_byte;
                        let block_end = node.range().end_byte;
                        let mut block = LayoutBlock {
                            kind: BlockKind::Heading { level, content },
                            children: vec![],
                            range: (block_start, block_end),
                            container_frame: None,
                            content_frame: None,
                        };

                        if let Some(parent) = block_stack.last_mut() {
                            parent.children.push(block);
                        } else {
                            // Check for gap before this block
                            let gap_lines = self.count_newlines_in_range(last_root_block_end, block_start);
                            if gap_lines > 0 {
                                debug!("LAYOUT: Inserting BlankLine for gap {}..{} ({} lines)", last_root_block_end, block_start, gap_lines);
                                let mut blank = LayoutBlock {
                                    kind: BlockKind::BlankLine { line_count: gap_lines },
                                    range: (last_root_block_end, block_start),
                                    children: vec![],
                                    container_frame: None,
                                    content_frame: None,
                                };
                                height += blank.compute_layout(0.0, height, width, &metrics);
                                roots.push(blank);
                            }
                            height += block.compute_layout(0.0, height, width, &metrics);
                            debug!("LAYOUT: Heading block computed, height now={}", height);
                            roots.push(block);
                            last_root_block_end = block_end;
                        }
                    }
                    // Handle ERROR nodes that contain incomplete headings (e.g., "# heading" without newline)
                    "ERROR" => {
                        // Check if this ERROR contains a heading marker
                        if let Some(level) = self.extract_heading_level_from_error(&mut cursor) {
                            debug!("LAYOUT: Creating heading from ERROR node, level={}, range={}..{}", level, node.range().start_byte, node.range().end_byte);
                            let base_style = style_stack.current().clone();
                            let style = style_stack.push_heading(level);
                            let content =
                                self.layout_inline_node(&node.range(), style, &base_style, fcx, lcx, display_scale);
                            style_stack.pop();
                            let block_start = node.range().start_byte;
                            let block_end = node.range().end_byte;
                            let mut block = LayoutBlock {
                                kind: BlockKind::Heading { level, content },
                                children: vec![],
                                range: (block_start, block_end),
                                container_frame: None,
                                content_frame: None,
                            };

                            if let Some(parent) = block_stack.last_mut() {
                                parent.children.push(block);
                            } else {
                                // Check for gap before this block
                                let gap_lines = self.count_newlines_in_range(last_root_block_end, block_start);
                                if gap_lines > 0 {
                                    let mut blank = LayoutBlock {
                                        kind: BlockKind::BlankLine { line_count: gap_lines },
                                        range: (last_root_block_end, block_start),
                                        children: vec![],
                                        container_frame: None,
                                        content_frame: None,
                                    };
                                    height += blank.compute_layout(0.0, height, width, &metrics);
                                    roots.push(blank);
                                }
                                height += block.compute_layout(0.0, height, width, &metrics);
                                roots.push(block);
                                last_root_block_end = block_end;
                            }
                            // Don't descend into children, we've handled this node
                            entering = false;
                        }
                    }
                    "paragraph" => {
                        let style = style_stack.current();
                        let content =
                            self.layout_inline_node(&node.range(), style, style, fcx, lcx, display_scale);
                        let block_start = node.range().start_byte;
                        let block_end = node.range().end_byte;
                        let mut block = LayoutBlock {
                            kind: BlockKind::Paragraph { content },
                            range: (block_start, block_end),
                            children: Vec::new(),
                            container_frame: None,
                            content_frame: None,
                        };

                        if let Some(parent) = block_stack.last_mut() {
                            parent.children.push(block);
                        } else {
                            // Check for gap before this block
                            let gap_lines = self.count_newlines_in_range(last_root_block_end, block_start);
                            if gap_lines > 0 {
                                let mut blank = LayoutBlock {
                                    kind: BlockKind::BlankLine { line_count: gap_lines },
                                    range: (last_root_block_end, block_start),
                                    children: vec![],
                                    container_frame: None,
                                    content_frame: None,
                                };
                                height += blank.compute_layout(0.0, height, width, &metrics);
                                roots.push(blank);
                            }
                            height += block.compute_layout(0.0, height, width, &metrics);
                            roots.push(block);
                            last_root_block_end = block_end;
                        }
                    }

                    "fenced_code_block" => {
                        let code_content = self.extract_fenced_code_content(&mut cursor);
                        let mut builder =
                            lcx.ranged_builder(fcx, code_content.as_str(), display_scale, true);
                        builder
                            .push_default(StyleProperty::FontSize(style_stack.current().font_size));
                        builder.push_default(FontStack::from(GenericFamily::Monospace));
                        let code_layout = builder.build(code_content.as_str());
                        let block_start = node.range().start_byte;
                        let block_end = node.range().end_byte;
                        let mut block = LayoutBlock {
                            kind: BlockKind::CodeBlock {
                                layout: code_layout,
                            },
                            range: (block_start, block_end),
                            children: vec![],
                            container_frame: None,
                            content_frame: None,
                        };

                        if let Some(parent) = block_stack.last_mut() {
                            parent.children.push(block);
                        } else {
                            // Check for gap before this block
                            let gap_lines = self.count_newlines_in_range(last_root_block_end, block_start);
                            if gap_lines > 0 {
                                let mut blank = LayoutBlock {
                                    kind: BlockKind::BlankLine { line_count: gap_lines },
                                    range: (last_root_block_end, block_start),
                                    children: vec![],
                                    container_frame: None,
                                    content_frame: None,
                                };
                                height += blank.compute_layout(0.0, height, width, &metrics);
                                roots.push(blank);
                            }
                            height += block.compute_layout(0.0, height, width, &metrics);
                            roots.push(block);
                            last_root_block_end = block_end;
                        }
                    }
                    "indented_code_block" => {
                        let code_content = self.extract_indented_code_content(&mut cursor);
                        let mut builder =
                            lcx.ranged_builder(fcx, code_content.as_str(), display_scale, true);
                        builder
                            .push_default(StyleProperty::FontSize(style_stack.current().font_size));
                        builder.push_default(FontStack::from(GenericFamily::Monospace));
                        let code_layout = builder.build(code_content.as_str());
                        let block_start = node.range().start_byte;
                        let block_end = node.range().end_byte;
                        let mut block = LayoutBlock {
                            kind: BlockKind::CodeBlock {
                                layout: code_layout,
                            },
                            range: (block_start, block_end),
                            children: vec![],
                            container_frame: None,
                            content_frame: None,
                        };
                        if let Some(parent) = block_stack.last_mut() {
                            parent.children.push(block);
                        } else {
                            // Check for gap before this block
                            let gap_lines = self.count_newlines_in_range(last_root_block_end, block_start);
                            if gap_lines > 0 {
                                let mut blank = LayoutBlock {
                                    kind: BlockKind::BlankLine { line_count: gap_lines },
                                    range: (last_root_block_end, block_start),
                                    children: vec![],
                                    container_frame: None,
                                    content_frame: None,
                                };
                                height += blank.compute_layout(0.0, height, width, &metrics);
                                roots.push(blank);
                            }
                            height += block.compute_layout(0.0, height, width, &metrics);
                            roots.push(block);
                            last_root_block_end = block_end;
                        }
                    }
                    "block_quote" => {
                        let block = LayoutBlock {
                            kind: BlockKind::BlockQuote,
                            range: (node.range().start_byte, node.range().end_byte),
                            children: Vec::new(),
                            container_frame: None,
                            content_frame: None,
                        };
                        block_stack.push(block);
                    }
                    "list_item" => {
                        let block = LayoutBlock {
                            kind: BlockKind::ListItem {
                                marker: ListMarker::Default,
                                marker_layout: None,
                            },
                            range: (node.range().start_byte, node.range().end_byte),
                            children: vec![],
                            content_frame: None,
                            container_frame: None,
                        };
                        block_stack.push(block);
                    }
                    "list_marker_minus" | "list_marker_plus" | "list_marker_star" => {
                        // Skip if not inside a list_item (can happen with ERROR nodes
                        // when tree-sitter encounters incomplete list syntax like "- ")
                        if let Some(block) = block_stack.last_mut() {
                            let style = style_stack.current();
                            block.kind = BlockKind::ListItem {
                                marker: ListMarker::Bullet,
                                marker_layout: Some(self.build_marker_layout(
                                    "●",
                                    style,
                                    fcx,
                                    lcx,
                                    display_scale,
                                )),
                            };
                        }
                    }
                    "list_marker_dot" | "parenthesis" => {
                        // Skip if not inside a list_item (can happen with ERROR nodes)
                        if let Some(block) = block_stack.last_mut() {
                            let style = style_stack.current();
                            let range = node.range();
                            // Safely extract the number, with bounds checking
                            let marker_text = if range.end_byte >= 2 && range.end_byte - 2 >= range.start_byte {
                                self.source
                                    .byte_slice(range.start_byte..range.end_byte - 2)
                                    .as_str()
                                    .unwrap_or("1")
                            } else {
                                "1"
                            };
                            let number = marker_text.parse::<u32>().unwrap_or(1);
                            block.kind = BlockKind::ListItem {
                                marker: ListMarker::Number(number),
                                marker_layout: Some(self.build_marker_layout(
                                    &format!("{number}."),
                                    style,
                                    fcx,
                                    lcx,
                                    display_scale,
                                )),
                            };
                        }
                    }
                    "pipe_table" => {
                        // Count columns by looking at the first row's cells
                        let col_count = {
                            let mut count = 0;
                            let mut child_cursor = node.walk();
                            if child_cursor.goto_first_child() {
                                // First child should be pipe_table_header
                                let first_child_kind = child_cursor.node().kind();
                                if first_child_kind == "pipe_table_row"
                                    || first_child_kind == "pipe_table_header"
                                {
                                    if child_cursor.goto_first_child() {
                                        loop {
                                            if child_cursor.node().kind() == "pipe_table_cell" {
                                                count += 1;
                                            }
                                            if !child_cursor.goto_next_sibling() {
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                            count
                        };

                        let block = LayoutBlock {
                            kind: BlockKind::Table {
                                col_alignments: vec![Alignment::Center; col_count],
                            },
                            range: (node.range().start_byte, node.range().end_byte),
                            children: vec![],
                            container_frame: None,
                            content_frame: None,
                        };
                        block_stack.push(block);
                    }
                    "pipe_table_header" => {
                        let block = LayoutBlock {
                            kind: BlockKind::TableRow { is_header: true },
                            range: (node.range().start_byte, node.range().end_byte),
                            children: vec![],
                            container_frame: None,
                            content_frame: None,
                        };
                        block_stack.push(block);
                    }
                    "pipe_table_row" => {
                        let block = LayoutBlock {
                            kind: BlockKind::TableRow { is_header: false },
                            range: (node.range().start_byte, node.range().end_byte),
                            children: vec![],
                            container_frame: None,
                            content_frame: None,
                        };
                        block_stack.push(block);
                    }
                    "pipe_table_cell" => {
                        let style = style_stack.current();
                        let content =
                            self.layout_inline_node(&node.range(), style, style, fcx, lcx, display_scale);
                        let block = LayoutBlock {
                            kind: BlockKind::TableCell { content },
                            range: (node.range().start_byte, node.range().end_byte),
                            children: vec![],
                            container_frame: None,
                            content_frame: None,
                        };
                        block_stack
                            .last_mut()
                            .expect("table cell can't be a root")
                            .children
                            .push(block);
                    }
                    _ => {}
                };

                if cursor.goto_first_child() {
                    continue;
                } else {
                    entering = false;
                }
            } else {
                match node.kind() {
                    "block_quote" | "list_item" | "pipe_table" | "pipe_table_header"
                    | "pipe_table_row" => {
                        let mut block =
                            block_stack.pop().expect("block stack should not be empty!");
                        let block_start = block.range.0;
                        let block_end = block.range.1;
                        if let Some(parent) = block_stack.last_mut() {
                            parent.children.push(block);
                        } else {
                            // Check for gap before this block
                            let gap_lines = self.count_newlines_in_range(last_root_block_end, block_start);
                            if gap_lines > 0 {
                                let mut blank = LayoutBlock {
                                    kind: BlockKind::BlankLine { line_count: gap_lines },
                                    range: (last_root_block_end, block_start),
                                    children: vec![],
                                    container_frame: None,
                                    content_frame: None,
                                };
                                height += blank.compute_layout(0.0, height, width, &metrics);
                                roots.push(blank);
                            }
                            height += block.compute_layout(0.0, height, width, &metrics);
                            roots.push(block);
                            last_root_block_end = block_end;
                        }
                    }
                    _ => {}
                }

                if cursor.goto_next_sibling() {
                    entering = true;
                    continue;
                } else if cursor.goto_parent() {
                    entering = false;
                    continue;
                } else {
                    break;
                }
            }
        }
        drop(cursor);

        // Fallback: if tree-sitter didn't create any blocks but there's content,
        // render it as a plain paragraph. This handles incomplete markdown that
        // tree-sitter doesn't recognize (e.g., "# Heading" without trailing newline).
        if roots.is_empty() && self.source.len_bytes() > 0 {
            // Check if the document is just newlines/whitespace
            let line_count = self.count_newlines_in_range(0, self.source.len_bytes());
            let has_non_whitespace = self.source.chars().any(|c| !c.is_whitespace());

            if has_non_whitespace {
                // Document has actual content, create a fallback paragraph
                debug!("LAYOUT: No blocks from tree-sitter, creating fallback paragraph");
                let style = style_stack.current();
                let range = tree_sitter::Range {
                    start_byte: 0,
                    end_byte: self.source.len_bytes(),
                    start_point: tree_sitter::Point { row: 0, column: 0 },
                    end_point: tree_sitter::Point { row: 0, column: self.source.len_bytes() },
                };
                let content = self.layout_inline_node(&range, style, style, fcx, lcx, display_scale);
                let mut block = LayoutBlock {
                    kind: BlockKind::Paragraph { content },
                    range: (0, self.source.len_bytes()),
                    children: Vec::new(),
                    container_frame: None,
                    content_frame: None,
                };
                height += block.compute_layout(0.0, height, width, &metrics);
                roots.push(block);
                last_root_block_end = self.source.len_bytes();
            } else if line_count > 0 {
                // Document is just newlines, create a BlankLine block
                debug!("LAYOUT: Document is just newlines, creating BlankLine with {} lines", line_count);
                let mut blank = LayoutBlock {
                    kind: BlockKind::BlankLine { line_count },
                    range: (0, self.source.len_bytes()),
                    children: vec![],
                    container_frame: None,
                    content_frame: None,
                };
                height += blank.compute_layout(0.0, height, width, &metrics);
                roots.push(blank);
                last_root_block_end = self.source.len_bytes();
            }
        }

        // Handle trailing newlines at end of document
        let doc_end = self.source.len_bytes();
        if last_root_block_end < doc_end {
            let gap_lines = self.count_newlines_in_range(last_root_block_end, doc_end);
            if gap_lines > 0 {
                debug!("LAYOUT: Inserting trailing BlankLine for gap {}..{} ({} lines)", last_root_block_end, doc_end, gap_lines);
                let mut blank = LayoutBlock {
                    kind: BlockKind::BlankLine { line_count: gap_lines },
                    range: (last_root_block_end, doc_end),
                    children: vec![],
                    container_frame: None,
                    content_frame: None,
                };
                height += blank.compute_layout(0.0, height, width, &metrics);
                roots.push(blank);
            }
        }

        // Build debug source with escaped newlines
        let debug_source: String = self.source.chars().map(|c| {
            match c {
                '\n' => '␊',
                '\r' => '␍',
                '\t' => '␉',
                _ => c,
            }
        }).collect();

        debug!("LAYOUT: Complete. {} root blocks, total height={}", roots.len(), height);

        LayoutState {
            root_blocks: roots,
            height,
            metrics,
            debug_source,
        }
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

/// Result of a hit test operation.
#[derive(Debug, Clone, Copy)]
pub struct HitTestResult {
    /// Byte offset in the source text.
    pub byte_offset: usize,
    /// Whether the hit is at the trailing edge of a cluster.
    pub is_trailing: bool,
}

/// Cursor position information for rendering.
#[derive(Debug, Clone, Copy)]
pub struct CursorPosition {
    /// X coordinate of the cursor.
    pub x: f32,
    /// Y coordinate of the cursor (top of line).
    pub y: f32,
    /// Height of the cursor.
    pub height: f32,
}

impl LayoutBlock {
    /// Check if a point is within this block's container frame.
    fn contains_point(&self, x: f32, y: f32) -> bool {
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
    fn hit_test(&self, x: f32, y: f32, metrics: &LayoutMetrics) -> Option<HitTestResult> {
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
                // Check rows and cells
                for row in &self.children {
                    for cell in &row.children {
                        if cell.contains_point(x, y) {
                            if let Some(result) = cell.hit_test(x, y, metrics) {
                                return Some(result);
                            }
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
                    byte_offset: content.source_mapping.layout_to_source(cursor.index()).min(block_end),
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
    fn cursor_position(&self, byte_offset: usize, metrics: &LayoutMetrics) -> Option<CursorPosition> {
        let content_frame = self.content_frame.as_ref()?;
        let (block_start, block_end) = self.range;

        if byte_offset < block_start || byte_offset > block_end {
            return None;
        }

        match &self.kind {
            BlockKind::Paragraph { content } | BlockKind::Heading { content, .. } => {
                // Check if byte_offset is past the mapped inline content (e.g., at trailing newlines).
                // The block's range may include trailing newlines, but the layout doesn't.
                // In this case, position cursor at the start of a new line below the content.
                let source_content_end = content.source_mapping.source_content_end();
                if byte_offset > source_content_end {
                    let default_line_height = 20.0f32;
                    return Some(CursorPosition {
                        x: content_frame.x,
                        y: content_frame.y + content_frame.height,
                        height: default_line_height,
                    });
                }

                // Use source_mapping to correctly map source bytes to layout indices.
                // The layout may not include syntax tokens (heading markers, *, **, etc.)
                let layout_offset = content.source_mapping.source_to_layout(byte_offset);

                // Create a cursor at this position
                let cursor = ParleyCursor::from_byte_index(&content.layout, layout_offset, Affinity::Downstream);

                // Get the geometry
                let rect = cursor.geometry(&content.layout, 1.5);
                Some(CursorPosition {
                    x: content_frame.x + rect.x0 as f32,
                    y: content_frame.y + rect.y0 as f32,
                    height: (rect.y1 - rect.y0).max(20.0) as f32,
                })
            }
            BlockKind::CodeBlock { layout } => {
                let pad = metrics.code_block_padding;
                let layout_offset = byte_offset - block_start;

                let cursor = ParleyCursor::from_byte_index(layout, layout_offset, Affinity::Downstream);
                let rect = cursor.geometry(layout, 1.5);

                Some(CursorPosition {
                    x: content_frame.x + pad + rect.x0 as f32,
                    y: content_frame.y + pad + rect.y0 as f32,
                    height: (rect.y1 - rect.y0).max(20.0) as f32,
                })
            }
            BlockKind::BlockQuote | BlockKind::ListItem { .. } => {
                for child in &self.children {
                    if let Some(pos) = child.cursor_position(byte_offset, metrics) {
                        return Some(pos);
                    }
                }
                None
            }
            BlockKind::Table { .. } => {
                for row in &self.children {
                    for cell in &row.children {
                        if let Some(pos) = cell.cursor_position(byte_offset, metrics) {
                            return Some(pos);
                        }
                    }
                }
                None
            }
            BlockKind::TableRow { .. } => None,
            BlockKind::TableCell { content } => {
                let pad = metrics.table_cell_padding;
                let layout_offset = content.source_mapping.source_to_layout(byte_offset);

                let cursor = ParleyCursor::from_byte_index(&content.layout, layout_offset, Affinity::Downstream);
                let rect = cursor.geometry(&content.layout, 1.5);

                Some(CursorPosition {
                    x: content_frame.x + pad + rect.x0 as f32,
                    y: content_frame.y + pad + rect.y0 as f32,
                    height: (rect.y1 - rect.y0).max(20.0) as f32,
                })
            }
            BlockKind::BlankLine { line_count } => {
                // Position cursor at the appropriate line within the blank lines
                let default_line_height = 20.0f32;
                let offset_in_block = byte_offset - block_start;
                // Each newline character advances one line
                let line_index = offset_in_block.min(*line_count);
                Some(CursorPosition {
                    x: content_frame.x,
                    y: content_frame.y + (line_index as f32 * default_line_height),
                    height: default_line_height,
                })
            }
        }
    }

    /// Get selection rectangles for a byte range within this block.
    fn selection_rects(&self, start: usize, end: usize, metrics: &LayoutMetrics) -> Vec<Rect> {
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
                let sel_start = content.source_mapping.source_to_layout(start.max(block_start));
                let sel_end = content.source_mapping.source_to_layout(end.min(block_end));

                let anchor = ParleyCursor::from_byte_index(&content.layout, sel_start, Affinity::Downstream);
                let focus = ParleyCursor::from_byte_index(&content.layout, sel_end, Affinity::Downstream);
                let selection = ParleySelection::new(anchor, focus);

                for (geom, _line_idx) in selection.geometry(&content.layout) {
                    rects.push(Rect {
                        x: content_frame.x + geom.x0 as f32,
                        y: content_frame.y + geom.y0 as f32,
                        width: (geom.x1 - geom.x0) as f32,
                        height: (geom.y1 - geom.y0) as f32,
                    });
                }
            }
            BlockKind::CodeBlock { layout } => {
                let pad = metrics.code_block_padding;
                let sel_start = start.max(block_start) - block_start;
                let sel_end = end.min(block_end) - block_start;

                let anchor = ParleyCursor::from_byte_index(layout, sel_start, Affinity::Downstream);
                let focus = ParleyCursor::from_byte_index(layout, sel_end, Affinity::Downstream);
                let selection = ParleySelection::new(anchor, focus);

                for (geom, _line_idx) in selection.geometry(layout) {
                    rects.push(Rect {
                        x: content_frame.x + pad + geom.x0 as f32,
                        y: content_frame.y + pad + geom.y0 as f32,
                        width: (geom.x1 - geom.x0) as f32,
                        height: (geom.y1 - geom.y0) as f32,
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
                let sel_start = content.source_mapping.source_to_layout(start.max(block_start));
                let sel_end = content.source_mapping.source_to_layout(end.min(block_end));

                let anchor = ParleyCursor::from_byte_index(&content.layout, sel_start, Affinity::Downstream);
                let focus = ParleyCursor::from_byte_index(&content.layout, sel_end, Affinity::Downstream);
                let selection = ParleySelection::new(anchor, focus);

                for (geom, _line_idx) in selection.geometry(&content.layout) {
                    rects.push(Rect {
                        x: content_frame.x + pad + geom.x0 as f32,
                        y: content_frame.y + pad + geom.y0 as f32,
                        width: (geom.x1 - geom.x0) as f32,
                        height: (geom.y1 - geom.y0) as f32,
                    });
                }
            }
            BlockKind::BlankLine { line_count } => {
                // For blank lines, create rectangles for each selected line
                let default_line_height = 20.0f32;
                let sel_start = start.max(block_start) - block_start;
                let sel_end = end.min(block_end) - block_start;

                for i in sel_start..sel_end.min(*line_count) {
                    rects.push(Rect {
                        x: content_frame.x,
                        y: content_frame.y + (i as f32 * default_line_height),
                        width: content_frame.width,
                        height: default_line_height,
                    });
                }
            }
        }

        rects
    }
}

impl LayoutState {
    pub fn paint(&self, painter: &mut impl Painter, viewport: Rect) {
        debug!("=== PAINT PHASE ===");
        debug!("Source text: {:?}", self.debug_source);
        debug!("Root blocks: {}, total height: {}", self.root_blocks.len(), self.height);
        for (i, block) in self.root_blocks.iter().enumerate() {
            let kind = match &block.kind {
                BlockKind::Paragraph { .. } => "Paragraph",
                BlockKind::Heading { level, .. } => &format!("Heading({})", level),
                BlockKind::CodeBlock { .. } => "CodeBlock",
                BlockKind::BlockQuote => "BlockQuote",
                BlockKind::ListItem { .. } => "ListItem",
                BlockKind::Table { .. } => "Table",
                BlockKind::TableRow { .. } => "TableRow",
                BlockKind::TableCell { .. } => "TableCell",
                BlockKind::BlankLine { line_count } => &format!("BlankLine({})", line_count),
            };
            debug!("  block {}: {} range={}..{} frame={:?}", i, kind, block.range.0, block.range.1, block.container_frame);
        }
        debug!("===================");
        painter.push_clip(viewport);
        let y0 = viewport.y;
        let y1 = viewport.y + viewport.height;
        debug!("Viewport: y0={}, y1={}", y0, y1);

        let visible: Vec<_> = visible_roots(&self.root_blocks, y0, y1).collect();
        debug!("Visible blocks: {}", visible.len());
        for block in visible {
            block.paint(painter, viewport, &self.metrics);
        }
        painter.pop_clip();
    }

    /// Hit test at the given coordinates, returning the source byte offset.
    pub fn hit_test(&self, x: f32, y: f32) -> Option<HitTestResult> {
        // Find the block containing this point
        for block in &self.root_blocks {
            if block.contains_point(x, y) {
                if let Some(result) = block.hit_test(x, y, &self.metrics) {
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
    pub fn cursor_position(&self, byte_offset: usize) -> Option<CursorPosition> {
        let default_line_height = 20.0f32;

        // Handle empty document - return default position at origin
        if self.root_blocks.is_empty() {
            return Some(CursorPosition {
                x: 0.0,
                y: 0.0,
                height: default_line_height,
            });
        }

        // Prefer the LAST block that contains this position.
        // This ensures that at block boundaries (e.g., end of heading, start of paragraph),
        // the later block wins, giving the correct cursor height for the new block.
        let mut result = None;
        for block in &self.root_blocks {
            if byte_offset >= block.range.0 && byte_offset <= block.range.1 {
                if let Some(pos) = block.cursor_position(byte_offset, &self.metrics) {
                    result = Some(pos);
                }
            }
        }

        if result.is_some() {
            return result;
        }

        // If offset is beyond all blocks, position at start of new paragraph
        // Use container_frame which includes paragraph spacing
        if let Some(last) = self.root_blocks.last() {
            if let Some(container_frame) = &last.container_frame {
                return Some(CursorPosition {
                    x: container_frame.x,
                    y: container_frame.y + container_frame.height,
                    height: default_line_height,
                });
            }
        }

        // Fallback for edge cases
        Some(CursorPosition {
            x: 0.0,
            y: 0.0,
            height: default_line_height,
        })
    }

    /// Get selection rectangles for a byte range.
    pub fn selection_rects(&self, start: usize, end: usize) -> Vec<Rect> {
        let mut rects = Vec::new();
        let (sel_start, sel_end) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };

        for block in &self.root_blocks {
            rects.extend(block.selection_rects(sel_start, sel_end, &self.metrics));
        }

        rects
    }
}

#[cfg(test)]
mod cursor_tests {
    use super::*;
    use ropey::Rope;

    #[test]
    fn test_trailing_space_cursor_position() {
        let mut fcx = parley::FontContext::new();
        let mut lcx = parley::LayoutContext::new();

        // Test cursor position with trailing space
        let source = Rope::from_str("hello ");
        let mut doc = DocumentState::new(source).expect("Failed to create doc");

        // Debug: print inline tree ranges
        println!("Inline trees:");
        for (range, _tree) in &doc.inl_trees {
            println!("  range: {}..{}", range.start_byte, range.end_byte);
        }

        let layout = doc.layout(&mut fcx, &mut lcx, 800.0, 1.0);

        // Print debug info
        println!("Source: 'hello ' (6 bytes)");
        println!("Layout height: {}", layout.height);

        // Check source mapping
        for block in &layout.root_blocks {
            if let BlockKind::Paragraph { content } = &block.kind {
                println!("Paragraph source_content_end: {}", content.source_mapping.source_content_end());
            }
        }

        // Cursor at position 5 (after 'o', before space)
        let pos5 = layout.cursor_position(5);
        println!("Cursor at 5: {:?}", pos5);

        // Cursor at position 6 (after space)
        let pos6 = layout.cursor_position(6);
        println!("Cursor at 6: {:?}", pos6);

        // Both positions should be on the same line (same y coordinate)
        if let (Some(p5), Some(p6)) = (pos5, pos6) {
            println!("Y difference: {}", (p6.y - p5.y).abs());
            assert!(
                (p6.y - p5.y).abs() < 5.0,
                "Cursor should stay on same line after space. y5={}, y6={}",
                p5.y, p6.y
            );
        }
    }

    #[test]
    fn test_trailing_space_narrow_width() {
        let mut fcx = parley::FontContext::new();
        let mut lcx = parley::LayoutContext::new();

        // Test with a narrow width that might cause different behavior
        let source = Rope::from_str("hello ");
        let mut doc = DocumentState::new(source).expect("Failed to create doc");

        // Use a narrow width (100px)
        let layout = doc.layout(&mut fcx, &mut lcx, 100.0, 1.0);

        println!("\n=== Narrow width test ===");
        println!("Source: 'hello ' (6 bytes)");
        println!("Layout width: 100.0, height: {}", layout.height);

        for i in 0..=6 {
            let pos = layout.cursor_position(i);
            println!("Cursor at {}: {:?}", i, pos);
        }

        // Cursor at position 6 should be on the same line as position 5
        let pos5 = layout.cursor_position(5);
        let pos6 = layout.cursor_position(6);
        if let (Some(p5), Some(p6)) = (pos5, pos6) {
            assert!(
                (p6.y - p5.y).abs() < 5.0,
                "Cursor should stay on same line. y5={}, y6={}",
                p5.y, p6.y
            );
        }
    }

    #[test]
    fn test_trailing_space_at_wrap_boundary() {
        let mut fcx = parley::FontContext::new();
        let mut lcx = parley::LayoutContext::new();

        // Test with a width just barely fitting "hello" - the space might trigger wrap
        // "hello" is about 34 pixels wide based on earlier tests
        let source = Rope::from_str("hello ");
        let mut doc = DocumentState::new(source).expect("Failed to create doc");

        // Use a width just barely fitting hello (around 40px)
        let layout = doc.layout(&mut fcx, &mut lcx, 40.0, 1.0);

        println!("\n=== Wrap boundary test (width=40) ===");
        println!("Source: 'hello ' (6 bytes)");
        println!("Layout height: {}", layout.height);

        for i in 0..=6 {
            let pos = layout.cursor_position(i);
            println!("Cursor at {}: {:?}", i, pos);
        }

        // Even at narrow width, cursor after space should stay on same line
        // (since there's nothing to wrap to)
        let pos5 = layout.cursor_position(5);
        let pos6 = layout.cursor_position(6);
        println!("pos5={:?}, pos6={:?}", pos5, pos6);

        // Note: This test might actually show a wrapped cursor, which would explain the bug
    }

    #[test]
    fn test_incremental_typing_cursor() {
        // Simulate typing character by character like a user would
        let mut fcx = parley::FontContext::new();
        let mut lcx = parley::LayoutContext::new();

        let mut text = String::new();
        for ch in "hello world".chars() {
            text.push(ch);
            println!("\n=== After typing {:?} (text={:?}, len={}) ===", ch, text, text.len());

            let source = Rope::from_str(&text);
            let mut doc = DocumentState::new(source).expect("Failed to create doc");

            // Print inline trees
            for (range, _tree) in &doc.inl_trees {
                println!("Inline tree range: {}..{}", range.start_byte, range.end_byte);
            }

            let layout = doc.layout(&mut fcx, &mut lcx, 800.0, 1.0);

            // Check source mapping end
            for block in &layout.root_blocks {
                if let BlockKind::Paragraph { content } = &block.kind {
                    println!("source_content_end: {}", content.source_mapping.source_content_end());
                }
            }

            // Get cursor position at end of text
            let cursor_pos = text.len();
            let pos = layout.cursor_position(cursor_pos);
            println!("Cursor at {}: {:?}", cursor_pos, pos);

            // Cursor should always be on first line
            if let Some(p) = pos {
                assert!(
                    p.y < 5.0,
                    "Cursor jumped to next line after typing {:?}! y={}, text={:?}",
                    ch, p.y, text
                );
            }
        }
    }

    #[test]
    fn test_fallback_paragraph_cursor() {
        let mut fcx = parley::FontContext::new();
        let mut lcx = parley::LayoutContext::new();

        // Test cases that might trigger fallback paragraph handling
        // (incomplete markdown that tree-sitter doesn't recognize)
        for text in ["h", "he", "hel", "hell", "hello", "hello "] {
            println!("\n=== Testing: {:?} (len={}) ===", text, text.len());
            let source = Rope::from_str(text);
            let mut doc = DocumentState::new(source).expect("Failed to create doc");

            // Print tree structure
            fn print_tree(node: tree_sitter::Node, depth: usize) {
                let indent = "  ".repeat(depth);
                println!("{}{} [{}..{}]", indent, node.kind(), node.range().start_byte, node.range().end_byte);
                let mut cursor = node.walk();
                if cursor.goto_first_child() {
                    loop {
                        print_tree(cursor.node(), depth + 1);
                        if !cursor.goto_next_sibling() {
                            break;
                        }
                    }
                }
            }
            println!("Block tree:");
            print_tree(doc.blk_tree.root_node(), 0);

            let layout = doc.layout(&mut fcx, &mut lcx, 800.0, 1.0);
            println!("Layout height: {}", layout.height);

            // Check cursor at end of text
            let end_pos = layout.cursor_position(text.len());
            println!("Cursor at end ({}): {:?}", text.len(), end_pos);

            // Cursor at end should be on the first line
            if let Some(p) = end_pos {
                assert!(
                    p.y < 5.0,
                    "Cursor at end of {:?} should be on first line (y={})",
                    text, p.y
                );
            }
        }
    }

    #[test]
    fn test_trailing_space_before_newline() {
        // Regression test: cursor should stay on line 1 when moving left from newline.
        // User scenario: type "hello \n", cursor is on line 2, move left should show
        // cursor on line 1 (after the space), not visually stay on line 2.
        //
        // Root cause: tree-sitter's inline node range excludes trailing whitespace,
        // so without special handling, cursor positions after trailing spaces would
        // incorrectly be placed on the next line.
        let mut fcx = parley::FontContext::new();
        let mut lcx = parley::LayoutContext::new();

        let source = Rope::from_str("hello \n");
        let mut doc = DocumentState::new(source).expect("Failed to create doc");
        let layout = doc.layout(&mut fcx, &mut lcx, 800.0, 1.0);

        let pos5 = layout.cursor_position(5); // after 'o', before space
        let pos6 = layout.cursor_position(6); // after space, before newline
        let pos7 = layout.cursor_position(7); // after newline

        if let (Some(p5), Some(p6), Some(p7)) = (pos5, pos6, pos7) {
            // pos5 and pos6 should be on the same line
            assert!(
                (p6.y - p5.y).abs() < 5.0,
                "Cursor after space should be on same line as cursor after 'o'. y5={}, y6={}",
                p5.y, p6.y
            );

            // pos7 should be on a different line than pos6
            assert!(
                (p7.y - p6.y).abs() > 10.0,
                "Cursor after newline should be on different line than cursor after space. y6={}, y7={}",
                p6.y, p7.y
            );
        }
    }

}

#[cfg(test)]
mod list_tests {
    use super::*;
    use ropey::Rope;

    /// Regression test: incomplete list markers should not crash.
    /// This tests the case where tree-sitter creates ERROR nodes with
    /// list_marker_* nodes directly inside (without list_item wrapper).
    #[test]
    fn test_incomplete_list_markers_no_crash() {
        let mut fcx = parley::FontContext::new();
        let mut lcx = parley::LayoutContext::new();

        // Test various incomplete list syntaxes that previously caused panics
        for text in ["- ", "* ", "+ ", "1. ", "1)", "10. "] {
            let source = Rope::from_str(text);
            let mut doc = DocumentState::new(source)
                .expect(&format!("Failed to create doc for {:?}", text));
            // Should not panic
            let _layout = doc.layout(&mut fcx, &mut lcx, 800.0, 1.0);
        }
    }

    #[test]
    fn test_complete_list_items() {
        let mut fcx = parley::FontContext::new();
        let mut lcx = parley::LayoutContext::new();

        // Test complete list items
        for text in ["- hello", "* world", "+ test", "1. first", "2. second"] {
            let source = Rope::from_str(text);
            let mut doc = DocumentState::new(source)
                .expect(&format!("Failed to create doc for {:?}", text));
            let layout = doc.layout(&mut fcx, &mut lcx, 800.0, 1.0);
            assert!(layout.height > 0.0, "Layout should have positive height for {:?}", text);
        }
    }
}
