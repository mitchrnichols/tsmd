# tsmd Development Plan

This document outlines the roadmap to bring tsmd to production-ready quality.

## Current State Assessment

**Overall Production Readiness: 2/5**

| Category | Rating | Notes |
|----------|--------|-------|
| Markdown feature completeness | 2/5 | Block basics + tables; missing code/links/images/strong |
| Error handling | 1/5 | 27 panic points; no error recovery |
| API design | 2/5 | Exposes internals; hardcoded configuration |
| Documentation | 1/5 | Zero doc comments; no README |
| Test coverage | 3/5 | 8 tests; good structural coverage |
| Performance | 3/5 | No benchmarks; some inefficiencies |
| Configuration | 1/5 | Everything hardcoded |
| Rendering | 3/5 | Good backend abstraction |

### Currently Implemented

**Block Elements:**
- Headings (H1-H6) with size scaling
- Paragraphs
- Block quotes with visual bar
- Unordered lists (bullet points)
- Ordered lists (numbered)
- Pipe tables (GFM) with dynamic column widths

**Inline Elements:**
- Emphasis (*italic*)
- Strong emphasis (**bold**)

### Critical Gaps

- Inline code (`code`)
- Code blocks (fenced and indented)
- Links and images
- Horizontal rules
- Strikethrough, task lists (GFM)

---

## Phase 1: Stability & Error Handling

**Goal:** Eliminate panics and establish robust error handling

**Duration:** 1 week

### Tasks

- [ ] Create `DocumentError` enum with variants:
  - `ParseError` - tree-sitter parse failures
  - `InvalidRange` - byte range out of bounds
  - `LayoutError` - layout tree inconsistencies
  - `FontError` - font system issues

- [ ] Replace panic points with proper error propagation:
  | Location | Current | Fix |
  |----------|---------|-----|
  | `lib.rs:124` | `expect("failed to configure block parser")` | Return `Result` |
  | `lib.rs:139` | `.unwrap()` on parse | Return `ParseError` |
  | `lib.rs:165,181` | `.unwrap()` on byte slice | Validate ranges first |
  | `lib.rs:391` | `panic!("buffer id already set")` | Return `LayoutError` |
  | `lib.rs:531,534,537` | `expect("current block is none")` | Handle gracefully |

- [ ] Add input validation:
  - UTF-8 validation on source text
  - Bounds checking for all byte range operations
  - Tree-sitter cursor state validation

- [ ] Add lint configuration:
  ```rust
  #![deny(clippy::unwrap_used)]
  #![deny(clippy::expect_used)]
  ```

### Deliverables

- All public APIs return `Result<T, DocumentError>`
- Zero panic paths in normal operation
- Graceful handling of malformed markdown

---

## Phase 2: Core Markdown Features

**Goal:** Complete CommonMark compliance for essential features

**Duration:** 2-3 weeks

### Tasks

#### Strong Emphasis (Critical)
- [ ] Handle `strong` node in `layout_inline_node()`
- [ ] Apply `Weight::BOLD` attribute
- [ ] Support both `**text**` and `__text__` syntax

#### Inline Code (Critical)
- [ ] Handle `code_span` node
- [ ] Apply monospace font family
- [ ] Add subtle background color option

#### Fenced Code Blocks (Critical)
- [ ] Handle `fenced_code_block` node in layout phase
- [ ] Create new `Decorator::CodeBlock { language: Option<String> }`
- [ ] Extract language identifier from info string
- [ ] Render with background fill and padding
- [ ] Add `DrawCmd::FillRect` for background

#### Indented Code Blocks (High)
- [ ] Handle `indented_code_block` node
- [ ] Render same as fenced blocks (no language)

#### Links (Critical)
- [ ] Handle `link` node in inline parser
- [ ] Extract URL and title attributes
- [ ] Apply link color (configurable)
- [ ] Add underline decoration option
- [ ] Store URL in accessible structure for hit testing (future)

#### Images (High)
- [ ] Handle `image` node
- [ ] Add `DrawCmd::Image { x, y, width, height, url, alt }` variant
- [ ] Backend responsible for loading/rendering image data

#### Horizontal Rules (Medium)
- [ ] Handle `thematic_break` node
- [ ] Emit `DrawCmd::Line` spanning content width
- [ ] Add vertical spacing above/below

#### Hard Line Breaks (Medium)
- [ ] Handle `hard_line_break` node (two trailing spaces)
- [ ] Force line break in cosmic-text buffer

#### Strikethrough - GFM (Medium)
- [ ] Handle `strikethrough` node
- [ ] Add strikethrough style to cosmic-text attrs
- [ ] Or emit `DrawCmd::Line` through text center

#### Task Lists - GFM (Low)
- [ ] Handle `task_list_marker` node
- [ ] Add `Decorator::TaskItem { checked: bool }`
- [ ] Render checkbox before list item content

### Deliverables

- All CommonMark block and inline elements supported
- GFM extensions: tables, strikethrough, task lists
- New `DrawCmd` variants for rectangles and images

---

## Phase 3: API Design & Configuration

**Goal:** Clean, ergonomic API with customization support

**Duration:** 1-2 weeks

### Tasks

#### Configuration System
- [ ] Create `MarkdownConfig` struct:
  ```rust
  pub struct MarkdownConfig {
      pub theme: Theme,
      pub base_font_size: f32,
      pub line_height_ratio: f32,
      pub heading_sizes: [f32; 6],
      pub code_font_family: String,
      pub tab_width: usize,
  }
  ```

- [ ] Create `Theme` struct:
  ```rust
  pub struct Theme {
      pub text_color: Color,
      pub heading_color: Color,
      pub link_color: Color,
      pub code_color: Color,
      pub code_background: Color,
      pub blockquote_bar_color: Color,
      pub table_border_color: Color,
      pub bullet_color: Color,
  }

  impl Theme {
      pub fn light() -> Self { /* ... */ }
      pub fn dark() -> Self { /* ... */ }
  }
  ```

#### Builder Pattern
- [ ] Implement `DocumentStateBuilder`:
  ```rust
  let doc = DocumentState::builder()
      .config(MarkdownConfig::default())
      .theme(Theme::dark())
      .base_font_size(16.0)
      .build("# Hello")?;
  ```

#### Encapsulation
- [ ] Make internal fields private:
  - `source` → private, add `source()` accessor
  - `blk_tree`, `inl_trees` → private (internal implementation detail)
  - `parser`, `blk_lang`, `inl_lang` → private

- [ ] Add safe accessor methods:
  ```rust
  impl DocumentState {
      pub fn source(&self) -> &Rope { &self.source }
      pub fn update_source(&mut self, new_source: Rope) -> Result<()>;
  }
  ```

#### Convenience APIs
- [ ] Add `DocumentState::from_str(s: &str)` constructor
- [ ] Add `LayoutState::bounds() -> (f32, f32)` for document dimensions
- [ ] Add `LayoutState::block_at(y: f32) -> Option<&BlockLayout>` for scrolling

### Deliverables

- Builder pattern API with sensible defaults
- Theme support (light/dark modes)
- All configuration options documented
- No public mutable access to internal state

---

## Phase 4: Documentation

**Goal:** Comprehensive documentation for users and contributors

**Duration:** 1 week

### Tasks

#### Crate Documentation
- [ ] Add crate-level docs at top of `lib.rs`:
  ```rust
  //! # tsmd - Tree-sitter Markdown Renderer
  //!
  //! A Rust library for parsing and rendering Markdown using tree-sitter
  //! for parsing and cosmic-text for text layout.
  //!
  //! ## Quick Start
  //! ```rust
  //! use tsmd::DocumentState;
  //! // ...example code...
  //! ```
  ```

#### API Documentation
- [ ] Document all public types with `///` comments:
  - `DocumentState` - main entry point, lifecycle
  - `LayoutState` - output structure, how to render
  - `DrawCmd` - each variant's purpose and fields
  - `Decorator` - each variant explained
  - `BlockLayout` - tree structure explanation
  - `GlyphRun`, `Glyph` - font rendering details

- [ ] Add doc tests for key methods:
  - `DocumentState::new()`
  - `DocumentState::layout()`
  - `LayoutState::draw()`

#### Project Documentation
- [ ] Create `README.md`:
  - Project description and goals
  - Feature list
  - Installation instructions
  - Quick start example
  - Comparison with alternatives
  - License information

- [ ] Create `CHANGELOG.md`:
  - Follow Keep a Changelog format
  - Document all releases

- [ ] Create `CONTRIBUTING.md`:
  - Development setup instructions
  - Code style guidelines
  - PR process
  - Testing requirements

#### Examples
- [ ] Ensure both examples have inline comments
- [ ] Add example showing custom configuration
- [ ] Add example loading markdown from file

### Deliverables

- 100% of public API documented
- README with quick start guide
- All doc tests passing
- CHANGELOG started

---

## Phase 5: Testing & Quality

**Goal:** Comprehensive test coverage and CI pipeline

**Duration:** 2 weeks

### Tasks

#### Unit Tests
- [ ] Test each block node type:
  - Headings (all levels, edge cases)
  - Paragraphs (empty, whitespace-only)
  - Lists (nested, mixed ordered/unordered)
  - Block quotes (nested, with other elements)
  - Code blocks (with/without language, empty)
  - Tables (varying column counts, empty cells)

- [ ] Test each inline node type:
  - Emphasis (nested, adjacent)
  - Strong (nested with emphasis)
  - Code spans (with backticks inside)
  - Links (with special characters in URL)
  - Images (alt text variations)

#### Edge Case Tests
- [ ] Empty document
- [ ] Document with only whitespace
- [ ] Deeply nested structures (10+ levels)
- [ ] Very long lines (10K+ characters)
- [ ] Large tables (100+ columns, 1000+ rows)
- [ ] Mixed nested formatting (`***bold italic***`)
- [ ] Unclosed formatting (`*unclosed`)
- [ ] Invalid UTF-8 handling

#### CommonMark Compliance
- [ ] Set up CommonMark spec test runner
- [ ] Track compliance percentage
- [ ] Document known deviations

#### Property-Based Testing
- [ ] Add `proptest` dependency
- [ ] Generate random valid markdown, verify no panics
- [ ] Generate random byte sequences, verify graceful failure

#### Fuzz Testing
- [ ] Set up `cargo-fuzz` or `afl`
- [ ] Fuzz `DocumentState::new()` with arbitrary input
- [ ] Fuzz layout with valid parse trees

#### CI Pipeline
- [ ] Create `.github/workflows/ci.yml`:
  ```yaml
  - cargo fmt --check
  - cargo clippy -- -D warnings
  - cargo test
  - cargo doc --no-deps
  ```
- [ ] Add code coverage with `cargo-tarpaulin`
- [ ] Set up PR checks requiring CI pass

### Deliverables

- 80%+ code coverage
- All edge cases tested
- CI pipeline blocking broken PRs
- Fuzz testing configured

---

## Phase 6: Performance

**Goal:** Efficient rendering for large documents

**Duration:** 1-2 weeks

### Tasks

#### Benchmarking
- [ ] Add `criterion` benchmarks:
  ```rust
  // benches/layout.rs
  fn bench_layout_small(c: &mut Criterion) { /* 1KB doc */ }
  fn bench_layout_medium(c: &mut Criterion) { /* 10KB doc */ }
  fn bench_layout_large(c: &mut Criterion) { /* 100KB doc */ }
  fn bench_layout_huge(c: &mut Criterion) { /* 1MB doc */ }
  ```

- [ ] Benchmark specific operations:
  - Parse time
  - Layout time
  - Draw callback iteration time

#### Optimizations
- [ ] Eliminate `attr_stack.clone()` in layout loop:
  - Use `Cow<'_, Attrs>` or reference counting
  - Or maintain stack indices instead of cloning

- [ ] Index inline trees by byte range:
  ```rust
  // Current: O(n) linear search
  fn inline_trees_in_range(&self, range: &Range) -> Vec<&Tree>

  // Improved: O(log n) with interval tree or sorted vec + binary search
  ```

- [ ] Add layout caching:
  ```rust
  pub struct DocumentState {
      cached_layout: Option<LayoutState>,
      layout_valid: bool,
  }
  ```

- [ ] Profile memory allocations:
  - Use `dhat` or similar profiler
  - Reduce temporary allocations in hot paths

#### Performance Targets
| Document Size | Target Layout Time |
|---------------|-------------------|
| 1KB | < 1ms |
| 10KB | < 5ms |
| 100KB | < 50ms |
| 1MB | < 500ms |

### Deliverables

- Benchmark suite with historical tracking
- Meet performance targets
- No unnecessary allocations in hot paths

---

## Phase 7: Advanced Features

**Goal:** Feature parity with mature markdown renderers

**Duration:** 4+ weeks (ongoing)

### Tasks

#### Syntax Highlighting
- [ ] Integrate `tree-sitter-highlight` or similar
- [ ] Support common languages (Rust, Python, JS, etc.)
- [ ] Configurable highlight themes

#### Interactive Features
- [ ] Hit testing API:
  ```rust
  impl LayoutState {
      pub fn element_at(&self, x: f32, y: f32) -> Option<HitResult>;
  }

  pub enum HitResult {
      Text { block_id: usize, char_index: usize },
      Link { url: String, block_id: usize },
      Image { url: String, block_id: usize },
  }
  ```

- [ ] Text selection support:
  ```rust
  pub struct Selection {
      start: (usize, usize), // (block_id, char_index)
      end: (usize, usize),
  }

  impl LayoutState {
      pub fn selection_rects(&self, sel: &Selection) -> Vec<Rect>;
  }
  ```

#### Viewport Rendering
- [ ] Add viewport-aware drawing:
  ```rust
  impl LayoutState {
      pub fn draw_viewport<F>(&self, viewport: Rect, f: &mut F)
      where F: FnMut(DrawCmd);
  }
  ```

- [ ] Skip blocks outside viewport
- [ ] Support infinite scrolling use case

#### Export Formats
- [ ] Plain text extraction
- [ ] HTML output
- [ ] Structured data (headings, links, etc.)

### Deliverables

- Syntax highlighting for 10+ languages
- Click-to-follow links possible
- Text selection rendering
- Efficient viewport culling

---

## Phase 8: Release Preparation

**Goal:** Ready for crates.io publication

**Duration:** 1 week

### Tasks

- [ ] Choose version number (0.1.0 for initial release)
- [ ] Update `Cargo.toml`:
  ```toml
  [package]
  name = "tsmd"
  version = "0.1.0"
  edition = "2024"
  description = "Tree-sitter based Markdown parser and renderer"
  license = "MIT OR Apache-2.0"
  repository = "https://github.com/..."
  documentation = "https://docs.rs/tsmd"
  keywords = ["markdown", "tree-sitter", "rendering", "text"]
  categories = ["parsing", "rendering", "text-processing"]
  ```

- [ ] Add license files:
  - `LICENSE-MIT`
  - `LICENSE-APACHE`

- [ ] Verify `cargo publish --dry-run` succeeds

- [ ] Create GitHub release with:
  - Release notes
  - Example binaries (optional)

- [ ] Verify docs.rs builds correctly

### Deliverables

- Published to crates.io
- Documentation live on docs.rs
- GitHub release created

---

## Timeline Summary

| Phase | Duration | Cumulative |
|-------|----------|------------|
| 1. Stability | 1 week | 1 week |
| 2. Core Features | 2-3 weeks | 4 weeks |
| 3. API Design | 1-2 weeks | 6 weeks |
| 4. Documentation | 1 week | 7 weeks |
| 5. Testing | 2 weeks | 9 weeks |
| 6. Performance | 1-2 weeks | 11 weeks |
| 7. Advanced | 4+ weeks | 15+ weeks |
| 8. Release | 1 week | 16+ weeks |

**Minimum Viable Release (Phases 1-5):** ~9 weeks
**Full Featured Release (Phases 1-8):** ~16 weeks

---

## Success Criteria

### MVP Release (v0.1.0)
- [ ] Zero panic paths in normal operation
- [ ] CommonMark block elements complete
- [ ] Strong emphasis, inline code, code blocks working
- [ ] Links parsed and styled
- [ ] Configuration API with themes
- [ ] 80%+ test coverage
- [ ] Full API documentation

### Production Release (v1.0.0)
- [ ] 95%+ CommonMark compliance
- [ ] Syntax highlighting
- [ ] Hit testing for interactivity
- [ ] Performance targets met
- [ ] Extensive real-world testing
- [ ] Stable API (no breaking changes expected)
