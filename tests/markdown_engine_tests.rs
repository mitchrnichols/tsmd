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
    assert!(
        state.blocks.len() >= 2,
        "expected at least 2 blocks, got {}",
        state.blocks.len()
    );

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
#[ignore = "table layout not yet implemented - pipe_table_cell has no parent block"]
fn tables_and_inline_cells_do_not_break_inline_parsing() -> Result<()> {
    // Exercises the branch that treats `pipe_table_cell` like `inline`
    // NOTE: Currently panics because the library doesn't create BlockLayout nodes
    // for table structures (pipe_table, pipe_table_row), so curr_blk_id is None
    // when handling pipe_table_cell inline content.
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
    let heading_line_height = state.buffers[heading_buffer_id]
        .layout_runs()
        .next()
        .expect("heading should have layout runs")
        .line_height;

    let para_line_height = state.buffers[para_buffer_id]
        .layout_runs()
        .next()
        .expect("paragraph should have layout runs")
        .line_height;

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
            assert!(
                !run.text.contains(">"),
                "Buffer {} contains '>' character: {:?}",
                i,
                run.text
            );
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
        if let Some(Decorator::NumberedItem(buffer_id)) = &block.decorator {
            // Verify the buffer exists and has content
            assert!(*buffer_id < state.buffers.len(), "buffer_id out of bounds");
            let buffer = &state.buffers[*buffer_id];
            assert!(buffer.layout_runs().count() > 0, "marker buffer should have layout runs");
            numbered_decorators += 1;
        }
    }

    assert_eq!(numbered_decorators, 3, "expected 3 numbered item decorators, got {}", numbered_decorators);

    Ok(())
}
