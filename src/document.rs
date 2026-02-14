//! Document state and parsing.

use anyhow::Result;
use log::{debug, trace};
use parley::{FontStack, FontStyle, FontWeight, GenericFamily, LayoutContext, StyleProperty, FontSettings, FontVariation};
use peniko::Color;
use ropey::Rope;
use tree_sitter::{Language, Parser, Range, Tree, TreeCursor};
use tree_sitter_md::{INLINE_LANGUAGE, LANGUAGE};

use crate::layout::LayoutState;
use crate::style::StyleStack;
use crate::{
    BlockKind, Brush, Image, InlineContent, LayoutBlock, LayoutMetrics, Link, ListMarker,
    SourceMapping,
};

/// The state of a markdown document.
///
/// DocumentState holds the parse trees and metrics, but does NOT own the source text.
/// The source must be borrowed when calling `new()` and `layout()`.
pub struct DocumentState {
    pub parser: Parser,
    pub blk_lang: Language,
    pub inl_lang: Language,
    pub blk_tree: Tree,
    pub inl_trees: Vec<(Range, Tree)>,
    pub metrics: LayoutMetrics,
}

impl DocumentState {
    /// Create a new DocumentState by parsing the source.
    /// The source is borrowed for parsing but not stored.
    pub fn new(source: &Rope, metrics: LayoutMetrics) -> Result<Self> {
        let mut parser = Parser::new();
        let blk_lang = LANGUAGE.into();
        let inl_lang = INLINE_LANGUAGE.into();
        let len = source.len_bytes();

        // Debug: print source being parsed
        let source_str: String = source.chars().collect();
        let escaped: String = source_str
            .chars()
            .map(|c| match c {
                '\n' => '␊',
                '\r' => '␍',
                '\t' => '␉',
                _ => c,
            })
            .collect();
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
            debug!(
                "PARSE: {}{} [{}..{}]",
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
            let inline_snippet = source
                .get_byte_slice(range.start_byte..range.end_byte)
                .map(|slice| slice.to_string())
                .unwrap_or_else(|| "<invalid-inline-range>".to_string());
            trace!(
                "Found inline node: {}",
                inline_snippet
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
            parser,
            blk_lang,
            inl_lang,
            blk_tree,
            inl_trees,
            metrics,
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

    // Check if an ERROR node contains a list marker and return the marker type
    // Returns Some((is_bullet, number, marker_end_byte)) where:
    // - is_bullet: true for bullet list, false for numbered
    // - number: the number for numbered lists (None for bullet)
    // - marker_end_byte: byte position where the marker ends (for skipping in inline layout)
    fn extract_list_marker_from_error(
        source: &Rope,
        cursor: &mut TreeCursor,
    ) -> Option<(bool, Option<u32>, usize)> {
        if !cursor.goto_first_child() {
            return None;
        }

        let mut result = None;
        loop {
            let kind = cursor.node().kind();
            match kind {
                "list_marker_minus" | "list_marker_plus" | "list_marker_star" => {
                    let marker_end = cursor.node().range().end_byte;
                    result = Some((true, None, marker_end)); // Bullet list
                    break;
                }
                "list_marker_dot" => {
                    // Extract number from the marker (e.g., "1. " -> 1)
                    let range = cursor.node().range();
                    let marker_text =
                        if range.end_byte >= 2 && range.end_byte - 2 >= range.start_byte {
                            source
                                .byte_slice(range.start_byte..range.end_byte - 2)
                                .as_str()
                                .unwrap_or("1")
                        } else {
                            "1"
                        };
                    let number = marker_text.parse::<u32>().unwrap_or(1);
                    result = Some((false, Some(number), range.end_byte));
                    break;
                }
                _ => {}
            }
            if !cursor.goto_next_sibling() {
                break;
            }
        }

        cursor.goto_parent();
        result
    }

    // Extract code content from a fenced_code_block node
    fn extract_fenced_code_content(source: &Rope, cursor: &mut TreeCursor) -> String {
        cursor.goto_first_child();
        let mut content = String::new();
        loop {
            let node = cursor.node();
            if node.kind() == "code_fence_content" {
                let range = node.range();
                let text = source.byte_slice(range.start_byte..range.end_byte);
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
    fn extract_indented_code_content(source: &Rope, cursor: &mut TreeCursor) -> String {
        let range = cursor.node().range();
        let text = source.byte_slice(range.start_byte..range.end_byte);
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
        source: &Rope,
        block_range: &Range,
        style: &parley::TextStyle<Brush>,
        _base_style: &parley::TextStyle<Brush>,
        fcx: &mut parley::FontContext,
        lcx: &mut LayoutContext<Brush>,
        display_scale: f32,
        cursor_pos: Option<usize>,
    ) -> InlineContent {
        // Find the inline tree for this block - its range naturally excludes
        // block-level syntax (heading markers, trailing newlines, etc.)
        let inline_trees = self.inline_trees_in_range(block_range);

        debug!(
            "layout_inline_node: block_range={}..{}, found {} inline trees",
            block_range.start_byte,
            block_range.end_byte,
            inline_trees.len()
        );

        // Parley layout stuff
        let mut builder = lcx.tree_builder(fcx, display_scale, true, style);
        // Push the base weight from the style (headings use BOLD, body uses NORMAL)
        // This ensures variable fonts properly apply the correct weight
        let base_weight_style = StyleProperty::FontWeight(style.font_weight);
        debug!("LAYOUT: pushing initial {:?} weight style", style.font_weight);
        builder.push_style_modification_span(&[base_weight_style]);
        let bold_weight_style = StyleProperty::FontWeight(FontWeight::BOLD);
        // Explicit wght variation for variable fonts (700 = bold)
        // "wght" tag as big-endian u32
        const WGHT_TAG: u32 = u32::from_be_bytes(*b"wght");
        static BOLD_VARIATIONS: &[FontVariation] = &[FontVariation { tag: WGHT_TAG, value: 700.0 }];
        let bold_variations_style: StyleProperty<Brush> = StyleProperty::FontVariations(
            FontSettings::List(std::borrow::Cow::Borrowed(BOLD_VARIATIONS))
        );
        let italic_style = StyleProperty::FontStyle(FontStyle::Italic);
        // Explicit slnt variation for variable fonts (-12 degrees = italic slant)
        const SLNT_TAG: u32 = u32::from_be_bytes(*b"slnt");
        static ITALIC_VARIATIONS: &[FontVariation] = &[FontVariation { tag: SLNT_TAG, value: -12.0 }];
        let italic_variations_style: StyleProperty<Brush> = StyleProperty::FontVariations(
            FontSettings::List(std::borrow::Cow::Borrowed(ITALIC_VARIATIONS))
        );
        let monospace_style: StyleProperty<_> = GenericFamily::Monospace.into();
        let link_style: StyleProperty<_> =
            StyleProperty::Brush(Brush(Color::from_rgba8(0, 102, 204, 255)));
        let syntax_style: StyleProperty<_> =
            StyleProperty::Brush(Brush(Color::from_rgba8(0x99, 0x99, 0x99, 0xFF)));

        // Helper to check if cursor is within a byte range (inclusive of end)
        // We use <= for end because cursor at the end of a block should still show syntax tokens
        let cursor_in_range = |start: usize, end: usize| -> bool {
            cursor_pos
                .map(|pos| pos >= start && pos <= end)
                .unwrap_or(false)
        };

        // Stack to track active spans (spans containing the cursor)
        // Each entry: (node_kind, node_range, is_active)
        let mut active_spans: Vec<(&str, tree_sitter::Range, bool)> = Vec::new();

        // Handle blocks without inline tree (e.g., heading being typed without trailing space)
        // Fall back to rendering the raw text content
        if inline_trees.is_empty() {
            debug!("  no inline tree - using fallback path");

            // Strip trailing newlines for fallback
            let mut layout_end = block_range.end_byte;
            while layout_end > block_range.start_byte {
                let char_idx = source.byte_to_char(layout_end - 1);
                if let Some(ch) = source.get_char(char_idx) {
                    if ch == '\n' || ch == '\r' {
                        layout_end -= 1;
                    } else {
                        break;
                    }
                } else {
                    break;
                }
            }

            let text = source.byte_slice(block_range.start_byte..layout_end);
            let text_str = text.as_str().unwrap_or("");

            // For headings, extract the marker (e.g., "# ", "## ", etc.)
            let (marker, content) = if let Some(rest) = text_str.strip_prefix('#') {
                let content = rest
                    .trim_start_matches('#')
                    .strip_prefix(' ')
                    .unwrap_or(rest.trim_start_matches('#'));
                let marker_len = text_str.len() - content.len();
                (&text_str[..marker_len], content)
            } else {
                ("", text_str)
            };

            let marker_len = marker.len();
            let content_start_offset = block_range.start_byte + marker_len;

            // Check if cursor is in this block
            let is_active = cursor_in_range(block_range.start_byte, block_range.end_byte);

            debug!(
                "  fallback content: {:?}, marker: {:?}, is_active: {}",
                content, marker, is_active
            );

            let mut source_mapping = SourceMapping::new();
            let mut layout_pos = 0;

            // If active and there's a marker, show it in grey
            if is_active && !marker.is_empty() {
                source_mapping.push(
                    block_range.start_byte,
                    block_range.start_byte + marker_len,
                    0,
                    marker_len,
                );
                builder.push_style_modification_span(&[syntax_style.clone()]);
                builder.push_text(marker);
                builder.pop_style_span();
                layout_pos = marker_len;
            }

            // Push the content
            source_mapping.push(
                content_start_offset,
                content_start_offset + content.len(),
                layout_pos,
                layout_pos + content.len(),
            );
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

        assert!(
            inline_trees.len() == 1,
            "expected exactly one inline tree, found {}",
            inline_trees.len()
        );
        let (inline_range, tree) = inline_trees[0];

        debug!(
            "  using inline range={}..{} (block was {}..{})",
            inline_range.start_byte,
            inline_range.end_byte,
            block_range.start_byte,
            block_range.end_byte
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
                let escaped: String = text_preview
                    .chars()
                    .map(|c| match c {
                        '\n' => '␊',
                        '\r' => '␍',
                        '\t' => '␉',
                        _ => c,
                    })
                    .collect();
                debug!(
                    "  push_text_span: src={}..{}, layout={}..{}, text={:?}",
                    src_start,
                    src_end,
                    *lay_pos,
                    *lay_pos + len,
                    escaped
                );
                mapping.push(src_start, src_end, *lay_pos, *lay_pos + len);
                for chunk in slice.chunks() {
                    builder.push_text(chunk);
                }
                *lay_pos += len;
            }
        };

        // Include leading whitespace between block_range.start_byte and inline_range.start_byte.
        // Tree-sitter's inline tree may exclude leading spaces, but we need them for cursor positioning.
        if inline_range.start_byte > block_range.start_byte {
            let leading_start = block_range.start_byte;
            let leading_end = inline_range.start_byte;
            // Only include spaces/tabs, not other characters
            let mut ws_end = leading_start;
            while ws_end < leading_end {
                let char_idx = source.byte_to_char(ws_end);
                if let Some(ch) = source.get_char(char_idx) {
                    if ch == ' ' || ch == '\t' {
                        ws_end += ch.len_utf8();
                    } else {
                        break;
                    }
                } else {
                    break;
                }
            }
            if ws_end > leading_start {
                let len = ws_end - leading_start;
                debug!(
                    "  adding leading whitespace: src={}..{}, layout={}..{}",
                    leading_start, ws_end, layout_pos, layout_pos + len
                );
                source_mapping.push(leading_start, ws_end, layout_pos, layout_pos + len);
                let slice = source.byte_slice(leading_start..ws_end);
                for chunk in slice.chunks() {
                    builder.push_text(chunk);
                }
                layout_pos += len;
            }
        }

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
                        let is_active =
                            cursor_in_range(node.range().start_byte, node.range().end_byte);

                        push_text_span(
                            &mut builder,
                            &source,
                            span_start,
                            span_stop,
                            &mut source_mapping,
                            &mut layout_pos,
                        );

                        // If cursor is in this span, show the opening delimiter in grey
                        if is_active {
                            builder.push_style_modification_span(&[syntax_style.clone()]);
                            push_text_span(
                                &mut builder,
                                &source,
                                node.range().start_byte,
                                node.range().start_byte + delim_len,
                                &mut source_mapping,
                                &mut layout_pos,
                            );
                            builder.pop_style_span();
                        }

                        if is_strong {
                            debug!("LAYOUT: pushing BOLD style for strong_emphasis");
                            builder.push_style_modification_span(&[bold_weight_style.clone(), bold_variations_style.clone()]);
                        } else {
                            debug!("LAYOUT: pushing ITALIC style for emphasis");
                            builder.push_style_modification_span(&[italic_style.clone(), italic_variations_style.clone()]);
                        };

                        span_start = node.range().start_byte + delim_len;

                        // Track that we're in an active span for the closing delimiter
                        active_spans.push((node.kind(), node.range(), is_active));
                    }
                    "code_span" => {
                        let span_stop = node.range().start_byte;
                        let is_active =
                            cursor_in_range(node.range().start_byte, node.range().end_byte);

                        push_text_span(
                            &mut builder,
                            &source,
                            span_start,
                            span_stop,
                            &mut source_mapping,
                            &mut layout_pos,
                        );

                        // If cursor is in this span, show the opening backtick in grey
                        if is_active {
                            builder.push_style_modification_span(&[syntax_style.clone()]);
                            push_text_span(
                                &mut builder,
                                &source,
                                node.range().start_byte,
                                node.range().start_byte + 1,
                                &mut source_mapping,
                                &mut layout_pos,
                            );
                            builder.pop_style_span();
                        }

                        builder.push_style_modification_span(&[monospace_style.clone()]);
                        span_start = node.range().start_byte + 1;
                        let content_end = node.range().end_byte - 1;
                        code_spans.push((span_start, content_end));

                        // Track that we're in an active span for the closing backtick
                        active_spans.push((node.kind(), node.range(), is_active));
                    }
                    "inline_link" => {
                        // Output text before the link
                        let span_stop = node.range().start_byte;
                        let is_active =
                            cursor_in_range(node.range().start_byte, node.range().end_byte);

                        push_text_span(
                            &mut builder,
                            &source,
                            span_start,
                            span_stop,
                            &mut source_mapping,
                            &mut layout_pos,
                        );

                        builder.push_style_modification_span(&[link_style.clone()]);

                        // Extract the URL from link_destination child
                        let mut link_url = String::new();
                        let mut child_cursor = node.walk();
                        if child_cursor.goto_first_child() {
                            loop {
                                if child_cursor.node().kind() == "link_destination" {
                                    let dest_range = child_cursor.node().range();
                                    link_url = source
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
                        let link_text_end = node.range().end_byte - 1;
                        links.push(Link {
                            byte_range: (span_start, link_text_end),
                            url: link_url,
                        });

                        // Track that we're in an active link for syntax tokens
                        active_spans.push((node.kind(), node.range(), is_active));
                    }
                    "[" | "]" | "(" | ")" => {
                        // Check if we're inside an active inline_link
                        let in_active_link = active_spans
                            .iter()
                            .rev()
                            .find(|(kind, _, _)| *kind == "inline_link")
                            .map(|(_, _, is_active)| *is_active)
                            .unwrap_or(false);

                        let span_stop = node.range().start_byte;
                        push_text_span(
                            &mut builder,
                            &source,
                            span_start,
                            span_stop,
                            &mut source_mapping,
                            &mut layout_pos,
                        );

                        if in_active_link {
                            // Show the syntax token in grey
                            builder.push_style_modification_span(&[syntax_style.clone()]);
                            push_text_span(
                                &mut builder,
                                &source,
                                node.range().start_byte,
                                node.range().end_byte,
                                &mut source_mapping,
                                &mut layout_pos,
                            );
                            builder.pop_style_span();
                        }

                        span_start = node.range().end_byte;
                    }
                    "link_destination" => {
                        // Check if we're inside an active inline_link
                        let in_active_link = active_spans
                            .iter()
                            .rev()
                            .find(|(kind, _, _)| *kind == "inline_link")
                            .map(|(_, _, is_active)| *is_active)
                            .unwrap_or(false);

                        let span_stop = node.range().start_byte;
                        push_text_span(
                            &mut builder,
                            &source,
                            span_start,
                            span_stop,
                            &mut source_mapping,
                            &mut layout_pos,
                        );

                        if in_active_link {
                            // Show the URL in grey
                            builder.push_style_modification_span(&[syntax_style.clone()]);
                            push_text_span(
                                &mut builder,
                                &source,
                                node.range().start_byte,
                                node.range().end_byte,
                                &mut source_mapping,
                                &mut layout_pos,
                            );
                            builder.pop_style_span();
                        }

                        span_start = node.range().end_byte;
                    }
                    ">" => {
                        // Block quote continuation marker - output text before it
                        let span_stop = node.range().start_byte;
                        // Check if cursor is in the block containing this marker
                        let is_active =
                            cursor_in_range(block_range.start_byte, block_range.end_byte);

                        push_text_span(
                            &mut builder,
                            &source,
                            span_start,
                            span_stop,
                            &mut source_mapping,
                            &mut layout_pos,
                        );

                        // Find the end of the marker and following whitespace
                        let mut skip_end = node.range().end_byte;
                        while skip_end < inline_range.end_byte {
                            if let Some(ch) =
                                source.get_char(source.byte_to_char(skip_end))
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

                        if is_active {
                            // Show the ">" marker and following space in grey
                            builder.push_style_modification_span(&[syntax_style.clone()]);
                            push_text_span(
                                &mut builder,
                                &source,
                                node.range().start_byte,
                                skip_end,
                                &mut source_mapping,
                                &mut layout_pos,
                            );
                            builder.pop_style_span();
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
                        let delim_len = 2;
                        let span_stop = node.range().end_byte - delim_len;
                        push_text_span(
                            &mut builder,
                            &source,
                            span_start,
                            span_stop,
                            &mut source_mapping,
                            &mut layout_pos,
                        );
                        debug!("LAYOUT: popping BOLD style for strong_emphasis");
                        builder.pop_style_span();

                        // Check if this span was active and show closing delimiter
                        if let Some((_, _, is_active)) = active_spans.pop() {
                            if is_active {
                                builder.push_style_modification_span(&[syntax_style.clone()]);
                                push_text_span(
                                    &mut builder,
                                    &source,
                                    node.range().end_byte - delim_len,
                                    node.range().end_byte,
                                    &mut source_mapping,
                                    &mut layout_pos,
                                );
                                builder.pop_style_span();
                            }
                        }
                        span_start = node.range().end_byte;
                    }
                    "emphasis" => {
                        let delim_len = 1;
                        let span_stop = node.range().end_byte - delim_len;
                        push_text_span(
                            &mut builder,
                            &source,
                            span_start,
                            span_stop,
                            &mut source_mapping,
                            &mut layout_pos,
                        );
                        debug!("LAYOUT: popping ITALIC style for emphasis");
                        builder.pop_style_span();

                        // Check if this span was active and show closing delimiter
                        if let Some((_, _, is_active)) = active_spans.pop() {
                            if is_active {
                                builder.push_style_modification_span(&[syntax_style.clone()]);
                                push_text_span(
                                    &mut builder,
                                    &source,
                                    node.range().end_byte - delim_len,
                                    node.range().end_byte,
                                    &mut source_mapping,
                                    &mut layout_pos,
                                );
                                builder.pop_style_span();
                            }
                        }
                        span_start = node.range().end_byte;
                    }
                    "code_span" => {
                        let span_stop = node.range().end_byte - 1;
                        push_text_span(
                            &mut builder,
                            &source,
                            span_start,
                            span_stop,
                            &mut source_mapping,
                            &mut layout_pos,
                        );
                        builder.pop_style_span();

                        // Check if this span was active and show closing backtick
                        if let Some((_, _, is_active)) = active_spans.pop() {
                            if is_active {
                                builder.push_style_modification_span(&[syntax_style.clone()]);
                                push_text_span(
                                    &mut builder,
                                    &source,
                                    node.range().end_byte - 1,
                                    node.range().end_byte,
                                    &mut source_mapping,
                                    &mut layout_pos,
                                );
                                builder.pop_style_span();
                            }
                        }
                        span_start = node.range().end_byte;
                    }
                    "inline_link" => {
                        // Pop the blue color attrs
                        builder.pop_style_span();
                        // Pop from active_spans (we pushed when entering)
                        active_spans.pop();
                        // Skip past "](...)" to the end of the link
                        span_start = node.range().end_byte;
                    }
                    "inline" => {
                        let span_stop = node.range().end_byte;
                        push_text_span(
                            &mut builder,
                            &source,
                            span_start,
                            span_stop,
                            &mut source_mapping,
                            &mut layout_pos,
                        );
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
            let slice = source.byte_slice(src_start..src_end);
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
            let char_idx = source.byte_to_char(trailing_ws_end);
            if let Some(ch) = source.get_char(char_idx) {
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
                src_start,
                src_end,
                layout_pos,
                layout_pos + len
            );
            source_mapping.push(src_start, src_end, layout_pos, layout_pos + len);
            let slice = source.byte_slice(src_start..src_end);
            for chunk in slice.chunks() {
                builder.push_text(chunk);
            }
        }

        let (layout, _) = builder.build();

        // Debug: Print layout structure
        debug!(
            "  layout built: {} lines, width={}, height={}",
            layout.lines().count(),
            layout.width(),
            layout.height()
        );
        for (line_idx, line) in layout.lines().enumerate() {
            let line_metrics = line.metrics();
            let line_height =
                line_metrics.ascent + line_metrics.descent + line_metrics.leading;
            debug!(
                "    line {}: ascent={:.1}, descent={:.1}, leading={:.1}, baseline={:.1}, height={:.1}",
                line_idx, line_metrics.ascent, line_metrics.descent, line_metrics.leading, line_metrics.baseline, line_height
            );
            for run in line.runs() {
                let run_start = run.text_range().start;
                let run_end = run.text_range().end;
                debug!(
                    "      run {}..{}: font_size={:.1}",
                    run_start,
                    run_end,
                    run.font_size()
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
        style: &parley::TextStyle<Brush>,
        fcx: &mut parley::FontContext,
        lcx: &mut parley::LayoutContext<Brush>,
        display_scale: f32,
        muted: bool,
    ) -> parley::Layout<Brush> {
        let mut tb = lcx.tree_builder(fcx, display_scale, true, style);
        if muted {
            // Use grey color for syntax tokens when cursor is in the block
            let grey_style: StyleProperty<_> =
                StyleProperty::Brush(Brush(Color::from_rgba8(0x99, 0x99, 0x99, 0xFF)));
            tb.push_style_modification_span(&[grey_style]);
        }
        tb.push_text(text);
        if muted {
            tb.pop_style_span();
        }
        let (mut layout, _) = tb.build();
        layout.break_all_lines(None);
        layout
    }

    /// Calculate the end of content excluding trailing newlines.
    /// Used for cursor-in-block checks where we want the cursor to be "in"
    /// while on the content line, but "out" once on a new line.
    fn content_end_excluding_newlines(source: &Rope, start: usize, end: usize) -> usize {
        if end <= start {
            return start;
        }
        let mut content_end = end;
        while content_end > start {
            let char_idx = source.byte_to_char(content_end - 1);
            if let Some(ch) = source.get_char(char_idx) {
                if ch == '\n' {
                    content_end -= 1;
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        content_end
    }

    /// Helper to count newlines in a byte range
    fn count_newlines_in_range(source: &Rope, start: usize, end: usize) -> usize {
        if end <= start {
            return 0;
        }
        source
            .byte_slice(start..end)
            .chars()
            .filter(|&c| c == '\n')
            .count()
    }

    /// Find where actual content ends, excluding trailing newlines.
    /// This is used to determine where BlankLine blocks should start.
    fn find_content_end(source: &Rope, start: usize, end: usize) -> usize {
        if end <= start {
            return start;
        }
        // Scan backwards from end to find the last non-newline character
        let slice = source.byte_slice(start..end);
        let text: String = slice.chars().collect();
        let trimmed_len = text.trim_end_matches('\n').len();
        // Include the first newline after content (the line terminator)
        let content_end = start + trimmed_len;
        if content_end < end && source.len_bytes() > content_end {
            // Include the line-ending newline if present
            if let Some('\n') = source
                .byte_slice(content_end..content_end + 1)
                .chars()
                .next()
            {
                return content_end + 1;
            }
        }
        content_end
    }

    /// Compute layout for the document.
    /// The source must be the same rope that was used to create this DocumentState.
    pub fn layout(
        &mut self,
        source: &Rope,
        fcx: &mut parley::FontContext,
        lcx: &mut LayoutContext<Brush>,
        width: f32,
        font_stack: FontStack<'_>,
        cursor_pos: Option<usize>,
        text_color: Option<peniko::Color>,
    ) -> LayoutState {
        let display_scale = self.metrics.display_scale;
        let metrics = &self.metrics;
        let mut cursor = self.blk_tree.walk();
        let mut entering = true;
        let mut style_stack = StyleStack::with_base_style(
            font_stack,
            metrics.base_font_size,
            metrics.base_line_height,
            text_color,
        );
        let mut block_stack: Vec<LayoutBlock> = vec![];
        let mut roots: Vec<LayoutBlock> = vec![];
        let mut height = 0.0;
        // Track end of last root block to detect gaps (blank lines)
        let mut last_root_block_end: usize = 0;

        loop {
            let node = cursor.node();
            debug!(
                "LAYOUT: visiting node kind={:?}, range={}..{}, entering={}",
                node.kind(),
                node.range().start_byte,
                node.range().end_byte,
                entering
            );
            if entering {
                match node.kind() {
                    "atx_heading" => {
                        debug!(
                            "LAYOUT: Creating atx_heading block, range={}..{}",
                            node.range().start_byte,
                            node.range().end_byte
                        );
                        let level = self.extract_atx_heading_level(&mut cursor);
                        let base_style = style_stack.current().clone();
                        let style = style_stack.push_heading(level);
                        let content = self.layout_inline_node(
                            source,
                            &node.range(),
                            style,
                            &base_style,
                            fcx,
                            lcx,
                            display_scale,
                            cursor_pos,
                        );
                        style_stack.pop();
                        debug!(
                            "LAYOUT: Heading content layout height={}",
                            content.layout.height()
                        );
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
                            let gap_lines =
                                Self::count_newlines_in_range(source,last_root_block_end, block_start);
                            if gap_lines > 0 {
                                debug!(
                                    "LAYOUT: Inserting BlankLine for gap {}..{} ({} lines)",
                                    last_root_block_end, block_start, gap_lines
                                );
                                let mut blank = LayoutBlock {
                                    kind: BlockKind::BlankLine {
                                        line_count: gap_lines,
                                    },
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
                            debug!(
                                "LAYOUT: Creating heading from ERROR node, level={}, range={}..{}",
                                level,
                                node.range().start_byte,
                                node.range().end_byte
                            );
                            let base_style = style_stack.current().clone();
                            let style = style_stack.push_heading(level);
                            let content = self.layout_inline_node(
                                source,
                                &node.range(),
                                style,
                                &base_style,
                                fcx,
                                lcx,
                                display_scale,
                                cursor_pos,
                            );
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
                                let gap_lines =
                                    Self::count_newlines_in_range(source,last_root_block_end, block_start);
                                if gap_lines > 0 {
                                    let mut blank = LayoutBlock {
                                        kind: BlockKind::BlankLine {
                                            line_count: gap_lines,
                                        },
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
                        } else if let Some((is_bullet, number, marker_char_end)) =
                            Self::extract_list_marker_from_error(source,&mut cursor)
                        {
                            // Handle incomplete list items (e.g., "- " without content)
                            debug!(
                                "LAYOUT: Creating list item from ERROR node, is_bullet={}, range={}..{}, marker_char_end={}",
                                is_bullet,
                                node.range().start_byte,
                                node.range().end_byte,
                                marker_char_end
                            );
                            let style = style_stack.current();
                            let block_start = node.range().start_byte;
                            let block_end = node.range().end_byte;
                            // Check if there's a space after the marker character
                            // (ERROR nodes may or may not include the trailing space in the marker range)
                            let has_trailing_space =
                                marker_char_end < block_end && source.byte(marker_char_end) == b' ';
                            let marker_end = if has_trailing_space {
                                marker_char_end + 1
                            } else {
                                marker_char_end
                            }
                            .min(block_end);

                            // Check if cursor is within the marker range
                            let cursor_in_marker = cursor_pos
                                .map(|pos| pos >= block_start && pos < marker_end)
                                .unwrap_or(false);

                            // Build source layout from actual source text (for cursor positioning)
                            let source_text = source
                                .byte_slice(block_start..marker_end)
                                .as_str()
                                .unwrap_or("- ");
                            let marker_source_layout = Some(self.build_marker_layout(
                                source_text,
                                style,
                                fcx,
                                lcx,
                                display_scale,
                                true, // always grey for source layout
                            ));

                            // Build display layout: show source when cursor in marker, bullet/number otherwise
                            let marker_layout = if cursor_in_marker {
                                marker_source_layout.clone()
                            } else {
                                // Calculate content end excluding trailing newlines so cursor
                                // is "in" while typing on the line, but "out" on a new line
                                let content_end =
                                    Self::content_end_excluding_newlines(source,block_start, block_end);
                                let cursor_in_item = cursor_pos
                                    .map(|pos| pos >= block_start && pos <= content_end)
                                    .unwrap_or(false);
                                if is_bullet {
                                    Some(self.build_marker_layout(
                                        "•",
                                        style,
                                        fcx,
                                        lcx,
                                        display_scale,
                                        cursor_in_item,
                                    ))
                                } else {
                                    let num = number.unwrap_or(1);
                                    Some(self.build_marker_layout(
                                        &format!("{num}."),
                                        style,
                                        fcx,
                                        lcx,
                                        display_scale,
                                        cursor_in_item,
                                    ))
                                }
                            };

                            // Create a range that excludes the list marker (e.g., skip "- ")
                            let content_range = tree_sitter::Range {
                                start_byte: marker_end,
                                end_byte: block_end,
                                start_point: tree_sitter::Point {
                                    row: node.range().start_point.row,
                                    column: marker_end - block_start,
                                },
                                end_point: node.range().end_point,
                            };

                            // Create the list item block with paragraph content (excluding marker text)
                            let content = self.layout_inline_node(
                                source,
                                &content_range,
                                style,
                                style,
                                fcx,
                                lcx,
                                display_scale,
                                cursor_pos,
                            );
                            let mut item_block = LayoutBlock {
                                kind: BlockKind::ListItem {
                                    marker: if is_bullet {
                                        ListMarker::Bullet
                                    } else {
                                        ListMarker::Number(number.unwrap_or(1))
                                    },
                                    marker_layout,
                                    marker_source_layout,
                                    marker_source_range: Some((block_start, marker_end)),
                                },
                                range: (block_start, block_end),
                                children: vec![LayoutBlock {
                                    kind: BlockKind::Paragraph { content },
                                    range: (block_start, block_end),
                                    children: vec![],
                                    container_frame: None,
                                    content_frame: None,
                                }],
                                container_frame: None,
                                content_frame: None,
                            };

                            if let Some(parent) = block_stack.last_mut() {
                                // Add list item to parent
                                item_block.compute_layout(0.0, 0.0, width, &metrics);
                                parent.children.push(item_block);
                            } else {
                                // Add as root
                                let gap_lines =
                                    Self::count_newlines_in_range(source,last_root_block_end, block_start);
                                if gap_lines > 0 {
                                    let mut blank = LayoutBlock {
                                        kind: BlockKind::BlankLine {
                                            line_count: gap_lines,
                                        },
                                        range: (last_root_block_end, block_start),
                                        children: vec![],
                                        container_frame: None,
                                        content_frame: None,
                                    };
                                    height += blank.compute_layout(0.0, height, width, &metrics);
                                    roots.push(blank);
                                }
                                height += item_block.compute_layout(0.0, height, width, &metrics);
                                roots.push(item_block);
                                last_root_block_end = block_end;
                            }
                            entering = false;
                        }
                    }
                    "paragraph" => {
                        let style = style_stack.current();
                        let content = self.layout_inline_node(
                            source,
                            &node.range(),
                            style,
                            style,
                            fcx,
                            lcx,
                            display_scale,
                            cursor_pos,
                        );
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
                            let gap_lines =
                                Self::count_newlines_in_range(source,last_root_block_end, block_start);
                            if gap_lines > 0 {
                                let mut blank = LayoutBlock {
                                    kind: BlockKind::BlankLine {
                                        line_count: gap_lines,
                                    },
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
                        let code_content = Self::extract_fenced_code_content(source,&mut cursor);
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
                            let gap_lines =
                                Self::count_newlines_in_range(source,last_root_block_end, block_start);
                            if gap_lines > 0 {
                                let mut blank = LayoutBlock {
                                    kind: BlockKind::BlankLine {
                                        line_count: gap_lines,
                                    },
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
                        let code_content = Self::extract_indented_code_content(source,&mut cursor);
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
                            let gap_lines =
                                Self::count_newlines_in_range(source,last_root_block_end, block_start);
                            if gap_lines > 0 {
                                let mut blank = LayoutBlock {
                                    kind: BlockKind::BlankLine {
                                        line_count: gap_lines,
                                    },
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
                                marker_source_layout: None,
                                marker_source_range: None,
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
                            // Marker range: tree-sitter's list_marker_* includes the trailing space
                            let marker_start = node.range().start_byte;
                            let marker_end = node.range().end_byte.min(block.range.1);

                            // Build source layout from actual source text (for cursor positioning)
                            let source_text = source
                                .byte_slice(marker_start..marker_end)
                                .as_str()
                                .unwrap_or("- ");

                            // Only render as a list item if the marker is complete (ends with space)
                            // This prevents "-" from being rendered as a bullet before the space is typed
                            let is_complete_marker = source_text.ends_with(' ');

                            // Only update the block kind if the marker is complete
                            // (incomplete markers fall through to normal cursor movement)
                            if is_complete_marker {
                                // Check if cursor is within the marker range (including trailing space)
                                let cursor_in_marker = cursor_pos
                                    .map(|pos| pos >= marker_start && pos < marker_end)
                                    .unwrap_or(false);

                                let marker_source_layout = Some(self.build_marker_layout(
                                    source_text,
                                    style,
                                    fcx,
                                    lcx,
                                    display_scale,
                                    true, // always grey for source layout
                                ));

                                // Build display layout: show source when cursor in marker, bullet otherwise
                                let marker_layout = if cursor_in_marker {
                                    marker_source_layout.clone()
                                } else {
                                    // Calculate content end excluding trailing newlines so cursor
                                    // is "in" while typing on the line, but "out" on a new line
                                    let content_end = Self::content_end_excluding_newlines(
                                        source, block.range.0, block.range.1);
                                    let cursor_in_item = cursor_pos
                                        .map(|pos| pos >= block.range.0 && pos <= content_end)
                                        .unwrap_or(false);
                                    Some(self.build_marker_layout(
                                        "•",
                                        style,
                                        fcx,
                                        lcx,
                                        display_scale,
                                        cursor_in_item,
                                    ))
                                };

                                block.kind = BlockKind::ListItem {
                                    marker: ListMarker::Bullet,
                                    marker_layout,
                                    marker_source_layout,
                                    marker_source_range: Some((marker_start, marker_end)),
                                };
                            }
                        }
                    }
                    "list_marker_dot" | "parenthesis" => {
                        // Skip if not inside a list_item (can happen with ERROR nodes)
                        if let Some(block) = block_stack.last_mut() {
                            let style = style_stack.current();
                            let range = node.range();
                            // Tree-sitter's list_marker_dot includes the trailing space
                            let marker_start = range.start_byte;
                            let marker_end = range.end_byte.min(block.range.1);

                            // Build source layout from actual source text (for cursor positioning)
                            let source_text = source
                                .byte_slice(marker_start..marker_end)
                                .as_str()
                                .unwrap_or("1. ");

                            // Only render as a list item if the marker is complete (ends with space)
                            // This prevents "1." from being rendered as a numbered list before the space is typed
                            let is_complete_marker = source_text.ends_with(' ');

                            // Only update the block kind if the marker is complete
                            // (incomplete markers fall through to normal cursor movement)
                            if is_complete_marker {
                                // Safely extract the number, with bounds checking
                                // The marker node includes "1. " so we need to skip the ". " (last 2 chars)
                                let number_text = if range.end_byte >= 2
                                    && range.end_byte - 2 >= range.start_byte
                                {
                                    source
                                        .byte_slice(range.start_byte..range.end_byte - 2)
                                        .as_str()
                                        .unwrap_or("1")
                                } else {
                                    "1"
                                };
                                let number = number_text.parse::<u32>().unwrap_or(1);

                                // Check if cursor is within the marker range
                                let cursor_in_marker = cursor_pos
                                    .map(|pos| pos >= marker_start && pos < marker_end)
                                    .unwrap_or(false);

                                let marker_source_layout = Some(self.build_marker_layout(
                                    source_text,
                                    style,
                                    fcx,
                                    lcx,
                                    display_scale,
                                    true, // always grey for source layout
                                ));

                                // Build display layout: show source when cursor in marker, number otherwise
                                let marker_layout = if cursor_in_marker {
                                    marker_source_layout.clone()
                                } else {
                                    // Calculate content end excluding trailing newlines so cursor
                                    // is "in" while typing on the line, but "out" on a new line
                                    let content_end = Self::content_end_excluding_newlines(
                                        source, block.range.0, block.range.1);
                                    let cursor_in_item = cursor_pos
                                        .map(|pos| pos >= block.range.0 && pos <= content_end)
                                        .unwrap_or(false);
                                    Some(self.build_marker_layout(
                                        &format!("{number}."),
                                        style,
                                        fcx,
                                        lcx,
                                        display_scale,
                                        cursor_in_item,
                                    ))
                                };

                                block.kind = BlockKind::ListItem {
                                    marker: ListMarker::Number(number),
                                    marker_layout,
                                    marker_source_layout,
                                    marker_source_range: Some((marker_start, marker_end)),
                                };
                            }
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
                                col_alignments: vec![
                                    crate::Alignment::Center;
                                    col_count
                                ],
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
                        let content = self.layout_inline_node(
                            source,
                            &node.range(),
                            style,
                            style,
                            fcx,
                            lcx,
                            display_scale,
                            cursor_pos,
                        );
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
                            let gap_lines =
                                Self::count_newlines_in_range(source,last_root_block_end, block_start);
                            if gap_lines > 0 {
                                let mut blank = LayoutBlock {
                                    kind: BlockKind::BlankLine {
                                        line_count: gap_lines,
                                    },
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

                            // Calculate actual content end (excluding trailing newlines)
                            // Tree-sitter may include trailing blank lines in the block range,
                            // but we want to emit BlankLine blocks for those separately.
                            let content_end = Self::find_content_end(source,block_start, block_end);
                            last_root_block_end = content_end;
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
        if roots.is_empty() && source.len_bytes() > 0 {
            // Check if the document is just newlines/whitespace
            let line_count = Self::count_newlines_in_range(source,0, source.len_bytes());
            let has_non_whitespace = source.chars().any(|c| !c.is_whitespace());

            if has_non_whitespace {
                // Document has actual content, create a fallback paragraph
                debug!("LAYOUT: No blocks from tree-sitter, creating fallback paragraph");
                let style = style_stack.current();
                let range = tree_sitter::Range {
                    start_byte: 0,
                    end_byte: source.len_bytes(),
                    start_point: tree_sitter::Point { row: 0, column: 0 },
                    end_point: tree_sitter::Point {
                        row: 0,
                        column: source.len_bytes(),
                    },
                };
                let content =
                    self.layout_inline_node(source, &range, style, style, fcx, lcx, display_scale, cursor_pos);
                let mut block = LayoutBlock {
                    kind: BlockKind::Paragraph { content },
                    range: (0, source.len_bytes()),
                    children: Vec::new(),
                    container_frame: None,
                    content_frame: None,
                };
                height += block.compute_layout(0.0, height, width, &metrics);
                roots.push(block);
                last_root_block_end = source.len_bytes();
            } else if line_count > 0 {
                // Document is just newlines, create a BlankLine block
                debug!(
                    "LAYOUT: Document is just newlines, creating BlankLine with {} lines",
                    line_count
                );
                let mut blank = LayoutBlock {
                    kind: BlockKind::BlankLine { line_count },
                    range: (0, source.len_bytes()),
                    children: vec![],
                    container_frame: None,
                    content_frame: None,
                };
                height += blank.compute_layout(0.0, height, width, &metrics);
                roots.push(blank);
                last_root_block_end = source.len_bytes();
            }
        }

        // Handle trailing newlines at end of document
        let doc_end = source.len_bytes();
        if last_root_block_end < doc_end {
            let gap_lines = Self::count_newlines_in_range(source,last_root_block_end, doc_end);
            if gap_lines > 0 {
                debug!(
                    "LAYOUT: Inserting trailing BlankLine for gap {}..{} ({} lines)",
                    last_root_block_end, doc_end, gap_lines
                );
                let mut blank = LayoutBlock {
                    kind: BlockKind::BlankLine {
                        line_count: gap_lines,
                    },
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
        let debug_source: String = source
            .chars()
            .map(|c| match c {
                '\n' => '␊',
                '\r' => '␍',
                '\t' => '␉',
                _ => c,
            })
            .collect();

        debug!(
            "LAYOUT: Complete. {} root blocks, total height={}",
            roots.len(),
            height
        );

        LayoutState::new(roots, height, debug_source)
    }
}
