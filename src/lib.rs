pub mod vello_painter;
use anyhow::Result;
use log::trace;
use parley::LineHeight;
use parley::TextStyle;
pub use parley::fontique;
use parley::{
    FontStack, FontStyle, FontWeight, GenericFamily, Layout, LayoutContext, StyleProperty,
};
use peniko::Color;
use ropey::Rope;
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

pub struct InlineContent {
    pub layout: Layout<Brush>,
    pub links: Vec<Link>,
    pub code_spans: Vec<(usize, usize)>,
    pub strikethroughs: Vec<(usize, usize)>,
    pub images: Vec<Image>,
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
            paragraph_spacing: 12.0,
            heading1_spacing: 24.0,
            heading2_spacing: 20.0,
            heading3_spacing: 16.0,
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
                    // - If it doesn't fit, shrink columns to fit and then wrap cells.
                    let wrap_cells = total_natural > available_for_content && total_natural > 0.0;
                    if wrap_cells {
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
                    // let total_natural: f32 = col_widths.iter().sum();

                    // if total_natural > available_for_content && total_natural > 0.0 {
                    //     let scale = available_for_content / total_natural;
                    //     for w in &mut col_widths {
                    //         *w *= scale;
                    //     }
                    // }

                    // let cols_sum: f32 = col_widths.iter().sum();
                    // let mut used_w = border_total + cols_sum;
                    // if used_w > available_width {
                    //     // Shouldn't happen after the scale-down above, but clamp defensively.
                    //     used_w = available_width;
                    // }

                    // // Make the block itself hug horizontally.
                    // frame.width = used_w;
                    // content_frame.width = used_w;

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
                                    let cell_w = (col_widths[col_idx]
                                        - metrics.table_cell_padding * 2.0)
                                        .max(0.0);
                                    content.layout.break_all_lines(Some(cell_w));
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
            return;
        }

        match &self.kind {
            BlockKind::Paragraph { content: ic } => {
                painter.draw_text(&ic.layout, content.x, content.y);
            }

            BlockKind::Heading { content: ic, .. } => {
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
        }
    }
}

pub struct LayoutState {
    pub root_blocks: Vec<LayoutBlock>,
    pub height: f32,
    metrics: LayoutMetrics,
}

impl DocumentState {
    pub fn new(source: Rope) -> Result<Self> {
        let mut parser = Parser::new();
        let blk_lang = LANGUAGE.into();
        let inl_lang = INLINE_LANGUAGE.into();
        let len = source.len_bytes();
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
        range: &Range,
        style: &TextStyle<Brush>,
        fcx: &mut parley::FontContext,
        lcx: &mut LayoutContext<Brush>,
        display_scale: f32,
    ) -> InlineContent {
        // Parley layout stuff
        let mut builder = lcx.tree_builder(fcx, display_scale, true, style);
        let bold_style = StyleProperty::FontWeight(FontWeight::BOLD);
        let italic_style = StyleProperty::FontStyle(FontStyle::Italic);
        let monospace_style: StyleProperty<_> = GenericFamily::Monospace.into();
        let link_style: StyleProperty<_> =
            StyleProperty::Brush(Brush(Color::from_rgba8(0, 102, 204, 255)));

        trace!(
            "laying out slice: {:?}",
            self.source
                .byte_slice(range.start_byte..range.end_byte)
                .as_str()
        );

        // each block should only have one inline tree
        let inline_root = self.inline_trees_in_range(range);
        assert!(inline_root.len() == 1);
        let tree = inline_root[0];

        let mut links: Vec<Link> = Vec::new();
        let mut code_spans: Vec<(usize, usize)> = Vec::new();
        let strikethroughs: Vec<(usize, usize)> = Vec::new();
        let images: Vec<Image> = Vec::new();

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

                        let slice = self.source.byte_slice(span_start..span_stop);
                        for chunk in slice.chunks() {
                            builder.push_text(chunk);
                        }

                        if is_strong {
                            builder.push_style_modification_span(&[bold_style.clone()]);
                        } else {
                            builder.push_style_modification_span(&[italic_style.clone()]);
                        };

                        span_start = node.range().start_byte + delim_len;
                    }
                    "code_span" => {
                        let span_stop = node.range().start_byte;
                        let slice = self.source.byte_slice(span_start..span_stop);
                        for chunk in slice.chunks() {
                            builder.push_text(chunk);
                        }
                        builder.push_style_modification_span(&[monospace_style.clone()]);
                        span_start = node.range().start_byte + 1;
                        let span_stop = node.range().end_byte - 1;
                        code_spans.push((span_start, span_stop));
                    }
                    "inline_link" => {
                        // Output text before the link
                        let span_stop = node.range().start_byte;
                        let slice = self.source.byte_slice(span_start..span_stop);
                        for chunk in slice.chunks() {
                            builder.push_text(chunk);
                        }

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
                        if span_stop > span_start {
                            let slice = self.source.byte_slice(span_start..span_stop);
                            for chunk in slice.chunks() {
                                builder.push_text(chunk);
                            }
                        }
                        span_start = node.range().end_byte;
                    }
                    "link_destination" => {
                        // Skip the URL entirely
                        let span_stop = node.range().start_byte;
                        if span_stop > span_start {
                            let slice = self.source.byte_slice(span_start..span_stop);
                            for chunk in slice.chunks() {
                                builder.push_text(chunk);
                            }
                        }
                        span_start = node.range().end_byte;
                    }
                    ">" => {
                        // Block quote continuation marker - output text before it, then skip it and any following space
                        let span_stop = node.range().start_byte;
                        if span_stop > span_start {
                            let slice = self.source.byte_slice(span_start..span_stop);
                            for chunk in slice.chunks() {
                                builder.push_text(chunk);
                            }
                        }
                        // Skip the ">" and any following whitespace (typically "> ")
                        let mut skip_end = node.range().end_byte;
                        while skip_end < range.end_byte {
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
                let mut terminate_node_at_offset = |offset: usize, pop: bool| {
                    let span_stop = node.range().end_byte - offset;
                    let slice = self.source.byte_slice(span_start..span_stop);
                    for chunk in slice.chunks() {
                        builder.push_text(chunk);
                    }
                    if pop {
                        builder.pop_style_span();
                    }
                    node.range().end_byte
                };
                match node.kind() {
                    "strong_emphasis" => {
                        span_start = terminate_node_at_offset(2, true);
                    }
                    "emphasis" => {
                        span_start = terminate_node_at_offset(1, true);
                    }
                    "code_span" => {
                        span_start = terminate_node_at_offset(1, true); // Skip closing backtick
                    }
                    "inline_link" => {
                        // Pop the blue color attrs
                        builder.pop_style_span();
                        // Skip past "](...)" to the end of the link
                        span_start = node.range().end_byte;
                    }
                    "inline" => {
                        span_start = terminate_node_at_offset(0, false);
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

        let (layout, _) = builder.build();
        InlineContent {
            layout,
            links,
            code_spans,
            strikethroughs,
            images,
        }
    }

    fn inline_trees_in_range(&self, range: &Range) -> Vec<&Tree> {
        self.inl_trees
            .iter()
            .filter(|(r, _)| range.start_byte <= r.start_byte && r.end_byte <= range.end_byte)
            .map(|(_, t)| t)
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

        loop {
            let node = cursor.node();
            trace!("visiting block node: {:?}, entering={}", node, entering);
            if entering {
                match node.kind() {
                    "atx_heading" => {
                        let level = self.extract_atx_heading_level(&mut cursor);
                        let style = style_stack.push_heading(level);
                        let content =
                            self.layout_inline_node(&node.range(), style, fcx, lcx, display_scale);
                        style_stack.pop();
                        let mut block = LayoutBlock {
                            kind: BlockKind::Heading { level, content },
                            children: vec![],
                            range: (node.range().start_byte, node.range().end_byte),
                            container_frame: None,
                            content_frame: None,
                        };

                        if let Some(parent) = block_stack.last_mut() {
                            parent.children.push(block);
                        } else {
                            height += block.compute_layout(0.0, height, width, &metrics);
                            roots.push(block);
                        }
                    }
                    "paragraph" => {
                        let style = style_stack.current();
                        let content =
                            self.layout_inline_node(&node.range(), style, fcx, lcx, display_scale);
                        let mut block = LayoutBlock {
                            kind: BlockKind::Paragraph { content },
                            range: (node.range().start_byte, node.range().end_byte),
                            children: Vec::new(),
                            container_frame: None,
                            content_frame: None,
                        };

                        if let Some(parent) = block_stack.last_mut() {
                            parent.children.push(block);
                        } else {
                            height += block.compute_layout(0.0, height, width, &metrics);
                            roots.push(block);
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
                        let mut block = LayoutBlock {
                            kind: BlockKind::CodeBlock {
                                layout: code_layout,
                            },
                            range: (node.range().start_byte, node.range().end_byte),
                            children: vec![],
                            container_frame: None,
                            content_frame: None,
                        };

                        if let Some(parent) = block_stack.last_mut() {
                            parent.children.push(block);
                        } else {
                            height += block.compute_layout(0.0, height, width, &metrics);
                            roots.push(block);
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
                        let mut block = LayoutBlock {
                            kind: BlockKind::CodeBlock {
                                layout: code_layout,
                            },
                            range: (node.range().start_byte, node.range().end_byte),
                            children: vec![],
                            container_frame: None,
                            content_frame: None,
                        };
                        if let Some(parent) = block_stack.last_mut() {
                            parent.children.push(block);
                        } else {
                            height += block.compute_layout(0.0, height, width, &metrics);
                            roots.push(block);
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
                        let style = style_stack.current();
                        let block = block_stack
                            .last_mut()
                            .expect("list marker can't be a root node!");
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
                    "list_marker_dot" | "parenthesis" => {
                        let style = style_stack.current();
                        let block = block_stack
                            .last_mut()
                            .expect("list marker can't be a root node!");
                        let range = node.range();
                        let marker_text = self
                            .source
                            .byte_slice(range.start_byte..range.end_byte - 2)
                            .as_str()
                            .unwrap_or("1");
                        let number = marker_text.parse::<u32>().unwrap();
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
                            self.layout_inline_node(&node.range(), style, fcx, lcx, display_scale);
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
                        if let Some(parent) = block_stack.last_mut() {
                            parent.children.push(block);
                        } else {
                            height += block.compute_layout(0.0, height, width, &metrics);
                            roots.push(block);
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

        LayoutState {
            root_blocks: roots,
            height,
            metrics,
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

impl LayoutState {
    pub fn paint(&self, painter: &mut impl Painter, viewport: Rect) {
        painter.push_clip(viewport);
        let y0 = viewport.y;
        let y1 = viewport.y + viewport.height;

        for block in visible_roots(&self.root_blocks, y0, y1) {
            block.paint(painter, viewport, &self.metrics);
        }
        painter.pop_clip();
    }
}
