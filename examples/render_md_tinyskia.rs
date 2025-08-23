use anyhow::Result;
use ropey::Rope;
use std::{num::NonZeroU32, rc::Rc, slice};

use tiny_skia::{Paint, PixmapMut, Rect, Transform};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    window::Window,
};

use cosmic_text::{Attrs, Buffer, Color, FontSystem, SwashCache};
use tsmd::DocumentState;

const PADDING: i32 = 12;
const LINE_SPACING: f32 = 8.0;

fn buffer_height(buf: &mut Buffer, fs: &mut FontSystem) -> f32 {
    let default_lh = buf.metrics().line_height;
    let mut total = 0.0;
    let line_count = buf.lines.len();
    for i in 0..line_count {
        if let Some(lines) = buf.line_layout(fs, i) {
            for ll in lines {
                total += ll.line_height_opt.unwrap_or(default_lh);
            }
        }
    }
    total
}

struct App {
    window: Option<Rc<Window>>,
    context: Option<softbuffer::Context<Rc<Window>>>,
    surface: Option<softbuffer::Surface<Rc<Window>, Rc<Window>>>,

    doc_state: DocumentState,
    plain: Buffer,

    bg_color: tiny_skia::Color,
    md_color: Color,
    plain_color: Color,
}

impl App {
    fn new(md: &str) -> Result<Self> {
        let mut doc_state = DocumentState::new(Rope::from_str(md))?;
        let _ = doc_state.layout();

        let mut plain = Buffer::new(&mut doc_state.font_system, doc_state.base_metrics);
        let plain_attrs = Attrs::new();
        plain.set_text(
            &mut doc_state.font_system,
            "PLAIN TEST: If you can read this, rendering is working.",
            &plain_attrs,
            cosmic_text::Shaping::Advanced,
        );

        Ok(Self {
            window: None,
            context: None,
            surface: None,
            doc_state,
            plain,
            bg_color: tiny_skia::Color::from_rgba8(0x22, 0x22, 0x22, 0xFF),
            md_color: Color::rgb(0xFF, 0xFF, 0xFF),
            plain_color: Color::rgb(0x80, 0xFF, 0x80),
        })
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, elwt: &ActiveEventLoop) {
        if self.window.is_none() {
            let attrs = Window::default_attributes()
                .with_title("tsmd markdown + plain-text demo")
                .with_inner_size(LogicalSize::new(900.0, 700.0));
            let window = Rc::new(elwt.create_window(attrs).expect("create window"));

            let context = softbuffer::Context::new(window.clone()).expect("softbuffer context");
            let surface = softbuffer::Surface::new(&context, window.clone()).expect("surface");

            self.context = Some(context);
            self.surface = Some(surface);
            self.window = Some(window);
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn window_event(
        &mut self,
        elwt: &ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: WindowEvent,
    ) {
        let Some(window) = &self.window else {
            return;
        };
        if window.id() != window_id {
            return;
        }

        match event {
            WindowEvent::CloseRequested => elwt.exit(),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                window.request_redraw();
            }
            WindowEvent::RedrawRequested => {
                let Some(surface) = &mut self.surface else {
                    return;
                };
                let size = window.inner_size();
                let (width, height) = (size.width.max(1), size.height.max(1));

                surface
                    .resize(
                        NonZeroU32::new(width).unwrap(),
                        NonZeroU32::new(height).unwrap(),
                    )
                    .expect("surface resize");

                let mut sbuf = surface.buffer_mut().expect("surface buffer");
                let bytes = unsafe {
                    slice::from_raw_parts_mut(sbuf.as_mut_ptr() as *mut u8, sbuf.len() * 4)
                };
                let mut pixmap = PixmapMut::from_bytes(bytes, width, height).unwrap();
                pixmap.fill(self.bg_color);

                let layout_width = width.saturating_sub((PADDING as u32) * 2) as f32;
                let origin_x: i32 = PADDING;
                let mut origin_y: f32 = PADDING as f32;

                let mut paint = Paint {
                    anti_alias: false,
                    ..Default::default()
                };

                // ⬇️ Do NOT capture origin_x/origin_y; take them as parameters instead.
                let mut draw_rect =
                    |base_x: i32, base_y: f32, x: i32, y: i32, w: u32, h: u32, color: Color| {
                        paint.set_color_rgba8(color.b(), color.g(), color.r(), color.a());
                        if let Some(r) = Rect::from_xywh(
                            (base_x + x) as f32,
                            (base_y as i32 + y) as f32,
                            w as f32,
                            h as f32,
                        ) {
                            pixmap.fill_rect(r, &paint, Transform::identity(), None);
                        }
                    };

                // ---------- 2) Draw MARKDOWN blocks ----------
                let mut cache = SwashCache::new();
                let mut layout = self.doc_state.layout();
                for blk in &mut layout.blocks {
                    if let Some(buffer_id) = blk.buffer_id {
                        let mut buf = &mut layout.buffers[buffer_id];
                        let org_x = blk.indent_level as i32 * 5i32;
                        buf.set_size(&mut self.doc_state.font_system, Some(layout_width), None);
                        buf.draw(
                            &mut self.doc_state.font_system,
                            &mut cache,
                            self.plain_color,
                            |x, y, w, h, c| draw_rect(org_x, origin_y, x, y, w, h, c),
                        );
                        origin_y +=
                            buffer_height(&mut buf, &mut self.doc_state.font_system) + LINE_SPACING;
                    }
                }

                // ---------- 1) Draw PLAIN TEXT ----------
                self.plain
                    .set_size(&mut self.doc_state.font_system, Some(layout_width), None);
                self.plain.draw(
                    &mut self.doc_state.font_system,
                    &mut cache,
                    self.md_color,
                    |x, y, w, h, c| draw_rect(origin_x, origin_y, x, y, w, h, c),
                );
                sbuf.present().expect("present");
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, elwt: &ActiveEventLoop) {
        if let Some(w) = &self.window {
            elwt.set_control_flow(ControlFlow::Wait);
            w.request_redraw();
        }
    }
}

fn main() -> Result<()> {
    env_logger::init();

    let md = r#"# Heading One
Some *italic* text and a regular paragraph that should wrap when the window is narrow.
## Heading Two
Another paragraph.
- First item
- Second item with *emphasis*
"#;

    let mut app = App::new(md)?;
    let event_loop = EventLoop::new()?;
    event_loop.run_app(&mut app)?;
    Ok(())
}
