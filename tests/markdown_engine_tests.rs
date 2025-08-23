use anyhow::Result;
use ropey::Rope;

use tsmd::MarkdownEngine; // adjust the path

fn make_engine(md: &str) -> Result<MarkdownEngine> {
    let rope = Rope::from_str(md);
    MarkdownEngine::new(rope)
}

#[test]
fn parses_heading_and_paragraph_without_panic() -> Result<()> {
    let md = "# Title\n\nSome *emphasis* text.";
    let mut eng = make_engine(md)?;
    let state = eng.layout_blocks();

    // Expect at least two inline blocks: one for the heading inline, one for the paragraph inline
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

    let mut eng = make_engine(md)?;
    let state = eng.layout_blocks();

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

    let mut eng = make_engine(md)?;
    let state = eng.layout_blocks();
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

    let mut eng = make_engine(md)?;
    let state = eng.layout_blocks();

    // heading + three paragraphs = at least 4 inline nodes in typical grammars
    assert!(state.blocks.len() >= 4);
    Ok(())
}

// Optional: only if Buffer::metrics() exists in your cosmic_text version
#[test]
fn heading_metrics_are_larger_than_paragraph_metrics() -> Result<()> {
    let md = "# Title\n\nPlain paragraph.";
    let mut eng = make_engine(md)?;
    let state = eng.layout_blocks();

    assert!(state.blocks.len() >= 2);
    let heading_metrics = state.blocks[0].metrics();
    let para_metrics = state.blocks[1].metrics();

    assert!(heading_metrics.font_size > para_metrics.font_size);
    assert!(heading_metrics.line_height > para_metrics.line_height);

    Ok(())
}
