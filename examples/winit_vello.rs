use anyhow::{Context, Result};
use ropey::Rope;
use std::sync::Arc;

use vello::util::{RenderContext, RenderSurface};
use vello::wgpu;
use vello::{Renderer, Scene};

use winit::{
    application::ApplicationHandler,
    dpi::{PhysicalSize, Size},
    event::{MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    window::{Window, WindowAttributes, WindowId},
};

// IMPORTANT: your Painter impl for vello::Scene lives in this crate module.
// No direct imports required beyond bringing the trait into scope.
use tsmd::{Brush, DocumentState, LayoutState, Painter, Rect};

const MARGIN: f32 = 24.0;

struct OffsetPainter<'a> {
    inner: &'a mut Scene,
    dx: f32,
    dy: f32,
}

impl<'a> Painter for OffsetPainter<'a> {
    fn push_clip(&mut self, mut rect: Rect) {
        rect.x += self.dx;
        rect.y += self.dy;
        self.inner.push_clip(rect);
    }

    fn pop_clip(&mut self) {
        self.inner.pop_clip();
    }

    fn fill_rect(&mut self, mut rect: Rect, color: peniko::Color) {
        rect.x += self.dx;
        rect.y += self.dy;
        self.inner.fill_rect(rect, color);
    }

    fn stroke_line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, w: f32, color: peniko::Color) {
        self.inner.stroke_line(
            x0 + self.dx,
            y0 + self.dy,
            x1 + self.dx,
            y1 + self.dy,
            w,
            color,
        );
    }

    fn fill_circle(&mut self, x: f32, y: f32, r: f32, color: peniko::Color) {
        self.inner.fill_circle(x + self.dx, y + self.dy, r, color);
    }

    fn draw_text(&mut self, layout: &parley::Layout<Brush>, x: f32, y: f32) {
        self.inner.draw_text(layout, x + self.dx, y + self.dy);
    }
}

struct App {
    // Window / ids
    window: Option<Arc<Window>>,
    window_id: Option<WindowId>,

    // Vello/WGPU
    render_cx: Option<RenderContext>,
    surface: Option<RenderSurface<'static>>,
    renderer: Option<Renderer>,
    scene: Scene,

    // Text / document
    fcx: parley::FontContext,
    lcx: parley::LayoutContext<Brush>,
    doc: DocumentState,
    layout: Option<LayoutState>,

    // UI state
    scroll_y: f32,
}

impl App {
    fn new() -> Result<Self> {
        let markdown = r#"
# tsmd demo

This is a paragraph with **bold**, *italic*, `inline code`, and a [link](https://example.com).

> Block quote: “All models are wrong, but some are useful.”

## Lists

- Bullet item one
- Bullet item two

1. Numbered item one
2. Numbered item two

## Code block

```rust
fn main() {
    println!("hello from tsmd");
}
```
## Table

| Name           | Type         | Notes        |
|----------------|--------------|--------------|
| Parley         | Text layout| Glyph runs |
| Vello          | Renderer   | GPU scene    |
|tree-sitter-md| Parser       | Markdown AST|
"#;
        let source = Rope::from_str(markdown);
        let doc = DocumentState::new(source)?;

        Ok(Self {
            window: None,
            window_id: None,

            render_cx: None,
            surface: None,
            renderer: None,
            scene: Scene::new(),

            fcx: parley::FontContext::new(),
            lcx: parley::LayoutContext::<Brush>::new(),
            doc,
            layout: None,

            scroll_y: 0.0,
        })
    }

    fn ensure_layout(&mut self) {
        let Some(win) = &self.window else {
            return;
        };
        let size = win.inner_size();
        let content_w = (size.width as f32 - 2.0 * MARGIN).max(0.0);

        // Recompute layout for the new width.
        self.layout = Some(self.doc.layout(
            &mut self.fcx,
            &mut self.lcx,
            content_w,
            win.scale_factor() as f32,
        ));
        self.clamp_scroll();
    }

    fn clamp_scroll(&mut self) {
        let Some(win) = &self.window else {
            return;
        };
        let Some(layout) = &self.layout else {
            return;
        };

        let size = win.inner_size();
        let viewport_h = (size.height as f32 - 2.0 * MARGIN).max(0.0);
        let max_scroll = (layout.height - viewport_h).max(0.0);

        if self.scroll_y < 0.0 {
            self.scroll_y = 0.0;
        } else if self.scroll_y > max_scroll {
            self.scroll_y = max_scroll;
        }
    }

    fn resize_surface(&mut self, new_size: PhysicalSize<u32>) {
        let Some(render_cx) = &self.render_cx else {
            return;
        };
        let Some(surface) = &mut self.surface else {
            return;
        };

        let w = new_size.width.max(1);
        let h = new_size.height.max(1);
        render_cx.resize_surface(surface, w, h);

        self.ensure_layout();
    }

    fn render(&mut self) -> Result<()> {
        let (Some(render_cx), Some(surface), Some(renderer), Some(win), Some(layout)) = (
            self.render_cx.as_ref(),
            self.surface.as_mut(),
            self.renderer.as_mut(),
            self.window.as_ref(),
            self.layout.as_ref(),
        ) else {
            return Ok(());
        };

        let dev_handle = &render_cx.devices[surface.dev_id];
        let device = &dev_handle.device;
        let queue = &dev_handle.queue;

        let size = win.inner_size();
        let width = size.width.max(1);
        let height = size.height.max(1);

        // Acquire swapchain frame
        let surface_tex = match surface.surface.get_current_texture() {
            Ok(t) => t,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                // Recreate config; next redraw should succeed.
                self.resize_surface(size);
                return Ok(());
            }
            Err(wgpu::SurfaceError::Timeout) => {
                // Try again next frame.
                return Ok(());
            }
            Err(e) => return Err(e).context("get_current_texture failed"),
        };

        let surface_view = surface_tex
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        // Reset and build the scene
        self.scene.reset();

        // Background
        self.scene.fill_rect(
            Rect {
                x: 0.0,
                y: 0.0,
                width: width as f32,
                height: height as f32,
            },
            peniko::Color::from_rgb8(255, 255, 255),
        );

        // Document viewport in *document coordinates*
        let content_w = (width as f32 - 2.0 * MARGIN).max(0.0);
        let viewport_h = (height as f32 - 2.0 * MARGIN).max(0.0);
        let viewport = Rect {
            x: 0.0,
            y: self.scroll_y,
            width: content_w,
            height: viewport_h,
        };

        // Draw doc with an offset so doc (0,0) starts at (MARGIN, MARGIN),
        // and scrolling moves content upward.
        let mut painter = OffsetPainter {
            inner: &mut self.scene,
            dx: MARGIN,
            dy: MARGIN - self.scroll_y,
        };
        layout.paint(&mut painter, viewport);

        // Render scene -> intermediate texture
        renderer
            .render_to_texture(
                device,
                queue,
                &self.scene,
                &surface.target_view,
                &vello::RenderParams {
                    base_color: peniko::Color::from_rgb8(255, 255, 255),
                    width,
                    height,
                    antialiasing_method: vello::AaConfig::Msaa8,
                },
            )
            .context("vello render_to_texture failed")?;

        // Blit to swapchain
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("tsmd encoder"),
        });

        surface
            .blitter
            .copy(device, &mut encoder, &surface.target_view, &surface_view);

        queue.submit(Some(encoder.finish()));
        surface_tex.present();

        Ok(())
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        // Create window
        let attrs = WindowAttributes::default()
            .with_title("tsmd demo (winit + vello)")
            .with_inner_size(Size::Physical(PhysicalSize::new(980, 720)));
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                log::error!("failed to create window: {e}");
                event_loop.exit();
                return;
            }
        };

        let id = window.id();

        // Create render context + surface + renderer
        let mut render_cx = RenderContext::new();
        let size = window.inner_size();
        let w = size.width.max(1);
        let h = size.height.max(1);

        let target: wgpu::SurfaceTarget<'static> = window.clone().into();
        let surface = match pollster::block_on(render_cx.create_surface(
            target,
            w,
            h,
            wgpu::PresentMode::AutoVsync,
        )) {
            Ok(s) => s,
            Err(e) => {
                log::error!("failed to create vello surface: {e:?}");
                event_loop.exit();
                return;
            }
        };

        let dev_handle = &render_cx.devices[surface.dev_id];
        let renderer = match Renderer::new(&dev_handle.device, Default::default()) {
            Ok(r) => r,
            Err(e) => {
                log::error!("failed to create vello renderer: {e:?}");
                event_loop.exit();
                return;
            }
        };

        self.window_id = Some(id);
        self.window = Some(window);
        self.render_cx = Some(render_cx);
        self.surface = Some(surface);
        self.renderer = Some(renderer);

        self.ensure_layout();

        // Kick the first frame.
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self.window_id != Some(id) {
            return;
        }

        match event {
            WindowEvent::CloseRequested => {
                event_loop.exit();
            }

            WindowEvent::Resized(size) => {
                self.resize_surface(size);
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }

            WindowEvent::MouseWheel { delta, .. } => {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y * 40.0,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32,
                };

                // Typical UX: wheel-down scrolls content down => increases scroll_y.
                self.scroll_y = (self.scroll_y + dy).max(0.0);
                self.clamp_scroll();

                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }

            WindowEvent::RedrawRequested => {
                if let Err(e) = self.render() {
                    log::error!("render error: {e:#}");
                }
            }

            _ => {}
        }
    }
}
fn main() -> Result<()> {
    env_logger::init();
    let event_loop = EventLoop::new().context("failed to create EventLoop")?;
    let mut app = App::new()?;
    event_loop.run_app(&mut app)?;
    Ok(())
}
