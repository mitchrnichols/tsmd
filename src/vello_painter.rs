use crate::{Brush, Painter, Rect};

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
        for line in layout.lines() {
            for positioned in line.items() {
                match positioned {
                    PositionedLayoutItem::GlyphRun(glyph_run) => {
                        let run = glyph_run.run();
                        let color = glyph_run.style().brush.0;

                        // In Parley, these are already positioned within the layout:
                        let origin_x = x + glyph_run.offset();
                        let origin_y = y + glyph_run.baseline();

                        // IMPORTANT: accumulate advances to produce absolute glyph positions.
                        let mut pen_x = 0.0f32;
                        let glyphs = glyph_run.glyphs().map(|g| {
                            let gx = pen_x + g.x;
                            pen_x += g.advance;

                            VelloGlyph {
                                id: g.id,
                                x: gx,
                                // Parley’s glyph y is “up” in the swash example; Vello is y-down.
                                y: -g.y,
                            }
                        });

                        self.draw_glyphs(run.font())
                            .font_size(run.font_size())
                            .brush(color)
                            .transform(translate(origin_x, origin_y))
                            .draw(Fill::NonZero, glyphs);
                    }
                    PositionedLayoutItem::InlineBox(_inline) => {
                        // ignore for now
                    }
                }
            }
        }
    }
}
