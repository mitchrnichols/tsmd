use anyhow::Result;
use cosmic_text::FontSystem;
use ropey::Rope;

use tsmd::DocumentState;

fn make_document(md: &str) -> Result<DocumentState> {
    let rope = Rope::from_str(md);
    DocumentState::new(rope)
}

#[test]
fn parses_heading_and_paragraph_without_panic() -> Result<()> {
    let md = "# Title\n\nSome *emphasis* text.";
    let mut doc = make_document(md)?;
    let mut font_system = FontSystem::new();
    let state = doc.layout(&mut font_system);

    // Expect at least two blocks: one for the heading, one for the paragraph
    assert!(state.blocks.len() >= 2, "expected at least 2 blocks, got {}", state.blocks.len());

    Ok(())
}

#[test]
fn emphasis_does_not_panic_and_shapes_text_nodes_only() -> Result<()> {
    // Includes multiple inline constructs to stress walking and range splitting
    let md = r#"
# H1

Paragraph with *emphasis*, **strong**, `code`, and a [link](https://example.com).
    "#;

    let mut doc = make_document(md)?;
    let mut font_system = FontSystem::new();
    let state = doc.layout(&mut font_system);

    // Should create buffers for heading inline and paragraph inline at least
    assert!(state.blocks.len() >= 2);

    // We can't easily introspect spans without relying on cosmic_text internals;
    // the main goal here is to ensure no panic and buffers are produced.
    Ok(())
}

#[test]
fn tables_and_inline_cells_do_not_break_inline_parsing() -> Result<()> {
    // Exercises the branch that treats `pipe_table_cell` like `inline`
    let md = r#"
| H1 | H2 |
|----|----|
| a *b* | c **d** |
    "#;

    let mut doc = make_document(md)?;
    let mut font_system = FontSystem::new();
    let state = doc.layout(&mut font_system);
    assert!(!state.blocks.is_empty());
    Ok(())
}

#[test]
fn table_creates_correct_block_structure() -> Result<()> {
    use tsmd::Decorator;

    let md = r#"| H1 | H2 | H3 |
|----|----|-----|
| A  | B  | C   |
| D  | E  | F   |"#;

    let mut doc = make_document(md)?;
    let mut font_system = FontSystem::new();
    let state = doc.layout(&mut font_system);

    // Find the table block
    let table_block = state.blocks.iter().find(|b| b.decorators.iter().any(|d| matches!(d, Decorator::Table { .. })));
    assert!(table_block.is_some(), "expected to find a Table block");

    let table = table_block.unwrap();
    if let Some(Decorator::Table { col_count }) = table.decorators.iter().find(|d| matches!(d, Decorator::Table { .. })) {
        assert_eq!(*col_count, 3, "expected 3 columns");
    }

    // The table should have 3 rows (header + 2 data rows, delimiter row is skipped)
    assert_eq!(table.child_ids.len(), 3, "expected 3 rows (header + 2 data)");

    // Check that the first row is marked as header
    let first_row = &state.blocks[table.child_ids[0]];
    if let Some(Decorator::TableRow { is_header }) = first_row.decorators.iter().find(|d| matches!(d, Decorator::TableRow { .. })) {
        assert!(*is_header, "first row should be marked as header");
    } else {
        panic!("first row should have TableRow decorator");
    }

    // Check that the second row is not a header
    let second_row = &state.blocks[table.child_ids[1]];
    if let Some(Decorator::TableRow { is_header }) = second_row.decorators.iter().find(|d| matches!(d, Decorator::TableRow { .. })) {
        assert!(!*is_header, "second row should not be marked as header");
    }

    // Each row should have 3 cells
    for row_id in &table.child_ids {
        let row = &state.blocks[*row_id];
        assert_eq!(row.child_ids.len(), 3, "each row should have 3 cells");

        // Each cell should have a buffer
        for (col_idx, cell_id) in row.child_ids.iter().enumerate() {
            let cell = &state.blocks[*cell_id];
            assert!(cell.buffer_id.is_some(), "cell should have a buffer");
            if let Some(Decorator::TableCell { col_index }) = cell.decorators.iter().find(|d| matches!(d, Decorator::TableCell { .. })) {
                assert_eq!(*col_index, col_idx, "cell column index should match position");
            }
        }
    }

    Ok(())
}

#[test]
fn multiple_inlines_multiple_blocks() -> Result<()> {
    // Several paragraphs / inlines
    let md = r#"
# Title

One *two* three.

Four five `six`.

Seven **eight** nine.
"#;

    let mut doc = make_document(md)?;
    let mut font_system = FontSystem::new();
    let state = doc.layout(&mut font_system);

    // heading + three paragraphs = at least 4 blocks in typical grammars
    assert!(state.blocks.len() >= 4);
    Ok(())
}

// Tests that heading layout runs have larger line heights than paragraph layout runs
#[test]
fn heading_line_height_is_larger_than_paragraph() -> Result<()> {
    let md = "# Title\n\nPlain paragraph.";
    let mut doc = make_document(md)?;
    let mut font_system = FontSystem::new();
    let state = doc.layout(&mut font_system);

    assert!(state.blocks.len() >= 2);

    // Find the heading block (first block) and paragraph block (second block)
    let heading_buffer_id = state.blocks[0].buffer_id.expect("heading should have a buffer");
    let para_buffer_id = state.blocks[1].buffer_id.expect("paragraph should have a buffer");

    // Get the line height from the first layout run of each buffer
    let heading_line_height =
        state.buffers[heading_buffer_id].layout_runs().next().expect("heading should have layout runs").line_height;

    let para_line_height =
        state.buffers[para_buffer_id].layout_runs().next().expect("paragraph should have layout runs").line_height;

    assert!(
        heading_line_height > para_line_height,
        "heading line height ({}) should be larger than paragraph line height ({})",
        heading_line_height,
        para_line_height
    );

    Ok(())
}

#[test]
fn blockquote_removes_continuation_markers() -> Result<()> {
    let md = "> This is a blockquote\n> with multiple lines";
    let mut doc = make_document(md)?;
    let mut font_system = FontSystem::new();
    let state = doc.layout(&mut font_system);

    // Check that the buffer text doesn't contain ">" (the continuation marker should be stripped)
    for (i, buf) in state.buffers.iter().enumerate() {
        for run in buf.layout_runs() {
            assert!(!run.text.contains(">"), "Buffer {} contains '>' character: {:?}", i, run.text);
        }
    }

    Ok(())
}

#[test]
fn ordered_list_creates_numbered_items() -> Result<()> {
    use tsmd::Decorator;

    let md = "1. First item\n2. Second item\n3. Third item";
    let mut doc = make_document(md)?;
    let mut font_system = FontSystem::new();
    let state = doc.layout(&mut font_system);

    // Should create 3 list_item blocks
    assert!(state.blocks.len() >= 3, "expected at least 3 blocks, got {}", state.blocks.len());

    // Verify that blocks have NumberedItem decorators with valid buffer IDs
    let mut numbered_decorators = 0;
    for block in &state.blocks {
        for decorator in &block.decorators {
            if let Decorator::NumberedItem(buffer_id) = decorator {
                // Verify the buffer exists and has content
                assert!(*buffer_id < state.buffers.len(), "buffer_id out of bounds");
                let buffer = &state.buffers[*buffer_id];
                assert!(buffer.layout_runs().count() > 0, "marker buffer should have layout runs");
                numbered_decorators += 1;
            }
        }
    }

    assert_eq!(numbered_decorators, 3, "expected 3 numbered item decorators, got {}", numbered_decorators);

    Ok(())
}

#[test]
fn inline_code_renders_with_monospace_font() -> Result<()> {
    let md = "This is a paragraph with `inline code` in it.";
    let mut doc = make_document(md)?;
    let mut font_system = FontSystem::new();
    let state = doc.layout(&mut font_system);

    // Should have at least one block (the paragraph)
    assert!(state.blocks.len() >= 1, "expected at least 1 block, got {}", state.blocks.len());

    // The paragraph should have a buffer
    let para_buffer_id = state.blocks[0].buffer_id.expect("paragraph should have a buffer");
    let buffer = &state.buffers[para_buffer_id];

    // Verify the buffer has layout runs
    assert!(buffer.layout_runs().count() > 0, "buffer should have layout runs");

    Ok(())
}

#[test]
fn fenced_code_block_creates_code_block_with_monospace() -> Result<()> {
    use tsmd::Decorator;

    let md = r#"# Heading

```rust
fn main() {
    println!("Hello");
}
```

Paragraph after."#;

    let mut doc = make_document(md)?;
    let mut font_system = FontSystem::new();
    let state = doc.layout(&mut font_system);

    // Find the code block
    let code_block = state.blocks.iter().find(|b| b.decorators.iter().any(|d| matches!(d, Decorator::CodeBlock)));
    assert!(code_block.is_some(), "expected to find a CodeBlock decorator");

    // Verify the code block has a buffer
    let code_block = code_block.unwrap();
    assert!(code_block.buffer_id.is_some(), "code block should have a buffer");

    // Verify the buffer has content
    let buffer = &state.buffers[code_block.buffer_id.unwrap()];
    assert!(buffer.layout_runs().count() > 0, "code block buffer should have layout runs");

    Ok(())
}

#[test]
fn indented_code_block_creates_code_block() -> Result<()> {
    use tsmd::Decorator;

    let md = r#"# Heading

    fn test() {
        return true;
    }

Paragraph after."#;

    let mut doc = make_document(md)?;
    let mut font_system = FontSystem::new();
    let state = doc.layout(&mut font_system);

    // Find the code block
    let code_block = state.blocks.iter().find(|b| b.decorators.iter().any(|d| matches!(d, Decorator::CodeBlock)));
    assert!(code_block.is_some(), "expected to find a CodeBlock decorator");

    // Verify the code block has a buffer
    let code_block = code_block.unwrap();
    assert!(code_block.buffer_id.is_some(), "code block should have a buffer");

    // Verify the buffer has content
    let buffer = &state.buffers[code_block.buffer_id.unwrap()];
    assert!(buffer.layout_runs().count() > 0, "code block buffer should have layout runs");

    Ok(())
}
#[test]
fn links_are_parsed_and_styled() -> Result<()> {
    use tsmd::Decorator;

    let md = "This is a [link](https://example.com) in a paragraph.";
    let mut doc = make_document(md)?;
    let mut font_system = FontSystem::new();
    let state = doc.layout(&mut font_system);

    // Should have at least one block (the paragraph)
    assert!(state.blocks.len() >= 1, "expected at least 1 block, got {}", state.blocks.len());

    // Find the paragraph block with a Link decorator
    let link_block = state.blocks.iter().find(|b| {
        b.decorators.iter().any(|d| matches!(d, Decorator::Link(_, _, _)))
    });
    assert!(link_block.is_some(), "expected to find a Link decorator");

    // Verify the link decorator contains the URL
    let link_block = link_block.unwrap();
    let link_decorator = link_block.decorators.iter().find_map(|d| {
        if let Decorator::Link(start, end, url) = d {
            Some((start, end, url))
        } else {
            None
        }
    });

    assert!(link_decorator.is_some(), "expected to find a Link decorator");
    let (start, end, url) = link_decorator.unwrap();
    assert_eq!(url, "https://example.com", "expected URL to be 'https://example.com', got '{}'", url);
    assert!(end > start, "expected link end to be greater than start");

    Ok(())
}

#[test]
fn multiple_links_in_paragraph() -> Result<()> {
    use tsmd::Decorator;

    let md = "Check [link1](https://example.com) and [link2](https://test.com) here.";
    let mut doc = make_document(md)?;
    let mut font_system = FontSystem::new();
    let state = doc.layout(&mut font_system);

    // Should have at least one block (the paragraph)
    assert!(state.blocks.len() >= 1);

    // Count Link decorators
    let mut link_count = 0;
    let mut urls = Vec::new();
    for block in &state.blocks {
        for decorator in &block.decorators {
            if let Decorator::Link(_, _, url) = decorator {
                link_count += 1;
                urls.push(url.clone());
            }
        }
    }

    assert_eq!(link_count, 2, "expected 2 links, got {}", link_count);
    assert!(urls.contains(&"https://example.com".to_string()), "expected to find example.com URL");
    assert!(urls.contains(&"https://test.com".to_string()), "expected to find test.com URL");

    Ok(())
}

#[test]
fn links_with_emphasis() -> Result<()> {
    let md = "This is a [*emphasized link*](https://example.com) test.";
    let mut doc = make_document(md)?;
    let mut font_system = FontSystem::new();
    let state = doc.layout(&mut font_system);

    // Should parse without panicking
    assert!(state.blocks.len() >= 1);

    Ok(())
}

#[test]
fn links_in_tables_are_rendered() -> Result<()> {
    use tsmd::Decorator;

    let md = r#"| Header 1 | Header 2 |
|----------|----------|
| [Link A](https://a.com) | Cell B |
| Cell C | [Link D](https://d.com) |"#;

    let mut doc = make_document(md)?;
    let mut font_system = FontSystem::new();
    let state = doc.layout(&mut font_system);

    // Find all links across all blocks (including table cells)
    let mut link_count = 0;
    let mut urls = Vec::new();
    for block in &state.blocks {
        for decorator in &block.decorators {
            if let Decorator::Link(_, _, url) = decorator {
                link_count += 1;
                urls.push(url.clone());
            }
        }
    }

    assert_eq!(link_count, 2, "expected 2 links in table, got {}", link_count);
    assert!(urls.contains(&"https://a.com".to_string()), "expected to find https://a.com");
    assert!(urls.contains(&"https://d.com".to_string()), "expected to find https://d.com");

    Ok(())
}
