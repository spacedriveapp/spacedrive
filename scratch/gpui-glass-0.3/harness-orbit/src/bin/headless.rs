use gpui::*;
use gpui_platform_apple::metal_renderer::{InstanceBufferPool, MetalRenderer};
use std::sync::Arc;
use std::time::Instant;

fn sp(v: f32) -> ScaledPixels { ScaledPixels(v) }
fn quad(x: f32, y: f32, w: f32, h: f32, bg: Hsla, r: f32, marker: Option<Hsla>) -> Quad {
    let b = Bounds { origin: point(sp(x), sp(y)), size: Size { width: sp(w), height: sp(h) } };
    Quad {
        order: 0, border_style: BorderStyle::Solid, bounds: b,
        content_mask: ContentMask { bounds: Bounds { origin: point(sp(0.), sp(0.)), size: Size { width: sp(4000.), height: sp(4000.) } } },
        background: bg.into(),
        border_color: marker.unwrap_or_default(),
        corner_radii: Corners { top_left: sp(r), top_right: sp(r), bottom_left: sp(r), bottom_right: sp(r) },
        border_widths: Edges::default(),
    }
}
fn c(r: f32, g: f32, b: f32, a: f32) -> Hsla { Rgba { r, g, b, a }.into() }

// Scene: colourful opaque backdrop (stripes + checker), n glass panels, one opaque
// red square painted AFTER the first glass (depth-leak probe) overlapping it.
fn build(n_glass: usize, w: f32, h: f32, blur: bool) -> Scene {
    let mut s = Scene::default();
    s.insert_primitive(quad(0., 0., w, h, c(0.1, 0.2, 0.6, 1.), 0., None));
    let mut i = 0;
    let mut y = 0.;
    while y < h { let mut x = 0.; while x < w {
        let on = (i % 2) == 0; i += 1;
        if on { s.insert_primitive(quad(x, y, 40., 40., c(0.9, 0.7, 0.1, 1.), 0., None)); }
        x += 40.; } y += 40.; i += 1; }
    let cols = (n_glass as f32).sqrt().ceil() as usize;
    let cw = w / cols as f32; let ch = h / cols as f32;
    for g in 0..n_glass {
        let (gx, gy) = ((g % cols) as f32 * cw + 20., (g / cols) as f32 * ch + 20.);
        let m = if blur { Some(backdrop_blur_marker(24.)) } else { None };
        s.insert_primitive(quad(gx, gy, cw - 40., ch - 40., c(1., 1., 1., 0.12), 24., m));
        if g == 0 {
            // opaque probe painted after glass, overlapping its blur sample region
            s.insert_primitive(quad(gx + 60., gy + 60., 80., 80., c(1., 0., 0., 1.), 0., None));
        }
    }
    s.finish();
    s
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(String::as_str).unwrap_or("shot");
    let (w, h) = (1600i32, 1000i32); // device pixels
    let pool = Arc::new(parking_lot::Mutex::new(InstanceBufferPool::default()));
    let mut r = MetalRenderer::new_headless(pool).unwrap();
    let sz = size(DevicePixels(w), DevicePixels(h));
    if mode == "shot" {
        let out = args.get(2).cloned().unwrap_or("/tmp/sdor/shot.png".into());
        let n: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(4);
        let blur = args.get(4).map(|s| s != "noblur").unwrap_or(true);
        let img = r.render_scene_to_image(&build(n, w as f32, h as f32, blur), sz).unwrap();
        img.save(&out).unwrap();
        for (x, y) in [(100u32, 100u32), (30, 30), (400, 300), (790, 30), (70, 70), (900, 100)] {
            let p = img.get_pixel(x, y);
            println!("px({x},{y}) = {:?}", p.0);
        }
        // blur metric: mean abs horizontal gradient inside first glass panel (excl. probe)
        let mut g = 0u64; let mut cnt = 0u64;
        for y in 200..440u32 { for x in 200..700u32 { let a = img.get_pixel(x, y).0; let b = img.get_pixel(x + 1, y).0;
            g += (a[0] as i32 - b[0] as i32).unsigned_abs() as u64; cnt += 1; } }
        println!("glass grad(mean abs dR) = {:.3}", g as f64 / cnt as f64);
        println!("wrote {out}");
    } else {
        for &n in &[1usize, 4, 16, 64] {
            for blur in [false, true] {
                let sc = build(n, w as f32, h as f32, blur);
                for _ in 0..5 { r.render_scene_to_image(&sc, sz).unwrap(); }
                let mut t = vec![];
                for _ in 0..60 { let a = Instant::now(); r.render_scene_to_image(&sc, sz).unwrap(); t.push(a.elapsed().as_secs_f64()*1e3); }
                t.sort_by(|a, b| a.partial_cmp(b).unwrap());
                println!("n={n:2} blur={blur:5} p50={:.2}ms p95={:.2}ms", t[30], t[56]);
            }
        }
    }
}
