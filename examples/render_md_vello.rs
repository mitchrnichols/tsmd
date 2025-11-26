use anyhow::Result;
use ropey::Rope;
use std::collections::HashMap;
use std::sync::Arc;

use cosmic_text::Color as TextColor;
use cosmic_text::{FontSystem, fontdb};
use vello::kurbo::{BezPath, Circle, Point, Shape as _};
use vello::peniko::{Blob, Color, Font};
use vello_cpu::Glyph;
use vello_cpu::Pixmap;
use vello_cpu::RenderContext;
use vello_cpu::RenderMode;

fn to_peniko(c: TextColor) -> Color {
    Color::from_rgba8(c.r(), c.g(), c.b(), c.a())
}

// use your crate types
use tsmd::{DocumentState, DrawCmd};

fn main() -> Result<()> {
    env_logger::init();
    // 1) Host app owns a single FontSystem (externally managed fonts)
    //    You can swap to new_with_locale_and_db(...) if you prefer.
    let mut fs = FontSystem::new();

    // 2) Build the markdown document and produce a layout with the host FontSystem
    let src = Rope::from("# Hello\n\nTesting the renderer\n\n>Dis is *Vello*\n\n- Point 1.");
    let mut doc = DocumentState::new(src)?;
    // Assume you refactored: `layout(&mut FontSystem)` (no internal FS in DocumentState)
    let layout = doc.layout(&mut fs);

    // 3) Create a Vello CPU render target
    let (width, height) = (800u16, 240u16);
    let mut rc = RenderContext::new(width, height);
    rc.reset();

    // 4) Cache to resolve fontdb::ID -> vello::Font once
    let mut font_cache: HashMap<fontdb::ID, Font> = HashMap::new();

    // Clear ONCE, before drawing any runs.
    rc.set_paint(Color::from_rgba8(255, 255, 255, 255));
    rc.fill_rect(&vello::kurbo::Rect {
        x0: 0.0,
        y0: 0.0,
        x1: width as f64,
        y1: height as f64,
    });

    let mut draw_fn = |cmd: DrawCmd| {
        match &cmd {
            DrawCmd::GlyphRun(gr) => {
                // Resolve the face bytes from the single, external FontSystem
                let font = font_cache.entry(gr.id).or_insert_with(|| {
                    let (bytes, idx) = fs
                        .db()
                        .with_face_data(gr.id, |data, idx| (data.to_vec(), idx))
                        .expect("font id not found in FontSystem DB");
                    Font::new(Blob::new(Arc::new(bytes)), idx as u32)
                });

                // For debugging: force opaque black so it’s visible against white.
                // Replace with gr.color.* if you know your colors are correct/opaque.
                rc.set_paint(Color::from_rgba8(0, 0, 0, 255));

                rc.glyph_run(font)
                    .font_size(gr.size)
                    .fill_glyphs(gr.glyphs.iter().map(|g| Glyph {
                        id: g.id as u32,
                        x: g.x + (width as f32) / 2.0,
                        y: g.y + (height as f32) / 2.0,
                    }));
            }
            DrawCmd::FillCircle { x, y, r, color } => {
                let circle = Circle::new(
                    Point::new(
                        (*x + (width as f32) / 2.0) as f64,
                        (*y + (height as f32) / 2.0) as f64,
                    ),
                    *r as f64,
                );
                let path = circle.to_path(0.1);
                rc.set_paint(to_peniko(*color));
                rc.fill_path(&path);
            }

            DrawCmd::Line {
                x_start,
                y_start,
                x_end,
                y_end,
                width: stroke_w,
                color,
            } => {
                // Translate to the same centered coordinate system used above
                let ox = (width as f32) / 2.0;
                let oy = (height as f32) / 2.0;

                let xs = *x_start + ox;
                let ys = *y_start + oy;
                let xe = *x_end + ox;
                let ye = *y_end + oy;

                let dx = xe - xs;
                let dy = ye - ys;
                let len = (dx * dx + dy * dy).sqrt();
                let nx = -dy / len; // unit normal x
                let ny = dx / len; // unit normal y
                let hw = *stroke_w / 2.0; // half width

                let p0 = (xs + nx * hw, ys + ny * hw);
                let p1 = (xe + nx * hw, ye + ny * hw);
                let p2 = (xe - nx * hw, ye - ny * hw);
                let p3 = (xs - nx * hw, ys - ny * hw);

                let mut path = BezPath::new();
                path.move_to((p0.0 as f64, p0.1 as f64));
                path.line_to((p1.0 as f64, p1.1 as f64));
                path.line_to((p2.0 as f64, p2.1 as f64));
                path.line_to((p3.0 as f64, p3.1 as f64));
                path.close_path();

                rc.set_paint(to_peniko(*color));
                rc.fill_path(&path);
            }
        }
    };

    // 5) Draw via YOUR callback API (closure is FnMut because it mutates rc & font_cache)
    layout.draw(&mut draw_fn);

    // 6) Save the result
    let mut pixmap = Pixmap::new(width, height);
    rc.render_to_pixmap(&mut pixmap, RenderMode::default());
    image::save_buffer(
        "out.png",
        pixmap.data_as_u8_slice(),
        width.into(),
        height.into(),
        image::ExtendedColorType::Rgba8,
    )?;
    println!("Wrote out.png");
    Ok(())
}
