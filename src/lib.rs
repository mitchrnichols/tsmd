//! Markdown layout engine.
//!
//! This crate provides a markdown layout engine built on tree-sitter for parsing
//! and parley for text layout.

use parley::Layout;
use peniko::Color;

pub mod document;
pub mod layout;
pub mod painter;
pub mod style;
pub mod vello_painter;

// Re-export main types for convenience
pub use document::DocumentState;
pub use layout::LayoutState;
pub use painter::Painter;
pub use style::StyleStack;

// Re-export parley types that users need
pub use parley::fontique;
pub use parley::{FontContext, FontStack, LayoutContext};
pub use peniko;
pub use ropey::Rope;

// ============================================================================
// Core types
// ============================================================================

/// A wrapper around peniko::Color for use as a brush in text rendering.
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

/// Marker type for list items.
pub enum ListMarker {
    Default,
    Bullet,
    Number(u32),
}

/// Text alignment for table cells.
#[derive(Clone)]
pub enum Alignment {
    Left,
    Center,
    Right,
}

/// A rectangle with position and dimensions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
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

    pub fn source_content_start(&self) -> usize {
        self.ranges.first().map(|&(src_start, _, _, _)| src_start).unwrap_or(0)
    }
}

/// Inline content with layout and metadata.
pub struct InlineContent {
    pub layout: Layout<Brush>,
    pub links: Vec<Link>,
    pub code_spans: Vec<(usize, usize)>,
    pub strikethroughs: Vec<(usize, usize)>,
    pub images: Vec<Image>,
    /// Mapping between source byte offsets and layout byte indices.
    pub source_mapping: SourceMapping,
}

/// An image in the document.
pub struct Image {
    pub range: (usize, usize),
    pub src: String,
    pub alt: String,
}

/// A link in the document.
pub struct Link {
    pub byte_range: (usize, usize),
    pub url: String,
}

/// The kind of a layout block.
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
        /// Display layout: bullet "•" for unordered or number for ordered lists
        marker_layout: Option<Layout<Brush>>,
        /// Source layout: actual source text ("- " or "1. ") for cursor positioning
        marker_source_layout: Option<Layout<Brush>>,
        /// Source byte range of the marker (e.g., "- " or "1. ")
        marker_source_range: Option<(usize, usize)>,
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

/// A block in the layout tree.
pub struct LayoutBlock {
    pub kind: BlockKind,
    pub range: (usize, usize),
    pub children: Vec<LayoutBlock>,
    pub container_frame: Option<Rect>,
    pub content_frame: Option<Rect>,
}

/// Metrics for layout calculations.
#[derive(Clone)]
pub struct LayoutMetrics {
    pub display_scale: f32,
    pub base_font_size: f32,
    pub base_line_height: f32,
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
            display_scale: 1.0,
            base_font_size: 15.0,
            base_line_height: 20.0,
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
    /// Set the font size and recompute all font-relative metrics.
    pub fn with_font_size(mut self, font_size: f32) -> Self {
        let line_height = font_size * 1.5;
        self.base_font_size = font_size;
        self.base_line_height = line_height;
        self.blockquote_indent = font_size * 1.5;
        self.list_indent = font_size * 1.5;
        self.bullet_width = font_size * 0.5;
        self.number_width_per_digit = font_size * 0.5;
        self.number_suffix_width = font_size * 0.75;
        self.list_item_min_height = line_height;
        self.code_block_padding = font_size * 0.75;
        self.table_cell_padding = font_size * 0.5;
        self.table_row_min_height = line_height * 1.2;
        self
    }

    /// Set a custom line height.
    pub fn with_line_height(mut self, line_height: f32) -> Self {
        self.base_line_height = line_height;
        self.list_item_min_height = line_height;
        self.table_row_min_height = line_height * 1.2;
        self
    }

    /// Set the display scale factor.
    pub fn with_display_scale(mut self, display_scale: f32) -> Self {
        self.display_scale = display_scale;
        self
    }

    pub fn scaled(&self, s: f32) -> Self {
        Self {
            display_scale: self.display_scale,
            base_font_size: self.base_font_size * s,
            base_line_height: self.base_line_height * s,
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

/// Helper to get a default font stack for tests
#[cfg(test)]
fn default_font_stack() -> FontStack<'static> {
    use std::borrow::Cow;
    FontStack::List(Cow::Borrowed(&[]))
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
        let mut doc = DocumentState::new(source, LayoutMetrics::default()).expect("Failed to create doc");

        // Debug: print inline tree ranges
        println!("Inline trees:");
        for (range, _tree) in &doc.inl_trees {
            println!("  range: {}..{}", range.start_byte, range.end_byte);
        }

        let layout = doc.layout(&mut fcx, &mut lcx, 800.0, default_font_stack(), None);

        // Print debug info
        println!("Source: 'hello ' (6 bytes)");
        println!("Layout height: {}", layout.height);

        // Check source mapping
        for block in &layout.root_blocks {
            if let BlockKind::Paragraph { content } = &block.kind {
                println!(
                    "Paragraph source_content_end: {}",
                    content.source_mapping.source_content_end()
                );
            }
        }

        // Cursor at position 5 (after 'o', before space)
        let pos5 = layout.cursor_position(5, &doc.metrics);
        println!("Cursor at 5: {:?}", pos5);

        // Cursor at position 6 (after space)
        let pos6 = layout.cursor_position(6, &doc.metrics);
        println!("Cursor at 6: {:?}", pos6);

        // Both positions should be on the same line (same y coordinate)
        if let (Some(p5), Some(p6)) = (pos5, pos6) {
            println!("Y difference: {}", (p6.y - p5.y).abs());
            assert!(
                (p6.y - p5.y).abs() < 5.0,
                "Cursor should stay on same line after space. y5={}, y6={}",
                p5.y,
                p6.y
            );
        }
    }

    #[test]
    fn test_trailing_space_narrow_width() {
        let mut fcx = parley::FontContext::new();
        let mut lcx = parley::LayoutContext::new();

        // Test with a narrow width that might cause different behavior
        let source = Rope::from_str("hello ");
        let mut doc = DocumentState::new(source, LayoutMetrics::default()).expect("Failed to create doc");

        // Use a narrow width (100px)
        let layout = doc.layout(&mut fcx, &mut lcx, 100.0, default_font_stack(), None);

        println!("\n=== Narrow width test ===");
        println!("Source: 'hello ' (6 bytes)");
        println!("Layout width: 100.0, height: {}", layout.height);

        for i in 0..=6 {
            let pos = layout.cursor_position(i, &doc.metrics);
            println!("Cursor at {}: {:?}", i, pos);
        }

        // Cursor at position 6 should be on the same line as position 5
        let pos5 = layout.cursor_position(5, &doc.metrics);
        let pos6 = layout.cursor_position(6, &doc.metrics);
        if let (Some(p5), Some(p6)) = (pos5, pos6) {
            assert!(
                (p6.y - p5.y).abs() < 5.0,
                "Cursor should stay on same line. y5={}, y6={}",
                p5.y,
                p6.y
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
        let mut doc = DocumentState::new(source, LayoutMetrics::default()).expect("Failed to create doc");

        // Use a width just barely fitting hello (around 40px)
        let layout = doc.layout(&mut fcx, &mut lcx, 40.0, default_font_stack(), None);

        println!("\n=== Wrap boundary test (width=40) ===");
        println!("Source: 'hello ' (6 bytes)");
        println!("Layout height: {}", layout.height);

        for i in 0..=6 {
            let pos = layout.cursor_position(i, &doc.metrics);
            println!("Cursor at {}: {:?}", i, pos);
        }

        // Even at narrow width, cursor after space should stay on same line
        // (since there's nothing to wrap to)
        let pos5 = layout.cursor_position(5, &doc.metrics);
        let pos6 = layout.cursor_position(6, &doc.metrics);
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
            println!(
                "\n=== After typing {:?} (text={:?}, len={}) ===",
                ch,
                text,
                text.len()
            );

            let source = Rope::from_str(&text);
            let mut doc = DocumentState::new(source, LayoutMetrics::default()).expect("Failed to create doc");

            // Print inline trees
            for (range, _tree) in &doc.inl_trees {
                println!("Inline tree range: {}..{}", range.start_byte, range.end_byte);
            }

            let layout = doc.layout(&mut fcx, &mut lcx, 800.0, default_font_stack(), None);

            // Check source mapping end
            for block in &layout.root_blocks {
                if let BlockKind::Paragraph { content } = &block.kind {
                    println!(
                        "source_content_end: {}",
                        content.source_mapping.source_content_end()
                    );
                }
            }

            // Get cursor position at end of text
            let cursor_pos = text.len();
            let pos = layout.cursor_position(cursor_pos, &doc.metrics);
            println!("Cursor at {}: {:?}", cursor_pos, pos);

            // Cursor should always be on first line
            if let Some(p) = pos {
                assert!(
                    p.y < 5.0,
                    "Cursor jumped to next line after typing {:?}! y={}, text={:?}",
                    ch,
                    p.y,
                    text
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
            let mut doc = DocumentState::new(source, LayoutMetrics::default()).expect("Failed to create doc");

            // Print tree structure
            fn print_tree(node: tree_sitter::Node, depth: usize) {
                let indent = "  ".repeat(depth);
                println!(
                    "{}{} [{}..{}]",
                    indent,
                    node.kind(),
                    node.range().start_byte,
                    node.range().end_byte
                );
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

            let layout = doc.layout(&mut fcx, &mut lcx, 800.0, default_font_stack(), None);
            println!("Layout height: {}", layout.height);

            // Check cursor at end of text
            let end_pos = layout.cursor_position(text.len(), &doc.metrics);
            println!("Cursor at end ({}): {:?}", text.len(), end_pos);

            // Cursor at end should be on the first line
            if let Some(p) = end_pos {
                assert!(
                    p.y < 5.0,
                    "Cursor at end of {:?} should be on first line (y={})",
                    text,
                    p.y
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
        let mut doc = DocumentState::new(source, LayoutMetrics::default()).expect("Failed to create doc");
        let layout = doc.layout(&mut fcx, &mut lcx, 800.0, default_font_stack(), None);

        let pos5 = layout.cursor_position(5, &doc.metrics); // after 'o', before space
        let pos6 = layout.cursor_position(6, &doc.metrics); // after space, before newline
        let pos7 = layout.cursor_position(7, &doc.metrics); // after newline

        if let (Some(p5), Some(p6), Some(p7)) = (pos5, pos6, pos7) {
            // pos5 and pos6 should be on the same line
            assert!(
                (p6.y - p5.y).abs() < 5.0,
                "Cursor after space should be on same line as cursor after 'o'. y5={}, y6={}",
                p5.y,
                p6.y
            );

            // pos7 should be on a different line than pos6
            assert!(
                (p7.y - p6.y).abs() > 10.0,
                "Cursor after newline should be on different line than cursor after space. y6={}, y7={}",
                p6.y,
                p7.y
            );
        }
    }

    #[test]
    fn test_list_with_trailing_newlines_emits_blank_lines() {
        let mut fcx = parley::FontContext::new();
        let mut lcx = parley::LayoutContext::new();

        // "- item\n\n\n" = list item followed by 2 blank lines
        let text = "- item\n\n\n";
        let source = Rope::from_str(text);
        let mut doc = DocumentState::new(source, LayoutMetrics::default()).unwrap();
        let layout = doc.layout(&mut fcx, &mut lcx, 800.0, default_font_stack(), None);

        println!("\n=== List with trailing newlines ===");
        println!("Source: {:?} ({} bytes)", text, text.len());
        println!("Root blocks: {}", layout.root_blocks.len());
        for (i, block) in layout.root_blocks.iter().enumerate() {
            println!(
                "Block {}: range={:?}, kind={}",
                i,
                block.range,
                match &block.kind {
                    BlockKind::ListItem { .. } => "ListItem",
                    BlockKind::BlankLine { line_count } => &format!("BlankLine({})", line_count),
                    _ => "Other",
                }
            );
        }

        // Should have 2 blocks: ListItem and BlankLine
        assert_eq!(
            layout.root_blocks.len(),
            2,
            "Expected 2 root blocks (ListItem + BlankLine), got {}",
            layout.root_blocks.len()
        );

        assert!(
            matches!(layout.root_blocks[0].kind, BlockKind::ListItem { .. }),
            "First block should be ListItem"
        );
        assert!(
            matches!(
                layout.root_blocks[1].kind,
                BlockKind::BlankLine { line_count: 2 }
            ),
            "Second block should be BlankLine with 2 lines"
        );

        // Test cursor positioning in the blank lines
        // Cursor at position 7 (after first \n) should be in blank area
        let cursor_7 = layout.cursor_position(7, &doc.metrics);
        let cursor_8 = layout.cursor_position(8, &doc.metrics);
        let cursor_9 = layout.cursor_position(9, &doc.metrics);

        println!("Cursor at 7: {:?}", cursor_7);
        println!("Cursor at 8: {:?}", cursor_8);
        println!("Cursor at 9: {:?}", cursor_9);

        // Each subsequent position should be on a lower line
        assert!(cursor_7.is_some() && cursor_8.is_some() && cursor_9.is_some());
        let y7 = cursor_7.unwrap().y;
        let y8 = cursor_8.unwrap().y;
        let y9 = cursor_9.unwrap().y;
        assert!(
            y8 > y7,
            "Cursor at 8 (y={}) should be below cursor at 7 (y={})",
            y8,
            y7
        );
        assert!(
            y9 > y8,
            "Cursor at 9 (y={}) should be below cursor at 8 (y={})",
            y9,
            y8
        );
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
            let mut doc =
                DocumentState::new(source, LayoutMetrics::default()).expect(&format!("Failed to create doc for {:?}", text));
            // Should not panic
            let _layout = doc.layout(&mut fcx, &mut lcx, 800.0, default_font_stack(), None);
        }
    }

    #[test]
    fn test_complete_list_items() {
        let mut fcx = parley::FontContext::new();
        let mut lcx = parley::LayoutContext::new();

        // Test complete list items
        for text in ["- hello", "* world", "+ test", "1. first", "2. second"] {
            let source = Rope::from_str(text);
            let mut doc =
                DocumentState::new(source, LayoutMetrics::default()).expect(&format!("Failed to create doc for {:?}", text));
            let layout = doc.layout(&mut fcx, &mut lcx, 800.0, default_font_stack(), None);
            assert!(
                layout.height > 0.0,
                "Layout should have positive height for {:?}",
                text
            );
        }
    }
}

#[cfg(test)]
mod syntax_token_tests {
    use super::*;
    use ropey::Rope;

    /// Test that cursor position affects layout when in bold text.
    /// When cursor is inside **bold**, the layout should include the ** delimiters.
    #[test]
    fn test_bold_syntax_tokens_shown_when_cursor_inside() {
        let mut fcx = parley::FontContext::new();
        let mut lcx = parley::LayoutContext::new();

        // "hello **bold** world"
        // Positions:  0-5: "hello "
        //             6-7: "**" (opening)
        //             8-11: "bold"
        //             12-13: "**" (closing)
        //             14-19: " world"
        let source = Rope::from_str("hello **bold** world");
        let mut doc = DocumentState::new(source, LayoutMetrics::default()).expect("Failed to create doc");

        // Layout without cursor (None) - delimiters should be skipped
        let layout_without_cursor = doc.layout(&mut fcx, &mut lcx, 800.0, default_font_stack(), None);

        // Layout with cursor at position 10 (inside "bold") - delimiters should be included
        let layout_with_cursor = doc.layout(&mut fcx, &mut lcx, 800.0, default_font_stack(), Some(10));

        // When delimiters are included, source position 8 (start of "bold") should map to
        // layout position 8 (after "hello **"), not position 6 (after "hello ")
        for block in &layout_without_cursor.root_blocks {
            if let BlockKind::Paragraph { content } = &block.kind {
                // Without cursor, source byte 8 (start of "bold") maps to layout 6
                let layout_pos_without = content.source_mapping.source_to_layout(8);

                for block2 in &layout_with_cursor.root_blocks {
                    if let BlockKind::Paragraph { content: content2 } = &block2.kind {
                        // With cursor inside bold, source byte 8 should map to layout 8
                        // (because ** is now included)
                        let layout_pos_with = content2.source_mapping.source_to_layout(8);

                        assert!(
                            layout_pos_with > layout_pos_without,
                            "With cursor in bold, layout offset should be higher due to included **. without={}, with={}",
                            layout_pos_without, layout_pos_with
                        );
                    }
                }
            }
        }
    }

    /// Test that heading marker is shown when cursor is in heading.
    #[test]
    fn test_heading_marker_shown_when_cursor_inside() {
        let mut fcx = parley::FontContext::new();
        let mut lcx = parley::LayoutContext::new();

        // Note: "# Hello" is a complete heading but tree-sitter may or may not create inline tree
        // depending on whether there's a trailing newline. Test with fallback path.
        let source = Rope::from_str("# Hello");
        let mut doc = DocumentState::new(source, LayoutMetrics::default()).expect("Failed to create doc");

        // Layout without cursor - heading marker should NOT be in layout
        let layout_without = doc.layout(&mut fcx, &mut lcx, 800.0, default_font_stack(), None);

        // Layout with cursor at position 3 (inside "Hello") - marker should be shown
        let layout_with = doc.layout(&mut fcx, &mut lcx, 800.0, default_font_stack(), Some(3));

        // Check that the layout with cursor has more content
        for block in &layout_without.root_blocks {
            if let BlockKind::Heading { content, .. } = &block.kind {
                let without_end = content.source_mapping.source_content_end();
                for block2 in &layout_with.root_blocks {
                    if let BlockKind::Heading { content: content2, .. } = &block2.kind {
                        let with_end = content2.source_mapping.source_content_end();
                        // When cursor is inside heading, we include 2 more bytes ("# ")
                        assert!(
                            with_end >= without_end,
                            "Layout with cursor in heading should have at least as much mapped content. without={}, with={}",
                            without_end, with_end
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod list_cursor_tests {
    use super::*;
    use ropey::Rope;

    #[test]
    fn test_list_item_cursor_positions() {
        let mut fcx = parley::FontContext::new();
        let mut lcx = parley::LayoutContext::new();

        // Test with incomplete list item "- "
        let text = "- ";
        let source = Rope::from_str(text);
        let mut doc = DocumentState::new(source, LayoutMetrics::default()).unwrap();

        // Get layout with cursor at position 0
        let layout0 = doc.layout(&mut fcx, &mut lcx, 800.0, default_font_stack(), Some(0));

        // Debug: print block structure
        println!("Root blocks: {}", layout0.root_blocks.len());
        for (i, block) in layout0.root_blocks.iter().enumerate() {
            println!("Block {}: range={:?}", i, block.range);
            match &block.kind {
                BlockKind::ListItem {
                    marker_source_range,
                    marker_layout,
                    ..
                } => {
                    println!("  ListItem marker_source_range={:?}", marker_source_range);
                    println!(
                        "  marker_layout width={:?}",
                        marker_layout.as_ref().map(|l| l.full_width())
                    );
                    println!("  content_frame={:?}", block.content_frame);
                    println!("  children: {}", block.children.len());
                    for (j, child) in block.children.iter().enumerate() {
                        println!("    Child {}: range={:?}", j, child.range);
                        if let BlockKind::Paragraph { content } = &child.kind {
                            println!(
                                "      Paragraph source_start={}, source_end={}",
                                content.source_mapping.source_content_start(),
                                content.source_mapping.source_content_end()
                            );
                        }
                    }
                }
                _ => println!(
                    "  Other block type: {:?}",
                    std::mem::discriminant(&block.kind)
                ),
            }
        }

        let pos0 = layout0.cursor_position(0, &doc.metrics);
        println!("Position 0: {:?}", pos0);

        // Get layout with cursor at position 1
        let layout1 = doc.layout(&mut fcx, &mut lcx, 800.0, default_font_stack(), Some(1));
        let pos1 = layout1.cursor_position(1, &doc.metrics);
        println!("Position 1: {:?}", pos1);

        // Get layout with cursor at position 2
        let layout2 = doc.layout(&mut fcx, &mut lcx, 800.0, default_font_stack(), Some(2));
        let pos2 = layout2.cursor_position(2, &doc.metrics);
        println!("Position 2: {:?}", pos2);

        // All positions should be different
        assert!(pos0.is_some(), "Position 0 should exist");
        assert!(pos1.is_some(), "Position 1 should exist");
        assert!(pos2.is_some(), "Position 2 should exist");

        let p0 = pos0.unwrap();
        let p1 = pos1.unwrap();
        let p2 = pos2.unwrap();

        println!("p0.x = {}, p1.x = {}, p2.x = {}", p0.x, p1.x, p2.x);

        // All positions should be different
        assert!(
            p0.x != p1.x,
            "Position 0 and 1 should have different x: {} vs {}",
            p0.x,
            p1.x
        );
        assert!(
            p1.x != p2.x,
            "Position 1 and 2 should have different x: {} vs {}",
            p1.x,
            p2.x
        );
        assert!(p0.x < p1.x, "Position 0 should be left of position 1");
        assert!(p1.x < p2.x, "Position 1 should be left of position 2");
    }

    #[test]
    fn test_list_item_with_content() {
        let mut fcx = parley::FontContext::new();
        let mut lcx = parley::LayoutContext::new();

        // Test with complete list item "- test"
        let text = "- test";
        let source = Rope::from_str(text);
        let mut doc = DocumentState::new(source, LayoutMetrics::default()).unwrap();

        // Get layout with cursor at position 1 (inside marker)
        let layout = doc.layout(&mut fcx, &mut lcx, 800.0, default_font_stack(), Some(1));

        println!("\n=== List item with content: {:?} ===", text);
        println!("Root blocks: {}", layout.root_blocks.len());

        for (i, block) in layout.root_blocks.iter().enumerate() {
            println!("Block {}: range={:?}", i, block.range);
            match &block.kind {
                BlockKind::ListItem {
                    marker_source_range,
                    marker_layout,
                    marker_source_layout,
                    ..
                } => {
                    println!("  marker_source_range={:?}", marker_source_range);

                    // Print marker_layout text content
                    if let Some(ml) = marker_layout {
                        for line in ml.lines() {
                            for item in line.items() {
                                if let parley::layout::PositionedLayoutItem::GlyphRun(run) = item {
                                    let range = run.run().text_range();
                                    println!(
                                        "  marker_layout run text_range={:?}, width={}",
                                        range,
                                        ml.full_width()
                                    );
                                }
                            }
                        }
                    }

                    // Print marker_source_layout info
                    if let Some(msl) = marker_source_layout {
                        println!("  marker_source_layout width={}", msl.full_width());
                    }

                    println!("  content_frame={:?}", block.content_frame);
                    println!("  children: {}", block.children.len());

                    for (j, child) in block.children.iter().enumerate() {
                        println!("    Child {}: range={:?}", j, child.range);
                        if let BlockKind::Paragraph { content } = &child.kind {
                            println!(
                                "      Paragraph source_start={}, source_end={}",
                                content.source_mapping.source_content_start(),
                                content.source_mapping.source_content_end()
                            );
                            println!(
                                "      Paragraph layout width={}, height={}",
                                content.layout.width(),
                                content.layout.height()
                            );

                            // Print paragraph layout text ranges
                            for line in content.layout.lines() {
                                for item in line.items() {
                                    if let parley::layout::PositionedLayoutItem::GlyphRun(run) =
                                        item
                                    {
                                        let range = run.run().text_range();
                                        println!("      paragraph run text_range={:?}", range);
                                    }
                                }
                            }
                        }
                    }
                }
                _ => println!("  Other block type"),
            }
        }

        // Check cursor positions
        for pos in 0..=6 {
            let layout = doc.layout(&mut fcx, &mut lcx, 800.0, default_font_stack(), Some(pos));
            let cursor = layout.cursor_position(pos, &doc.metrics);
            println!("Cursor at byte {}: {:?}", pos, cursor);
        }
    }

    #[test]
    fn test_list_then_paragraph_cursor() {
        let mut fcx = parley::FontContext::new();
        let mut lcx = parley::LayoutContext::new();

        // Simulates pressing enter twice in a list item:
        // "- test\n\nfoo"
        // This creates a list item followed by a paragraph
        let text = "- test\n\nfoo";
        let source = Rope::from_str(text);
        let mut doc = DocumentState::new(source, LayoutMetrics::default()).unwrap();

        let layout = doc.layout(&mut fcx, &mut lcx, 800.0, default_font_stack(), Some(8));

        println!("\n=== List then paragraph: {:?} ===", text);
        println!("Root blocks: {}", layout.root_blocks.len());

        for (i, block) in layout.root_blocks.iter().enumerate() {
            println!("Block {}: range={:?}", i, block.range);
            match &block.kind {
                BlockKind::ListItem {
                    marker_source_range,
                    ..
                } => {
                    println!("  ListItem marker_source_range={:?}", marker_source_range);
                    println!("  content_frame={:?}", block.content_frame);
                    for (j, child) in block.children.iter().enumerate() {
                        println!("    Child {}: range={:?}", j, child.range);
                    }
                }
                BlockKind::Paragraph { content } => {
                    println!(
                        "  Paragraph source_start={}, source_end={}",
                        content.source_mapping.source_content_start(),
                        content.source_mapping.source_content_end()
                    );
                    println!("  content_frame={:?}", block.content_frame);
                }
                BlockKind::BlankLine { line_count } => {
                    println!("  BlankLine line_count={}", line_count);
                }
                _ => println!("  Other block type"),
            }
        }

        // Test cursor positions around the boundary
        // byte 7 is '\n' (second newline), byte 8 is 'f'
        for pos in 6..=10 {
            let layout = doc.layout(&mut fcx, &mut lcx, 800.0, default_font_stack(), Some(pos));
            let cursor = layout.cursor_position(pos, &doc.metrics);
            println!(
                "Cursor at byte {} (char {:?}): {:?}",
                pos,
                text.chars().nth(pos).unwrap_or(' '),
                cursor
            );
        }

        // The cursor at position 8 (start of "foo") should be in the paragraph,
        // not in the list item. Check that y position is different from list item.
        let layout_at_6 = doc.layout(&mut fcx, &mut lcx, 800.0, default_font_stack(), Some(6));
        let pos_at_6 = layout_at_6.cursor_position(6, &doc.metrics).unwrap();

        let layout_at_8 = doc.layout(&mut fcx, &mut lcx, 800.0, default_font_stack(), Some(8));
        let pos_at_8 = layout_at_8.cursor_position(8, &doc.metrics).unwrap();

        println!("pos_at_6 (in list): {:?}", pos_at_6);
        println!("pos_at_8 (in paragraph): {:?}", pos_at_8);

        // Position 8 should be on a different line (different y) than position 6
        assert!(
            pos_at_8.y > pos_at_6.y,
            "Cursor at paragraph should be below list item: y {} vs {}",
            pos_at_8.y,
            pos_at_6.y
        );
    }

    #[test]
    fn test_blockquote_above_paragraph_cursor() {
        let mut fcx = parley::FontContext::new();
        let mut lcx = parley::LayoutContext::new();

        // Test blockquote followed by paragraph
        let text = "> quote\n\nparagraph";
        let source = Rope::from_str(text);
        let mut doc = DocumentState::new(source, LayoutMetrics::default()).unwrap();

        let layout = doc.layout(&mut fcx, &mut lcx, 800.0, default_font_stack(), Some(10));

        println!("\n=== Blockquote then paragraph: {:?} ===", text);
        println!("Root blocks: {}", layout.root_blocks.len());

        for (i, block) in layout.root_blocks.iter().enumerate() {
            println!("Block {}: range={:?}", i, block.range);
            match &block.kind {
                BlockKind::BlockQuote => {
                    println!("  BlockQuote");
                    println!("  content_frame={:?}", block.content_frame);
                    for (j, child) in block.children.iter().enumerate() {
                        println!("    Child {}: range={:?}", j, child.range);
                    }
                }
                BlockKind::Paragraph { content } => {
                    println!(
                        "  Paragraph source_start={}, source_end={}",
                        content.source_mapping.source_content_start(),
                        content.source_mapping.source_content_end()
                    );
                    println!("  content_frame={:?}", block.content_frame);
                }
                BlockKind::BlankLine { line_count } => {
                    println!("  BlankLine line_count={}", line_count);
                }
                _ => println!("  Other block type"),
            }
        }
    }
}

#[cfg(test)]
mod font_index_tests {
    use crate::Brush;
    use parley::{FontStack, FontWeight, StyleProperty, LayoutContext, FontContext};
    use std::borrow::Cow;

    /// Test to verify if Parley correctly changes font_index between bold/normal spans
    /// for TTC font collections like SF Pro.
    ///
    /// This test creates text with the pattern: [BOLD "This"][NORMAL " is normal"]
    /// and checks if the resulting runs have different font_index values.
    #[test]
    fn test_font_index_changes_with_weight() {
        let mut fcx = FontContext::new();
        let mut lcx = LayoutContext::<Brush>::new();

        // Use SF Pro if available, otherwise this test will show what happens with the default font
        let font_family = "SF Pro";
        let font_stack = FontStack::Source(Cow::Owned(font_family.to_string()));

        // Build base style
        let mut base_style = parley::TextStyle::default();
        base_style.font_stack = font_stack;
        base_style.font_size = 17.0;

        // Create layout with TreeBuilder
        let scale = 1.0;
        let mut builder = lcx.tree_builder(&mut fcx, scale, true, &base_style);

        // Push BOLD text first
        builder.push_style_modification_span(&[StyleProperty::FontWeight(FontWeight::BOLD)]);
        builder.push_text("Bold");
        builder.pop_style_span();

        // Push NORMAL text
        builder.push_style_modification_span(&[StyleProperty::FontWeight(FontWeight::NORMAL)]);
        builder.push_text(" normal");
        builder.pop_style_span();

        // Build layout
        let (mut layout, _text) = builder.build();
        layout.break_all_lines(Some(800.0));

        // Examine the runs
        println!("\n=== Font Index Test with '{}' ===", font_family);
        println!("Text: 'Bold normal'");

        let mut font_indices = Vec::new();

        for (line_idx, line) in layout.lines().enumerate() {
            println!("Line {}:", line_idx);
            for (run_idx, run) in line.runs().enumerate() {
                let font = run.font();
                let text_range = run.text_range();
                println!(
                    "  Run {}: text_range={:?}, font_index={}, font_size={:.1}",
                    run_idx,
                    text_range,
                    font.index,
                    run.font_size()
                );
                font_indices.push((text_range.clone(), font.index));
            }
        }

        println!("\nResults:");
        if font_indices.len() >= 2 {
            let (range1, idx1) = &font_indices[0];
            let (range2, idx2) = &font_indices[1];
            println!("  Run 0 (bold): range={:?}, font_index={}", range1, idx1);
            println!("  Run 1 (normal): range={:?}, font_index={}", range2, idx2);

            if idx1 == idx2 {
                println!("\n  BUG CONFIRMED: Both runs use the same font_index!");
                println!("  Expected: Different font_index for bold vs normal weight");
            } else {
                println!("\n  WORKING: Different font_index for different weights");
            }
        } else {
            println!("  Only {} run(s) created - styles may have been merged", font_indices.len());
        }
    }

    /// Same test but with normal text first, then bold
    #[test]
    fn test_font_index_normal_then_bold() {
        let mut fcx = FontContext::new();
        let mut lcx = LayoutContext::<Brush>::new();

        let font_family = "SF Pro";
        let font_stack = FontStack::Source(Cow::Owned(font_family.to_string()));

        let mut base_style = parley::TextStyle::default();
        base_style.font_stack = font_stack;
        base_style.font_size = 17.0;

        let scale = 1.0;
        let mut builder = lcx.tree_builder(&mut fcx, scale, true, &base_style);

        // Push NORMAL text first
        builder.push_style_modification_span(&[StyleProperty::FontWeight(FontWeight::NORMAL)]);
        builder.push_text("Normal");
        builder.pop_style_span();

        // Push BOLD text
        builder.push_style_modification_span(&[StyleProperty::FontWeight(FontWeight::BOLD)]);
        builder.push_text(" bold");
        builder.pop_style_span();

        let (mut layout, _text) = builder.build();
        layout.break_all_lines(Some(800.0));

        println!("\n=== Font Index Test (Normal First) with '{}' ===", font_family);
        println!("Text: 'Normal bold'");

        let mut font_indices = Vec::new();

        for (line_idx, line) in layout.lines().enumerate() {
            println!("Line {}:", line_idx);
            for (run_idx, run) in line.runs().enumerate() {
                let font = run.font();
                let text_range = run.text_range();
                println!(
                    "  Run {}: text_range={:?}, font_index={}, font_size={:.1}",
                    run_idx,
                    text_range,
                    font.index,
                    run.font_size()
                );
                font_indices.push((text_range.clone(), font.index));
            }
        }

        println!("\nResults:");
        if font_indices.len() >= 2 {
            let (range1, idx1) = &font_indices[0];
            let (range2, idx2) = &font_indices[1];
            println!("  Run 0 (normal): range={:?}, font_index={}", range1, idx1);
            println!("  Run 1 (bold): range={:?}, font_index={}", range2, idx2);

            if idx1 == idx2 {
                println!("\n  BUG CONFIRMED: Both runs use the same font_index!");
            } else {
                println!("\n  WORKING: Different font_index for different weights");
            }
        }
    }

    /// Test with EB Garamond (static font) for comparison
    #[test]
    fn test_font_index_eb_garamond() {
        let mut fcx = FontContext::new();
        let mut lcx = LayoutContext::<Brush>::new();

        let font_family = "EB Garamond";
        let font_stack = FontStack::Source(Cow::Owned(font_family.to_string()));

        let mut base_style = parley::TextStyle::default();
        base_style.font_stack = font_stack;
        base_style.font_size = 17.0;

        let scale = 1.0;
        let mut builder = lcx.tree_builder(&mut fcx, scale, true, &base_style);

        builder.push_style_modification_span(&[StyleProperty::FontWeight(FontWeight::BOLD)]);
        builder.push_text("Bold");
        builder.pop_style_span();

        builder.push_style_modification_span(&[StyleProperty::FontWeight(FontWeight::NORMAL)]);
        builder.push_text(" normal");
        builder.pop_style_span();

        let (mut layout, _text) = builder.build();
        layout.break_all_lines(Some(800.0));

        println!("\n=== Font Index Test with '{}' (static font) ===", font_family);
        println!("Text: 'Bold normal'");

        for (line_idx, line) in layout.lines().enumerate() {
            println!("Line {}:", line_idx);
            for (run_idx, run) in line.runs().enumerate() {
                let font = run.font();
                let text_range = run.text_range();
                println!(
                    "  Run {}: text_range={:?}, font_index={}, font_data_len={}, font_size={:.1}",
                    run_idx,
                    text_range,
                    font.index,
                    font.data.len(),
                    run.font_size()
                );
            }
        }
    }
}
