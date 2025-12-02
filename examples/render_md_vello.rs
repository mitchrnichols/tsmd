use anyhow::Result;
use ropey::Rope;
use std::collections::HashMap;
use std::sync::Arc;

use cosmic_text::Color as TextColor;
use cosmic_text::{FontSystem, fontdb};
use vello::kurbo::{Affine, Circle, Line, Stroke};
use vello::peniko::{Blob, Brush, Color, Fill, Font};
use vello::util::{RenderContext, RenderSurface};
use vello::wgpu;
use vello::{AaConfig, Glyph, Renderer, RendererOptions, Scene};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::Window;

use tsmd::{DocumentState, DrawCmd};

const PADDING: f32 = 12.0;

fn to_vello_color(c: TextColor) -> Color {
    Color::from_rgba8(c.r(), c.g(), c.b(), c.a())
}

#[derive(Debug)]
enum RenderState {
    Active { surface: Box<RenderSurface<'static>>, valid_surface: bool, window: Arc<Window> },
    Suspended(Option<Arc<Window>>),
}

struct App {
    context: RenderContext,
    renderers: Vec<Option<Renderer>>,
    state: RenderState,
    scene: Scene,
    scene_size: (u32, u32), // Track the size the scene was built for
    scale_factor: f64,

    font_system: FontSystem,
    font_cache: HashMap<fontdb::ID, Font>,
    doc_state: DocumentState,
}

impl App {
    fn new(md: &str) -> Result<Self> {
        let font_system = FontSystem::new();
        let doc_state = DocumentState::new(Rope::from_str(md))?;

        Ok(Self {
            context: RenderContext::new(),
            renderers: vec![],
            state: RenderState::Suspended(None),
            scene: Scene::new(),
            scene_size: (0, 0),
            scale_factor: 1.0,
            font_system,
            font_cache: HashMap::new(),
            doc_state,
        })
    }

    fn render_document(&mut self) {
        self.scene.reset();

        // Layout the document
        let layout = self.doc_state.layout(&mut self.font_system);

        // Origin offset for content positioning
        let ox = PADDING;
        let oy = PADDING;

        // Scale factor to account for HiDPI displays
        let scale = self.scale_factor as f32;

        // Process draw commands
        layout.draw(&mut |cmd: DrawCmd| {
            match &cmd {
                DrawCmd::GlyphRun(gr) => {
                    // Get or create the vello Font from cosmic-text's font ID
                    let font = self.font_cache.entry(gr.id).or_insert_with(|| {
                        let (bytes, idx) = self
                            .font_system
                            .db()
                            .with_face_data(gr.id, |data, idx| (data.to_vec(), idx))
                            .expect("font id not found in FontSystem DB");
                        Font::new(Blob::new(Arc::new(bytes)), idx as u32)
                    });

                    let color = to_vello_color(gr.color);
                    let brush = Brush::Solid(color);

                    // Convert cosmic-text glyphs to vello glyphs, scaling positions
                    let glyphs: Vec<Glyph> =
                        gr.glyphs.iter().map(|g| Glyph { id: g.id as u32, x: g.x * scale, y: g.y * scale }).collect();

                    self.scene
                        .draw_glyphs(font)
                        .font_size(gr.size * scale)
                        .transform(Affine::translate((ox as f64 * scale as f64, oy as f64 * scale as f64)))
                        .brush(&brush)
                        .draw(Fill::NonZero, glyphs.into_iter());
                }
                DrawCmd::FillCircle { x, y, r, color } => {
                    let circle = Circle::new(
                        ((*x + ox) as f64 * scale as f64, (*y + oy) as f64 * scale as f64),
                        *r as f64 * scale as f64,
                    );
                    let color = to_vello_color(*color);
                    self.scene.fill(Fill::NonZero, Affine::IDENTITY, color, None, &circle);
                }
                DrawCmd::Line { x_start, y_start, x_end, y_end, width: stroke_w, color } => {
                    let line = Line::new(
                        ((*x_start + ox) as f64 * scale as f64, (*y_start + oy) as f64 * scale as f64),
                        ((*x_end + ox) as f64 * scale as f64, (*y_end + oy) as f64 * scale as f64),
                    );
                    let stroke = Stroke::new(*stroke_w as f64 * scale as f64);
                    let color = to_vello_color(*color);
                    self.scene.stroke(&stroke, Affine::IDENTITY, color, None, &line);
                }
                DrawCmd::FillRect { x, y, width, height, color } => {
                    use vello::kurbo::Rect;
                    let rect = Rect::new(
                        (*x + ox) as f64 * scale as f64,
                        (*y + oy) as f64 * scale as f64,
                        (*x + ox + *width) as f64 * scale as f64,
                        (*y + oy + *height) as f64 * scale as f64,
                    );
                    let color = to_vello_color(*color);
                    self.scene.fill(Fill::NonZero, Affine::IDENTITY, color, None, &rect);
                }
            }
        });
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let RenderState::Suspended(cached_window) = &mut self.state else {
            return;
        };

        let window = cached_window.take().unwrap_or_else(|| create_winit_window(event_loop));

        self.scale_factor = window.scale_factor();
        let size = window.inner_size();
        // Use Immediate to reduce resize flicker on macOS
        // See: https://github.com/gfx-rs/wgpu/issues/1168
        let surface_future =
            self.context.create_surface(window.clone(), size.width, size.height, wgpu::PresentMode::Immediate);
        let surface = pollster::block_on(surface_future).expect("Error creating surface");

        self.renderers.resize_with(self.context.devices.len(), || None);
        self.renderers[surface.dev_id].get_or_insert_with(|| create_vello_renderer(&self.context, &surface));

        self.state = RenderState::Active { surface: Box::new(surface), valid_surface: true, window };
    }

    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        if let RenderState::Active { window, .. } = &self.state {
            self.state = RenderState::Suspended(Some(window.clone()));
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, window_id: winit::window::WindowId, event: WindowEvent) {
        // Check if event is for our window
        let is_our_window = match &self.state {
            RenderState::Active { window, .. } => window.id() == window_id,
            _ => false,
        };
        if !is_our_window {
            return;
        }

        match event {
            WindowEvent::CloseRequested => event_loop.exit(),

            WindowEvent::Resized(size) => {
                if let RenderState::Active { surface, valid_surface, window } = &mut self.state {
                    self.scale_factor = window.scale_factor();
                    if size.width != 0 && size.height != 0 {
                        self.context.resize_surface(surface, size.width, size.height);
                        *valid_surface = true;
                        window.request_redraw();
                    } else {
                        *valid_surface = false;
                    }
                }
            }

            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.scale_factor = scale_factor;
                self.scene_size = (0, 0); // Force scene rebuild
                if let RenderState::Active { window, .. } = &self.state {
                    window.request_redraw();
                }
            }

            WindowEvent::RedrawRequested => {
                // First, get the current size (read-only borrow)
                let (width, height, valid, dev_id) = match &self.state {
                    RenderState::Active { surface, valid_surface, .. } => {
                        (surface.config.width, surface.config.height, *valid_surface, surface.dev_id)
                    }
                    _ => return,
                };

                if !valid {
                    return;
                }

                // Only rebuild the scene if the size changed
                if self.scene_size != (width, height) {
                    self.render_document();
                    self.scene_size = (width, height);
                }

                // Now borrow mutably for rendering
                let RenderState::Active { surface, .. } = &mut self.state else {
                    return;
                };

                let device_handle = &self.context.devices[dev_id];

                // Render to texture
                self.renderers[surface.dev_id]
                    .as_mut()
                    .unwrap()
                    .render_to_texture(
                        &device_handle.device,
                        &device_handle.queue,
                        &self.scene,
                        &surface.target_view,
                        &vello::RenderParams {
                            base_color: Color::from_rgba8(255, 255, 255, 255),
                            width,
                            height,
                            antialiasing_method: AaConfig::Msaa16,
                        },
                    )
                    .expect("failed to render to surface");

                // Copy to surface and present
                let surface_texture = surface.surface.get_current_texture().expect("failed to get surface texture");

                let mut encoder = device_handle
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("Surface Blit") });
                surface.blitter.copy(
                    &device_handle.device,
                    &mut encoder,
                    &surface.target_view,
                    &surface_texture.texture.create_view(&wgpu::TextureViewDescriptor::default()),
                );
                device_handle.queue.submit([encoder.finish()]);
                surface_texture.present();

                device_handle.device.poll(wgpu::Maintain::Poll);
            }
            _ => {}
        }
    }
}

fn create_winit_window(event_loop: &ActiveEventLoop) -> Arc<Window> {
    let attr = Window::default_attributes()
        .with_inner_size(LogicalSize::new(900, 700))
        .with_resizable(true)
        .with_title("tsmd markdown (Vello GPU)");
    Arc::new(event_loop.create_window(attr).unwrap())
}

fn create_vello_renderer(render_cx: &RenderContext, surface: &RenderSurface<'_>) -> Renderer {
    Renderer::new(&render_cx.devices[surface.dev_id].device, RendererOptions::default())
        .expect("Couldn't create renderer")
}

fn main() -> Result<()> {
    env_logger::init();

    let md = r#"# Heading One
Some *italic* text and a regular paragraph with `inline code` that should wrap when the window is narrow.

Visit [Rust's website](https://rust-lang.org) or check out the [documentation](https://doc.rust-lang.org).

## Code Examples

Here's a fenced code block:

```rust
fn main() {
    println!("Hello, world!");
    let x = 42;
}
```

And here's an indented code block:

    fn test() {
        return true;
    }

## Heading Two
Another paragraph with `code` and more text. Learn more at [GitHub](https://github.com).
- First item with a [link](https://example.com)
- Second item with *emphasis*
- Third item with **strong emphasis** and `code()`

> This is a blockquote with `code` and a [link](https://blockquote.com)
> with multiple lines

1. Numbered item with `variable = 42` and a [reference](https://docs.rs)
2. Another numbered item

| Header 1 | Header 2 | Header 3 |
|----------|----------|----------|
| Cell A   | `code`   | [Link](https://link.com) |
| Cell D   | Cell *E* | Cell F   |
"#;

    let mut app = App::new(md)?;
    let event_loop = EventLoop::new()?;
    event_loop.run_app(&mut app)?;
    Ok(())
}
