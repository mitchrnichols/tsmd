use crate::{Brush, Painter, Rect};

use log::debug;
use parley::layout::PositionedLayoutItem;
use peniko::Color;
use vello::kurbo::Stroke;
use vello::kurbo::{Affine, Circle as KCircle, Line as KLine, Rect as KRect};
use vello::peniko::Fill;
use vello::{Glyph as VelloGlyph, Scene};

#[inline]
fn to_krect(r: Rect) -> KRect {
    KRect::new(
        r.x as f64,
        r.y as f64,
        (r.x + r.width) as f64,
        (r.y + r.height) as f64,
    )
}

#[inline]
fn translate(x: f32, y: f32) -> Affine {
    Affine::translate((x as f64, y as f64))
}

/// Implement your `Painter` trait directly for a Vello `Scene`.
///
/// Usage:
/// ```ignore
/// let mut scene = vello::Scene::new();
/// // scene.reset(); // do this each frame if you reuse the scene
/// layout_state.paint(&mut scene, viewport);
/// ```
impl Painter for Scene {
    fn push_clip(&mut self, rect: Rect) {
        let clip = to_krect(rect);
        self.push_clip_layer(Affine::IDENTITY, &clip);
    }

    fn pop_clip(&mut self) {
        self.pop_layer();
    }

    fn fill_rect(&mut self, rect: Rect, color: Color) {
        let shape = to_krect(rect);
        self.fill(Fill::NonZero, Affine::IDENTITY, color, None, &shape);
    }

    fn stroke_line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, w: f32, color: Color) {
        // Vello/peniko Stroke width is f64.
        // Avoid 0-width strokes (they can be treated inconsistently across pipelines).
        let width = (w.max(0.001)) as f64;
        let stroke = Stroke::new(width);

        let line = KLine::new((x0 as f64, y0 as f64), (x1 as f64, y1 as f64));
        self.stroke(&stroke, Affine::IDENTITY, color, None, &line);
    }

    fn fill_circle(&mut self, x: f32, y: f32, r: f32, color: Color) {
        let circle = KCircle::new((x as f64, y as f64), r.max(0.0) as f64);
        self.fill(Fill::NonZero, Affine::IDENTITY, color, None, &circle);
    }

    fn draw_text(&mut self, layout: &parley::Layout<Brush>, x: f32, y: f32) {
        debug!("PAINT draw_text: {} lines", layout.lines().count());
        for (line_idx, line) in layout.lines().enumerate() {
            let items: Vec<_> = line.items().collect();
            debug!("PAINT   line {}: {} items", line_idx, items.len());
            for (item_idx, positioned) in items.into_iter().enumerate() {
                match positioned {
                    PositionedLayoutItem::GlyphRun(glyph_run) => {
                        let run = glyph_run.run();
                        let style = glyph_run.style();
                        let color = style.brush.0;
                        let text_range = run.text_range();
                        let normalized_coords = run.normalized_coords();
                        let synthesis = run.synthesis();

                        // Get font info
                        let font = run.font();
                        let font_data = font.data.as_ref();
                        let font_index = font.index;

                        // In Parley, these are already positioned within the layout:
                        let origin_x = x + glyph_run.offset();
                        let origin_y = y + glyph_run.baseline();
                        let glyph_count = glyph_run.glyphs().count();

                        debug!(
                            "PAINT     item {}: GlyphRun text_range={:?}, font_size={:.1}, normalized_coords={:?}, synthesis=(embolden={}, skew={:?}), font_index={}, font_data_len={}, offset={:.1}, glyph_count={}",
                            item_idx,
                            text_range,
                            run.font_size(),
                            normalized_coords,
                            synthesis.embolden(),
                            synthesis.skew().map(|s| s.to_degrees()),
                            font_index,
                            font_data.len(),
                            glyph_run.offset(),
                            glyph_count,
                        );

                        // IMPORTANT: accumulate advances to produce absolute glyph positions.
                        let mut pen_x = 0.0f32;
                        let glyphs = glyph_run.glyphs().map(|g| {
                            let gx = pen_x + g.x;
                            pen_x += g.advance;

                            VelloGlyph {
                                id: g.id,
                                x: gx,
                                // Parley's glyph y is "up" in the swash example; Vello is y-down.
                                y: -g.y,
                            }
                        });

                        self.draw_glyphs(run.font())
                            .font_size(run.font_size())
                            .normalized_coords(run.normalized_coords())
                            .brush(color)
                            .transform(translate(origin_x, origin_y))
                            .draw(Fill::NonZero, glyphs);
                    }
                    PositionedLayoutItem::InlineBox(_inline) => {
                        debug!("PAINT     item {}: InlineBox", item_idx);
                    }
                }
            }
        }
    }
}
