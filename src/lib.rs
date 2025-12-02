#![allow(unused_variables, unused_imports, dead_code)]
use anyhow::Result;
use color;
use color::ColorSpaceTag;
use cosmic_text::{Attrs, Buffer, Color, FontSystem, Metrics, SwashCache, fontdb};
use log::trace;
use ordered_float::OrderedFloat;
use ropey::{Rope, RopeSlice};
use std::collections::HashMap;
use std::collections::HashSet;
use tree_sitter::{Language, Parser, Point, Range, Tree, TreeCursor};
use tree_sitter_md::{INLINE_LANGUAGE, LANGUAGE};

pub struct DocumentState {
    pub source: Rope,
    pub parser: Parser,
    pub blk_lang: Language,
    pub inl_lang: Language,
    pub blk_tree: Tree,
    pub inl_trees: Vec<(Range, Tree)>,
    pub base_metrics: Metrics,
}

type AttrStack<'a> = Vec<Attrs<'a>>;

pub enum Decorator {
    Bullet,
    NumberedItem(usize), // buffer_id for the shaped marker text
    BlockQuote,
    CodeBlock,
    CodeSpan(usize, usize),     // Byte range for inline code spans
    Link(usize, usize, String), // Byte range in buffer and URL for links
    Table { col_count: usize },
    TableRow { is_header: bool },
    TableCell { col_index: usize },
}

pub struct BlockLayout {
    pub buffer_id: Option<usize>,
    pub decorators: Vec<Decorator>,
    pub parent_id: Option<usize>,
    pub child_ids: Vec<usize>,
}

impl BlockLayout {
    pub fn new() -> Self {
        BlockLayout {
            buffer_id: None,
            decorators: Vec::new(),
            parent_id: None,
            child_ids: Vec::new(),
        }
    }
}

pub struct LayoutState {
    pub roots: Vec<usize>,
    pub blocks: Vec<BlockLayout>,
    pub buffers: Vec<Buffer>,
    pub metrics: Metrics,
}

#[derive(Debug)]
pub struct Glyph {
    pub id: u16,
    pub x: f32,
    pub y: f32,
}

#[derive(Debug)]
pub struct GlyphRun {
    pub id: fontdb::ID,
    pub size: f32,
    pub color: Color,
    pub glyphs: Vec<Glyph>,
}

impl GlyphRun {
    pub fn from_layout_run(
        run: &cosmic_text::LayoutRun,
        y_offset: f32,
        x_offset: f32,
    ) -> Vec<Self> {
        use cosmic_text::Color;

        let mut out: Vec<Self> = Vec::new();
        let mut curr: Option<(fontdb::ID, f32, Color, Vec<Glyph>)> = None;
        trace!("converting layout run to glyph run, text: {}", run.text);
        trace!(
            "converting layout run to glyph run, position: x: {}, y: {}",
            x_offset, y_offset
        );
        for g in run.glyphs {
            let color = g.color_opt.unwrap_or(Color::rgba(0, 0, 0, 255));
            let key = (g.font_id, g.font_size, color);

            match &mut curr {
                Some((fid, size, col, glyphs)) if (*fid, *size, *col) == key => {
                    glyphs.push(Glyph {
                        id: g.glyph_id,
                        x: g.x + x_offset,
                        y: g.y + run.line_y + y_offset,
                    });
                }
                Some((fid, size, col, glyphs)) => {
                    out.push(GlyphRun {
                        id: *fid,
                        size: *size,
                        color: *col,
                        glyphs: std::mem::take(glyphs),
                    });
                    *fid = key.0;
                    *size = key.1;
                    *col = key.2;
                    glyphs.push(Glyph {
                        id: g.glyph_id,
                        x: g.x + x_offset,
                        y: g.y + run.line_y + y_offset,
                    });
                }
                None => {
                    curr = Some((
                        key.0,
                        key.1,
                        key.2,
                        vec![Glyph {
                            id: g.glyph_id,
                            x: g.x + x_offset,
                            y: g.y + run.line_y + y_offset,
                        }],
                    ));
                }
            }
        }

        if let Some((fid, size, col, glyphs)) = curr {
            out.push(GlyphRun {
                id: fid,
                size,
                color: col,
                glyphs,
            });
        }
        out
    }
}

#[derive(Debug)]
pub enum DrawCmd {
    GlyphRun(GlyphRun),
    FillCircle {
        x: f32,
        y: f32,
        r: f32,
        color: Color,
    },
    Line {
        x_start: f32,
        y_start: f32,
        x_end: f32,
        y_end: f32,
        width: f32,
        color: Color,
    },
    FillRect {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        color: Color,
    },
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
                        let (chunk, chunk_byte_start, _, _) = source.chunk_at_byte(byte);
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
                            let (chunk, chunk_byte_start, _, _) = source.chunk_at_byte(byte);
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
        &mut self,
        attrs: &AttrStack,
        range: &Range,
        font_system: &mut FontSystem,
    ) -> (Buffer, Vec<(usize, usize)>, Vec<(usize, usize, String)>) {
        trace!(
            "laying out slice: {:?}",
            self.source
                .byte_slice(range.start_byte..range.end_byte)
                .as_str()
        );
        let mut attr_stack = attrs.clone();
        let inline_roots = self.inline_trees_in_range(range);
        let mut spans: Vec<(&str, Attrs)> = Vec::new();
        let default_attrs = attr_stack.last().unwrap().clone();
        let mut code_span_ranges: Vec<(usize, usize)> = Vec::new();
        let mut link_ranges: Vec<(usize, usize, String)> = Vec::new();
        let mut buffer_byte_offset = 0usize; // Track current position in the buffer being built
        let mut layout_inline = |tree: &Tree,
                                 code_ranges: &mut Vec<(usize, usize)>,
                                 link_ranges: &mut Vec<(usize, usize, String)>,
                                 buffer_offset: &mut usize| {
            trace!("laying out inline tree");
            let mut entering = true;
            let mut cursor = tree.walk();
            let mut span_start = cursor.node().range().start_byte;
            let mut active_link: Option<(usize, String)> = None; // Track (start_offset, url) for the current link
            loop {
                let node = cursor.node();
                trace!("visiting inline node: {:?}, entering={}", node, entering);
                if entering {
                    match node.kind() {
                        "emphasis" | "strong_emphasis" => {
                            let is_strong = node.kind() == "strong_emphasis";
                            let delim_len = if is_strong { 2 } else { 1 };
                            let curr_attrs = attr_stack.last().unwrap().clone();
                            let span_stop = node.range().start_byte;
                            let slice = self.source.byte_slice(span_start..span_stop);
                            for chunk in slice.chunks() {
                                *buffer_offset += chunk.len();
                                spans.push((chunk, curr_attrs.clone()));
                            }
                            let new_attrs = if is_strong {
                                attr_stack
                                    .last()
                                    .unwrap()
                                    .clone()
                                    .weight(cosmic_text::Weight::BOLD)
                            } else {
                                attr_stack
                                    .last()
                                    .unwrap()
                                    .clone()
                                    .style(cosmic_text::Style::Italic)
                            };
                            attr_stack.push(new_attrs);
                            span_start = node.range().start_byte + delim_len;
                        }
                        "code_span" => {
                            let curr_attrs = attr_stack.last().unwrap().clone();
                            let span_stop = node.range().start_byte;
                            let slice = self.source.byte_slice(span_start..span_stop);
                            for chunk in slice.chunks() {
                                *buffer_offset += chunk.len();
                                spans.push((chunk, curr_attrs.clone()));
                            }
                            let new_attrs = attr_stack
                                .last()
                                .unwrap()
                                .clone()
                                .family(cosmic_text::Family::Monospace);
                            attr_stack.push(new_attrs);
                            let code_start_source = node.range().start_byte + 1; // Skip opening backtick
                            let code_end_source = node.range().end_byte - 1; // Skip closing backtick
                            // Record the buffer position where this code span will start
                            let code_start_buffer = *buffer_offset;
                            let code_length = code_end_source - code_start_source;
                            let code_end_buffer = code_start_buffer + code_length;
                            code_ranges.push((code_start_buffer, code_end_buffer));
                            span_start = code_start_source;
                        }
                        "inline_link" => {
                            // Output text before the link
                            let curr_attrs = attr_stack.last().unwrap().clone();
                            let span_stop = node.range().start_byte;
                            let slice = self.source.byte_slice(span_start..span_stop);
                            for chunk in slice.chunks() {
                                *buffer_offset += chunk.len();
                                spans.push((chunk, curr_attrs.clone()));
                            }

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

                            // Apply blue color for links and push to attr stack
                            // This way child nodes (including formatted text) will inherit the blue color
                            let link_attrs = attr_stack
                                .last()
                                .unwrap()
                                .clone()
                                .color(cosmic_text::Color::rgba(0, 102, 204, 255));
                            attr_stack.push(link_attrs);

                            // Track the link start position and URL
                            active_link = Some((*buffer_offset, link_url));

                            // Skip past the opening "["
                            span_start = node.range().start_byte + 1;
                        }
                        "[" | "]" | "(" | ")" => {
                            // Skip link syntax tokens (brackets and parens)
                            let curr_attrs = attr_stack.last().unwrap().clone();
                            let span_stop = node.range().start_byte;
                            if span_stop > span_start {
                                let slice = self.source.byte_slice(span_start..span_stop);
                                for chunk in slice.chunks() {
                                    *buffer_offset += chunk.len();
                                    spans.push((chunk, curr_attrs.clone()));
                                }
                            }
                            span_start = node.range().end_byte;
                        }
                        "link_destination" => {
                            // Skip the URL entirely
                            let curr_attrs = attr_stack.last().unwrap().clone();
                            let span_stop = node.range().start_byte;
                            if span_stop > span_start {
                                let slice = self.source.byte_slice(span_start..span_stop);
                                for chunk in slice.chunks() {
                                    *buffer_offset += chunk.len();
                                    spans.push((chunk, curr_attrs.clone()));
                                }
                            }
                            span_start = node.range().end_byte;
                        }
                        ">" => {
                            // Block quote continuation marker - output text before it, then skip it and any following space
                            let curr_attrs = attr_stack.last().unwrap().clone();
                            let span_stop = node.range().start_byte;
                            if span_stop > span_start {
                                let slice = self.source.byte_slice(span_start..span_stop);
                                for chunk in slice.chunks() {
                                    *buffer_offset += chunk.len();
                                    spans.push((chunk, curr_attrs.clone()));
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
                        let curr_attrs = attr_stack.last().unwrap().clone();
                        let span_stop = node.range().end_byte - offset;
                        let slice = self.source.byte_slice(span_start..span_stop);
                        for chunk in slice.chunks() {
                            *buffer_offset += chunk.len();
                            spans.push((chunk, curr_attrs.clone()));
                        }
                        if pop {
                            attr_stack.pop();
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
                            // Take the active link and record the range
                            if let Some((link_start, url)) = active_link.take() {
                                link_ranges.push((link_start, *buffer_offset, url));
                            }
                            // Pop the blue color attrs
                            attr_stack.pop();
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
        };

        inline_roots.iter().for_each(|tree| {
            layout_inline(
                tree,
                &mut code_span_ranges,
                &mut link_ranges,
                &mut buffer_byte_offset,
            )
        });
        let mut buffer = Buffer::new(font_system, self.base_metrics);
        buffer.set_rich_text(
            font_system,
            spans,
            &default_attrs,
            cosmic_text::Shaping::Advanced,
            None,
        );
        buffer.shape_until_scroll(font_system, false);
        (buffer, code_span_ranges, link_ranges)
    }

    fn inline_trees_in_range(&self, range: &Range) -> Vec<&Tree> {
        self.inl_trees
            .iter()
            .filter(|(r, _)| range.start_byte <= r.start_byte && r.end_byte <= range.end_byte)
            .map(|(_, t)| t)
            .collect()
    }

    fn inline_tree_indices_in_range(&self, range: &Range) -> Vec<usize> {
        self.inl_trees
            .iter()
            .enumerate()
            .filter_map(|(i, (r, _))| {
                if range.start_byte <= r.start_byte && range.end_byte >= r.end_byte {
                    Some(i)
                } else {
                    None
                }
            })
            .collect()
    }

    pub fn layout(&mut self, font_system: &mut FontSystem) -> LayoutState {
        let mut blocks = Vec::new();
        let mut curr_blk_id: Option<usize> = None;
        let mut inline_tree_ranges: Vec<(usize, AttrStack, Range)> = Vec::new(); // (block_id, attr_stack, range)
        let mut marker_texts: Vec<(usize, String)> = Vec::new(); // (block_id, marker_text)
        let mut code_blocks: Vec<(usize, String)> = Vec::new(); // (block_id, code_content)
        let mut cursor = self.blk_tree.walk();
        let mut entering = true;
        let mut roots = Vec::new();
        let mut attr_stack = AttrStack::new();
        attr_stack.push(Attrs::new().metrics(self.base_metrics));
        loop {
            let node = cursor.node();
            trace!("visiting block node: {:?}, entering={}", node, entering);
            if entering {
                match node.kind() {
                    "atx_heading" => {
                        let level = self.extract_atx_heading_level(&mut cursor);
                        let size = match level {
                            1 => 32.0,
                            2 => 28.0,
                            3 => 24.0,
                            4 => 20.0,
                            _ => 16.0,
                        };
                        let metrics = Metrics::new(size, size);
                        let attrs = Attrs::new()
                            .metrics(metrics)
                            .weight(cosmic_text::Weight::SEMIBOLD);
                        attr_stack.push(attrs);
                        blocks.push(BlockLayout {
                            decorators: Vec::new(),
                            parent_id: curr_blk_id,
                            child_ids: Vec::new(),
                            buffer_id: None,
                        });
                        let next_blk_id = blocks.len() - 1;
                        if let Some(id) = curr_blk_id {
                            blocks[id].child_ids.push(next_blk_id);
                        } else {
                            roots.push(next_blk_id);
                        }
                        curr_blk_id = Some(next_blk_id);
                    }
                    "block_quote" => {
                        blocks.push(BlockLayout {
                            decorators: vec![Decorator::BlockQuote],
                            parent_id: curr_blk_id,
                            child_ids: Vec::new(),
                            buffer_id: None,
                        });
                        let next_blk_id = blocks.len() - 1;
                        if let Some(id) = curr_blk_id {
                            blocks[id].child_ids.push(next_blk_id);
                        } else {
                            roots.push(next_blk_id);
                        }
                        curr_blk_id = Some(next_blk_id);
                    }
                    "fenced_code_block" => {
                        let code_content = self.extract_fenced_code_content(&mut cursor);
                        blocks.push(BlockLayout {
                            decorators: vec![Decorator::CodeBlock],
                            parent_id: curr_blk_id,
                            child_ids: Vec::new(),
                            buffer_id: None,
                        });
                        let next_blk_id = blocks.len() - 1;
                        code_blocks.push((next_blk_id, code_content));
                        if let Some(id) = curr_blk_id {
                            blocks[id].child_ids.push(next_blk_id);
                        } else {
                            roots.push(next_blk_id);
                        }
                        curr_blk_id = Some(next_blk_id);
                    }
                    "indented_code_block" => {
                        let code_content = self.extract_indented_code_content(&mut cursor);
                        blocks.push(BlockLayout {
                            decorators: vec![Decorator::CodeBlock],
                            parent_id: curr_blk_id,
                            child_ids: Vec::new(),
                            buffer_id: None,
                        });
                        let next_blk_id = blocks.len() - 1;
                        code_blocks.push((next_blk_id, code_content));
                        if let Some(id) = curr_blk_id {
                            blocks[id].child_ids.push(next_blk_id);
                        } else {
                            roots.push(next_blk_id);
                        }
                        curr_blk_id = Some(next_blk_id);
                    }
                    "paragraph" => {
                        blocks.push(BlockLayout {
                            decorators: Vec::new(),
                            parent_id: curr_blk_id,
                            child_ids: Vec::new(),
                            buffer_id: None,
                        });
                        let next_blk_id = blocks.len() - 1;
                        if let Some(id) = curr_blk_id {
                            blocks[id].child_ids.push(next_blk_id);
                        } else {
                            roots.push(next_blk_id);
                        }
                        curr_blk_id = Some(next_blk_id);
                    }
                    "inline" => {
                        let block_id = curr_blk_id.expect("current block is none!");
                        inline_tree_ranges.push((
                            block_id,
                            attr_stack.clone(),
                            node.range().clone(),
                        ));
                        let buffer_id = inline_tree_ranges.len() - 1;
                        if blocks[block_id].buffer_id.replace(buffer_id).is_some() {
                            panic!("buffer id for block id {:?} is already set!", curr_blk_id);
                        }
                    }
                    "list_item" => {
                        blocks.push(BlockLayout {
                            decorators: Vec::new(),
                            parent_id: curr_blk_id,
                            child_ids: Vec::new(),
                            buffer_id: None,
                        });
                        let next_blk_id = blocks.len() - 1;
                        if let Some(id) = curr_blk_id {
                            blocks[id].child_ids.push(next_blk_id);
                        } else {
                            roots.push(next_blk_id);
                        }
                        curr_blk_id = Some(next_blk_id);
                    }
                    "list_marker_minus" => {
                        if let Some(id) = curr_blk_id {
                            blocks[id].decorators.push(Decorator::Bullet);
                        }
                    }
                    "list_marker_dot" => {
                        if let Some(id) = curr_blk_id {
                            let range = node.range();
                            let marker_text = self
                                .source
                                .byte_slice(range.start_byte..range.end_byte)
                                .as_str()
                                .unwrap_or("1.");
                            // Extract just the number part (e.g., "1. " -> "1.")
                            let number_text = marker_text.trim_end().to_string();
                            marker_texts.push((id, number_text));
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
                        blocks.push(BlockLayout {
                            decorators: vec![Decorator::Table { col_count }],
                            parent_id: curr_blk_id,
                            child_ids: Vec::new(),
                            buffer_id: None,
                        });
                        let next_blk_id = blocks.len() - 1;
                        if let Some(id) = curr_blk_id {
                            blocks[id].child_ids.push(next_blk_id);
                        } else {
                            roots.push(next_blk_id);
                        }
                        curr_blk_id = Some(next_blk_id);
                    }
                    "pipe_table_header" => {
                        // Header row - create with is_header=true
                        blocks.push(BlockLayout {
                            decorators: vec![Decorator::TableRow { is_header: true }],
                            parent_id: curr_blk_id,
                            child_ids: Vec::new(),
                            buffer_id: None,
                        });
                        let next_blk_id = blocks.len() - 1;
                        if let Some(id) = curr_blk_id {
                            blocks[id].child_ids.push(next_blk_id);
                        } else {
                            roots.push(next_blk_id);
                        }
                        curr_blk_id = Some(next_blk_id);
                    }
                    "pipe_table_delimiter_row" => {
                        // Skip delimiter rows entirely - don't create a block
                    }
                    "pipe_table_row" => {
                        // Data rows - create with is_header=false
                        blocks.push(BlockLayout {
                            decorators: vec![Decorator::TableRow { is_header: false }],
                            parent_id: curr_blk_id,
                            child_ids: Vec::new(),
                            buffer_id: None,
                        });
                        let next_blk_id = blocks.len() - 1;
                        if let Some(id) = curr_blk_id {
                            blocks[id].child_ids.push(next_blk_id);
                        } else {
                            roots.push(next_blk_id);
                        }
                        curr_blk_id = Some(next_blk_id);
                    }
                    "pipe_table_cell" => {
                        // Get column index based on position in row
                        let col_index = if let Some(row_id) = curr_blk_id {
                            blocks[row_id].child_ids.len()
                        } else {
                            0
                        };

                        blocks.push(BlockLayout {
                            decorators: vec![Decorator::TableCell { col_index }],
                            parent_id: curr_blk_id,
                            child_ids: Vec::new(),
                            buffer_id: None,
                        });
                        let next_blk_id = blocks.len() - 1;
                        if let Some(id) = curr_blk_id {
                            blocks[id].child_ids.push(next_blk_id);
                        } else {
                            roots.push(next_blk_id);
                        }
                        curr_blk_id = Some(next_blk_id);

                        // Now handle the inline content for this cell
                        inline_tree_ranges.push((
                            next_blk_id,
                            attr_stack.clone(),
                            node.range().clone(),
                        ));
                        let buffer_id = inline_tree_ranges.len() - 1;
                        blocks[next_blk_id].buffer_id = Some(buffer_id);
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
                    "atx_heading" => {
                        let _ = attr_stack.pop();
                        curr_blk_id =
                            blocks[curr_blk_id.expect("current block id is none!")].parent_id;
                    }
                    "list_item"
                    | "paragraph"
                    | "block_quote"
                    | "fenced_code_block"
                    | "indented_code_block" => {
                        curr_blk_id = blocks[curr_blk_id.expect("current block is none!")].parent_id
                    }
                    "pipe_table" => {
                        curr_blk_id =
                            blocks[curr_blk_id.expect("current block is none!")].parent_id;
                    }
                    "pipe_table_header" | "pipe_table_row" => {
                        // Pop back to the table
                        if let Some(id) = curr_blk_id {
                            if blocks[id]
                                .decorators
                                .iter()
                                .any(|d| matches!(d, Decorator::TableRow { .. }))
                            {
                                curr_blk_id = blocks[id].parent_id;
                            }
                        }
                    }
                    "pipe_table_cell" => {
                        // Pop back to the row
                        if let Some(id) = curr_blk_id {
                            if blocks[id]
                                .decorators
                                .iter()
                                .any(|d| matches!(d, Decorator::TableCell { .. }))
                            {
                                curr_blk_id = blocks[id].parent_id;
                            }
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

        // Create inline buffers first (keeps existing buffer_id references valid)
        let mut buffers: Vec<Buffer> = Vec::new();
        for (block_id, attr_stack, range) in &inline_tree_ranges {
            let (buffer, code_span_ranges, link_ranges) =
                self.layout_inline_node(attr_stack, range, font_system);
            buffers.push(buffer);
            // Add CodeSpan decorators to the block for each inline code span
            for (start, end) in code_span_ranges {
                blocks[*block_id]
                    .decorators
                    .push(Decorator::CodeSpan(start, end));
            }
            // Add Link decorators to the block for each link
            for (start, end, url) in link_ranges {
                blocks[*block_id]
                    .decorators
                    .push(Decorator::Link(start, end, url));
            }
        }

        // Create marker buffers and update decorators with buffer IDs
        for (block_id, marker_text) in marker_texts {
            let mut buffer = Buffer::new(font_system, self.base_metrics);
            buffer.set_text(
                font_system,
                &marker_text,
                &Attrs::new(),
                cosmic_text::Shaping::Advanced,
            );
            buffer.shape_until_scroll(font_system, false);
            let buffer_id = buffers.len();
            buffers.push(buffer);
            blocks[block_id]
                .decorators
                .push(Decorator::NumberedItem(buffer_id));
        }

        // Create code block buffers and update blocks with buffer IDs
        for (block_id, code_content) in code_blocks {
            let attrs = Attrs::new().family(cosmic_text::Family::Monospace);
            let mut buffer = Buffer::new(font_system, self.base_metrics);
            buffer.set_text(
                font_system,
                &code_content,
                &attrs,
                cosmic_text::Shaping::Advanced,
            );
            buffer.shape_until_scroll(font_system, false);
            let buffer_id = buffers.len();
            buffers.push(buffer);
            blocks[block_id].buffer_id = Some(buffer_id);
        }

        LayoutState {
            roots,
            blocks,
            buffers,
            metrics: self.base_metrics,
        }
    }
}

impl LayoutState {
    pub fn draw<DrawFn>(&self, f: &mut DrawFn)
    where
        DrawFn: FnMut(DrawCmd),
    {
        let mut y_offset = 0.0;
        let x_offset = 0.0;
        for root_id in &self.roots {
            let blk = &self.blocks[*root_id];
            (_, y_offset) = self.draw_block(f, blk, y_offset, x_offset);
        }
    }

    fn draw_link_underlines<DrawFn>(
        &self,
        f: &mut DrawFn,
        lrun: &cosmic_text::LayoutRun,
        link_ranges: &[(usize, usize, String)],
        x_offset: f32,
        y_offset: f32,
    ) where
        DrawFn: FnMut(DrawCmd),
    {
        if link_ranges.is_empty() {
            return;
        }

        let underline_thickness = self.metrics.font_size * 0.05;
        let underline_offset = self.metrics.font_size * 0.15;

        let mut i = 0;
        while i < lrun.glyphs.len() {
            let glyph = &lrun.glyphs[i];

            let in_link = link_ranges
                .iter()
                .any(|(start, end, _)| glyph.start >= *start && glyph.start < *end);

            if in_link {
                let mut min_x = glyph.x;
                let mut max_x = glyph.x + glyph.w;
                let mut j = i + 1;

                while j < lrun.glyphs.len() {
                    let next_glyph = &lrun.glyphs[j];
                    let next_in_link = link_ranges.iter().any(|(start, end, _)| {
                        next_glyph.start >= *start && next_glyph.start < *end
                    });

                    if !next_in_link {
                        break;
                    }

                    min_x = min_x.min(next_glyph.x);
                    max_x = max_x.max(next_glyph.x + next_glyph.w);
                    j += 1;
                }

                f(DrawCmd::Line {
                    x_start: x_offset + min_x,
                    y_start: y_offset + lrun.line_y + underline_offset,
                    x_end: x_offset + max_x,
                    y_end: y_offset + lrun.line_y + underline_offset,
                    width: underline_thickness,
                    color: Color::rgba(0, 102, 204, 255),
                });

                i = j;
            } else {
                i += 1;
            }
        }
    }

    fn draw_block<DrawFn>(
        &self,
        f: &mut DrawFn,
        block: &BlockLayout,
        mut y_offset: f32,
        mut x_offset: f32,
    ) -> (f32, f32)
    where
        DrawFn: FnMut(DrawCmd),
    {
        let (x_start, y_start) = (x_offset, y_offset);
        let mut is_code_block = false;
        let mut code_span_ranges: Vec<(usize, usize)> = Vec::new();
        let mut link_ranges: Vec<(usize, usize, String)> = Vec::new();
        for decorator in &block.decorators {
            match decorator {
                Decorator::Bullet => {
                    let radius = self.metrics.font_size / 5.0;
                    let x_center = x_offset + radius;
                    let y_center = y_offset + self.metrics.line_height / 2.0;
                    trace!(
                        "Drawing round bullet with center: ({}, {}) and radius: {}",
                        x_center, y_center, radius
                    );
                    f(DrawCmd::FillCircle {
                        x: x_center,
                        y: y_center,
                        r: radius,
                        color: Color::rgba(0, 0, 0, 255),
                    });
                    x_offset = x_offset + 4.0 * radius;
                }
                Decorator::NumberedItem(buffer_id) => {
                    let buffer = &self.buffers[*buffer_id];
                    let mut marker_width = 0.0f32;
                    for lrun in buffer.layout_runs() {
                        // Track the width from the rightmost glyph
                        for g in lrun.glyphs.iter() {
                            marker_width = marker_width.max(g.x + g.w);
                        }
                        let glyph_runs = GlyphRun::from_layout_run(&lrun, y_offset, x_offset);
                        for grun in glyph_runs {
                            f(DrawCmd::GlyphRun(grun));
                        }
                    }
                    // Add spacing after the marker
                    x_offset = x_offset + marker_width + self.metrics.font_size * 0.3;
                }
                Decorator::BlockQuote => {
                    // adjust the offset of the child blocks, draw the block quote
                    // later when we know the actual height of the block
                    x_offset = x_offset + self.metrics.line_height / 3.0;
                }
                Decorator::CodeBlock => {
                    // Code blocks will be drawn with a background and padding
                    // We'll handle this after we know the height
                    is_code_block = true;
                }
                Decorator::CodeSpan(start, end) => {
                    code_span_ranges.push((*start, *end));
                }
                Decorator::Link(start, end, url) => {
                    link_ranges.push((*start, *end, url.clone()));
                }
                Decorator::Table { col_count: _ } => {
                    // Table just acts as a container - rows handle the layout
                    // We'll draw borders after all content is rendered
                }
                Decorator::TableRow { is_header: _ } => {
                    // Row will be handled specially below to arrange cells horizontally
                }
                Decorator::TableCell { col_index: _ } => {
                    // Cell drawing is handled in the row's special loop
                }
            }
        }
        if let Some(bid) = block.buffer_id {
            let buffer = &self.buffers[bid];
            let mut buffer_height = 0.0;

            // For code blocks, add vertical spacing and draw background
            if is_code_block {
                let padding = self.metrics.font_size * 0.3;
                let vertical_margin = self.metrics.line_height * 0.5;

                // Add top margin + padding/2 to account for background extending above text
                // This makes top and bottom spacing symmetric
                y_offset += vertical_margin + padding / 2.0;

                // Calculate total buffer height
                let mut total_height = 0.0;
                let mut max_width = 0.0f32;
                for lrun in buffer.layout_runs() {
                    total_height += lrun.line_height;
                    for g in lrun.glyphs.iter() {
                        max_width = max_width.max(g.x + g.w);
                    }
                }

                // Draw background rectangle with symmetric padding
                f(DrawCmd::FillRect {
                    x: x_offset - padding,
                    y: y_offset - padding / 2.0,
                    width: max_width + padding * 2.0,
                    height: total_height + padding,
                    color: Color::rgba(240, 240, 240, 255),
                });
                // Note: Don't modify x_offset - background already has symmetric horizontal padding
            }

            for lrun in buffer.layout_runs() {
                // Draw backgrounds for inline code spans first
                if !code_span_ranges.is_empty() {
                    let code_padding = self.metrics.font_size * 0.15;
                    let ranges = &code_span_ranges;

                    // Group consecutive glyphs that are in code spans
                    let mut i = 0;
                    while i < lrun.glyphs.len() {
                        let glyph = &lrun.glyphs[i];

                        // Check if this glyph is in a code span
                        let in_code_span = ranges
                            .iter()
                            .any(|(start, end)| glyph.start >= *start && glyph.start < *end);

                        if in_code_span {
                            // Find the extent of consecutive code glyphs
                            let mut min_x = glyph.x;
                            let mut max_x = glyph.x + glyph.w;
                            let mut j = i + 1;

                            while j < lrun.glyphs.len() {
                                let next_glyph = &lrun.glyphs[j];
                                let next_in_code = ranges.iter().any(|(start, end)| {
                                    next_glyph.start >= *start && next_glyph.start < *end
                                });

                                if !next_in_code {
                                    break;
                                }

                                min_x = min_x.min(next_glyph.x);
                                max_x = max_x.max(next_glyph.x + next_glyph.w);
                                j += 1;
                            }

                            // Draw background for this code span
                            // Use the font's metrics for proper height
                            // Fine-tuned for visual balance
                            let ascent = self.metrics.font_size * 0.80;
                            let descent = self.metrics.font_size * 0.20;
                            let text_height = ascent + descent;

                            f(DrawCmd::FillRect {
                                x: x_offset + min_x - code_padding,
                                y: y_offset + lrun.line_y - ascent - code_padding,
                                width: max_x - min_x + code_padding * 2.0,
                                height: text_height + code_padding * 2.0,
                                color: Color::rgba(240, 240, 240, 255),
                            });

                            i = j; // Skip the glyphs we just processed
                        } else {
                            i += 1;
                        }
                    }
                }

                buffer_height += lrun.line_height;
                let glyph_runs = GlyphRun::from_layout_run(&lrun, y_offset, x_offset);
                for grun in glyph_runs {
                    f(DrawCmd::GlyphRun(grun));
                }

                // Draw underlines for links after text is rendered
                self.draw_link_underlines(f, &lrun, &link_ranges, x_offset, y_offset);
            }
            y_offset += buffer_height;

            // Add bottom margin for code blocks (no x_offset adjustment needed)
            if is_code_block {
                let padding = self.metrics.font_size * 0.3;
                let vertical_margin = self.metrics.line_height * 0.5;
                // Add bottom padding (from background) and margin (matching top margin)
                // The padding/2 accounts for the background extending below the text
                y_offset += padding / 2.0 + vertical_margin;
            }
        }

        // Handle tables specially - calculate column widths across all rows first
        if let Some(Decorator::Table { col_count }) = block.decorators.iter().find_map(|d| {
            if let Decorator::Table { col_count } = d {
                Some(d)
            } else {
                None
            }
        }) {
            let cell_padding = 5.0;
            let min_cell_width = 20.0;

            // Calculate column widths by examining all cells across all rows
            let mut col_widths: Vec<f32> = vec![min_cell_width; *col_count];
            for row_id in &block.child_ids {
                let row = &self.blocks[*row_id];
                for (col_idx, cell_id) in row.child_ids.iter().enumerate() {
                    if col_idx >= *col_count {
                        break;
                    }
                    let cell = &self.blocks[*cell_id];
                    if let Some(bid) = cell.buffer_id {
                        let buffer = &self.buffers[bid];
                        let mut cell_width = 0.0f32;
                        for lrun in buffer.layout_runs() {
                            for g in lrun.glyphs.iter() {
                                cell_width = cell_width.max(g.x + g.w);
                            }
                        }
                        // Add padding to the content width
                        col_widths[col_idx] =
                            col_widths[col_idx].max(cell_width + cell_padding * 2.0);
                    }
                }
            }

            let border_color = Color::rgba(180, 180, 180, 255);
            let border_width = 1.0;
            let table_width: f32 = col_widths.iter().sum();

            // Draw each row
            for row_id in &block.child_ids {
                let row = &self.blocks[*row_id];
                let row_y = y_offset;

                // Calculate row height
                let mut row_height = self.metrics.line_height;
                for cell_id in &row.child_ids {
                    let cell = &self.blocks[*cell_id];
                    if let Some(bid) = cell.buffer_id {
                        let buffer = &self.buffers[bid];
                        let mut buffer_height = 0.0;
                        for lrun in buffer.layout_runs() {
                            buffer_height += lrun.line_height;
                        }
                        row_height = row_height.max(buffer_height);
                    }
                }

                // Draw cells
                let mut cell_x = x_offset;
                for (col_idx, cell_id) in row.child_ids.iter().enumerate() {
                    if col_idx >= *col_count {
                        break;
                    }
                    let cell = &self.blocks[*cell_id];
                    if let Some(bid) = cell.buffer_id {
                        // Collect link ranges from cell decorators
                        let mut cell_link_ranges: Vec<(usize, usize, String)> = Vec::new();
                        for decorator in &cell.decorators {
                            if let Decorator::Link(start, end, url) = decorator {
                                cell_link_ranges.push((*start, *end, url.clone()));
                            }
                        }

                        let buffer = &self.buffers[bid];
                        for lrun in buffer.layout_runs() {
                            let glyph_runs =
                                GlyphRun::from_layout_run(&lrun, row_y, cell_x + cell_padding);
                            for grun in glyph_runs {
                                f(DrawCmd::GlyphRun(grun));
                            }

                            // Draw underlines for links in table cells
                            self.draw_link_underlines(
                                f,
                                &lrun,
                                &cell_link_ranges,
                                cell_x + cell_padding,
                                row_y,
                            );
                        }
                    }
                    cell_x += col_widths[col_idx];
                }

                // Draw horizontal line at top of row
                f(DrawCmd::Line {
                    x_start: x_offset,
                    y_start: row_y,
                    x_end: x_offset + table_width,
                    y_end: row_y,
                    width: border_width,
                    color: border_color,
                });

                // Draw vertical lines for each column
                let mut line_x = x_offset;
                for col_idx in 0..=*col_count {
                    f(DrawCmd::Line {
                        x_start: line_x,
                        y_start: row_y,
                        x_end: line_x,
                        y_end: row_y + row_height,
                        width: border_width,
                        color: border_color,
                    });
                    if col_idx < *col_count {
                        line_x += col_widths[col_idx];
                    }
                }

                y_offset += row_height;
            }

            // Draw bottom border of table
            f(DrawCmd::Line {
                x_start: x_offset,
                y_start: y_offset,
                x_end: x_offset + table_width,
                y_end: y_offset,
                width: border_width,
                color: border_color,
            });
        } else if block
            .decorators
            .iter()
            .any(|d| matches!(d, Decorator::TableRow { .. }))
        {
            // Table rows are handled by the parent Table block, skip here
        } else {
            for cid in &block.child_ids {
                let child = &self.blocks[*cid];
                (x_offset, y_offset) = self.draw_block(f, &child, y_offset, x_offset);
            }
        }

        for decorator in &block.decorators {
            match decorator {
                Decorator::BlockQuote => {
                    let width = self.metrics.line_height / 10.0;
                    let x0 = x_start + width / 2.0;
                    let y0 = y_start;
                    let x1 = x0;
                    let y1 = y_offset;
                    f(DrawCmd::Line {
                        x_start: x0,
                        y_start: y0,
                        x_end: x1,
                        y_end: y1,
                        width: self.metrics.line_height / 10.0,
                        color: Color::rgba(0, 0, 0, 255),
                    });
                    trace!(
                        "Drawing block quote from ({}, {}) to ({}, {})",
                        x0, y0, x1, y1
                    );
                }
                _ => {}
            }
        }

        (x_offset, y_offset)
    }
}
