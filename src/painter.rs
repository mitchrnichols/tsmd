//! Painter trait for rendering.

use peniko::Color;

use crate::{Brush, Rect};

/// Trait for rendering text and graphics.
pub trait Painter {
    fn push_clip(&mut self, rect: Rect);
    fn pop_clip(&mut self);
    fn fill_rect(&mut self, rect: Rect, color: Color);
    fn stroke_line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, w: f32, color: Color);
    fn fill_circle(&mut self, x: f32, y: f32, r: f32, color: Color);
    fn draw_text(&mut self, layout: &parley::Layout<Brush>, x: f32, y: f32);
}

/// Get the baseline of the first line in a layout.
pub fn first_baseline(layout: &parley::Layout<Brush>) -> Option<f32> {
    // Only return baseline if layout has actual content (non-zero height)
    if layout.height() <= 0.0 {
        return None;
    }
    layout.lines().next().map(|line| line.metrics().baseline)
}
