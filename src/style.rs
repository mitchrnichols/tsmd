//! Text style management.

use parley::{FontStack, FontStyle, FontWeight, LineHeight, TextStyle};

use crate::Brush;

/// A stack of text styles for nested formatting.
pub struct StyleStack<'a> {
    stack: Vec<TextStyle<'a, Brush>>,
}

impl<'a> StyleStack<'a> {
    pub fn new() -> Self {
        Self {
            stack: vec![TextStyle::default()],
        }
    }

    pub fn with_base_style(
        font_stack: FontStack<'a>,
        font_size: f32,
        line_height: f32,
        text_color: Option<peniko::Color>,
    ) -> Self {
        let mut base = TextStyle::default();
        base.font_stack = font_stack;
        base.font_size = font_size;
        base.font_weight = FontWeight::NORMAL;
        base.line_height = LineHeight::FontSizeRelative(line_height / font_size);
        if let Some(color) = text_color {
            base.brush = Brush(color);
        }
        Self { stack: vec![base] }
    }

    pub fn current(&self) -> &TextStyle<'a, Brush> {
        self.stack
            .last()
            .expect("style stack should never be empty")
    }

    pub fn current_mut(&mut self) -> &mut TextStyle<'a, Brush> {
        self.stack
            .last_mut()
            .expect("style stack should never be empty")
    }

    pub fn push(&mut self) -> &mut TextStyle<'a, Brush> {
        let current = self.current().clone();
        self.stack.push(current);
        self.stack.last_mut().unwrap()
    }

    pub fn push_heading(&mut self, level: u32) -> &mut TextStyle<'a, Brush> {
        let style = self.push();
        style.font_size = match level {
            1 => 32.0,
            2 => 28.0,
            3 => 24.0,
            4 => 20.0,
            5 => 18.0,
            _ => 16.0,
        };

        style.font_weight = FontWeight::SEMI_BOLD;
        style.line_height = LineHeight::FontSizeRelative(1.3);
        style
    }

    pub fn push_bold(&mut self) -> &mut TextStyle<'a, Brush> {
        let style = self.push();
        style.font_weight = FontWeight::BOLD;
        style
    }

    pub fn push_italic(&mut self) -> &mut TextStyle<'a, Brush> {
        let style = self.push();
        style.font_style = FontStyle::Italic;
        style
    }

    pub fn push_link(&mut self) -> &mut TextStyle<'a, Brush> {
        let style = self.push();
        style.brush = Brush(peniko::Color::from_rgba8(0, 102, 204, 255));
        style
    }

    pub fn push_with_color(&mut self, color: peniko::Color) -> &mut TextStyle<'a, Brush> {
        let style = self.push();
        style.brush = Brush(color);
        style
    }

    pub fn pop(&mut self) -> TextStyle<'a, Brush> {
        if self.stack.len() <= 1 {
            panic!("cannot pop the base style from the stack");
        }

        self.stack.pop().unwrap()
    }

    pub fn try_pop(&mut self) -> Option<TextStyle<'a, Brush>> {
        if self.stack.len() <= 1 {
            None
        } else {
            self.stack.pop()
        }
    }
}

impl Default for StyleStack<'_> {
    fn default() -> Self {
        Self::new()
    }
}
