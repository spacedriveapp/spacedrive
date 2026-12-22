//! EXP-S2 spike: grid upload budget, atlas churn, CPU-byte release, minification.
//!
//! Headless: drives gpui-pre-apple 0.3.9's real `MetalAtlas` (through the same
//! `get_or_insert_with` call `Window::paint_image` makes) and its real polychrome
//! sprite pipeline (linear/linear, no mips) via `MetalHeadlessRenderer`.
//! No window is opened (the worker session had no GUI session).
//!
//! Usage: exp-s2-bench upload | churn <all4|two|only384> <secs> | cpumem | shimmer <outdir>

use gpui::{
    point, size, AtlasKey, AtlasTile, Bounds, ContentMask, Corners, DevicePixels, PlatformAtlas,
    PlatformHeadlessRenderer, PolychromeSprite, RenderImage, RenderImageParams, ScaledPixels,
    Scene,
};
use gpui_apple::metal_renderer::MetalHeadlessRenderer;
use image::{Frame, RgbaImage};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

struct Counting;
static HEAP: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 {
        HEAP.fetch_add(l.size(), std::sync::atomic::Ordering::Relaxed);
        std::alloc::System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: std::alloc::Layout) {
        HEAP.fetch_sub(l.size(), std::sync::atomic::Ordering::Relaxed);
        std::alloc::System.dealloc(p, l)
    }
}
#[global_allocator]
static A: Counting = Counting;
fn heap_mb() -> f64 {
    HEAP.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1048576.0
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn pool_bytes(side: u32, seed: u64) -> Vec<u8> {
    let mut r = Rng(seed | 1);
    (0..side * side * 4).map(|_| r.next() as u8).collect()
}

fn make_image(w: u32, h: u32, bytes: Vec<u8>) -> Arc<RenderImage> {
    Arc::new(RenderImage::new(vec![Frame::new(
        RgbaImage::from_raw(w, h, bytes).unwrap(),
    )]))
}

fn key(img: &RenderImage) -> AtlasKey {
    AtlasKey::Image(RenderImageParams { image_id: img.id, frame_index: 0 })
}

/// Same call `Window::paint_image` makes on first paint of a `RenderImage`.
fn upload(atlas: &dyn PlatformAtlas, img: &RenderImage) -> AtlasTile {
    atlas
        .get_or_insert_with(key(img), &mut || {
            Ok(Some((img.size(0), Cow::Borrowed(img.as_bytes(0).unwrap()))))
        })
        .unwrap()
        .unwrap()
}

extern "C" {
    fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
}

fn rss_mb() -> f64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse::<f64>().unwrap_or(0.0) / 1024.0
}

struct Stats(Vec<f64>);
impl Stats {
    fn pct(&mut self, p: f64) -> f64 {
        if self.0.is_empty() {
            return 0.0;
        }
        self.0.sort_by(|a, b| a.partial_cmp(b).unwrap());
        self.0[((self.0.len() - 1) as f64 * p).round() as usize]
    }
    fn mean(&self) -> f64 {
        self.0.iter().sum::<f64>() / self.0.len().max(1) as f64
    }
    fn line(&mut self) -> String {
        format!(
            "n={} mean={:.4} p50={:.4} p95={:.4} p99={:.4} max={:.4}",
            self.0.len(),
            self.mean(),
            self.pct(0.5),
            self.pct(0.95),
            self.pct(0.99),
            self.pct(1.0)
        )
    }
}

const PAGE_BYTES: f64 = 1024.0 * 1024.0 * 4.0;

// ---------------------------------------------------------------- upload

fn cmd_upload() {
    let mut r = MetalHeadlessRenderer::new();
    let atlas = r.sprite_atlas();
    for &s in &[64u32, 128, 256, 384] {
        let pool = pool_bytes(s, 7 + s as u64);
        let tile_kb = (s * s * 4) as f64 / 1024.0;
        println!("== tier {s}x{s} ({tile_kb:.0} KB/tile, {} tiles/page ideal)", (1024 / s) * (1024 / s));
        for rep in 0..3 {
            // cold: fresh atlas, includes Metal page creation
            let mut keep = Vec::new();
            let mut st = Stats(vec![]);
            let mut pages = HashSet::new();
            let mut page_new = Stats(vec![]);
            for _ in 0..200 {
                let img = make_image(s, s, pool.clone());
                let t = Instant::now();
                let tile = upload(&*atlas, &img);
                let ms = t.elapsed().as_secs_f64() * 1e3;
                if pages.insert(tile.texture_id.index) {
                    page_new.0.push(ms);
                } else {
                    st.0.push(ms);
                }
                keep.push((img, tile));
            }
            println!(
                "rep{rep} cold (page exists) ms/tile: {}\nrep{rep} cold (creates 1024^2 page) ms: {}",
                st.line(),
                page_new.line()
            );
            // warm steady state: ring of 200 live tiles; replace 24 per iteration
            let mut ring: VecDeque<(Arc<RenderImage>, AtlasTile)> = keep.into();
            let mut per_tile = Stats(vec![]);
            let mut per_batch = Stats(vec![]);
            for _ in 0..300 {
                for _ in 0..24 {
                    let (img, _) = ring.pop_front().unwrap();
                    atlas.remove(&key(&img));
                }
                let imgs: Vec<_> = (0..24).map(|_| make_image(s, s, pool.clone())).collect();
                let bt = Instant::now();
                for img in imgs {
                    let t = Instant::now();
                    let tile = upload(&*atlas, &img);
                    per_tile.0.push(t.elapsed().as_secs_f64() * 1e3);
                    ring.push_back((img, tile));
                }
                per_batch.0.push(bt.elapsed().as_secs_f64() * 1e3);
            }
            let mean = per_tile.mean();
            let p95 = per_tile.pct(0.95);
            println!("rep{rep} warm ms/tile: {}", per_tile.line());
            println!("rep{rep} warm ms/24-tile batch: {}", per_batch.line());
            println!(
                "rep{rep} tiles per 2 ms: by mean {:.1}, by p95 {:.1}",
                2.0 / mean,
                2.0 / p95
            );
            // draw cost with the 200 live tiles as sprites, minus empty scene
            if rep == 0 {
                let (w, h) = (1600u32, 1300u32);
                let mut empty = Scene::default();
                empty.finish();
                let mut full = Scene::default();
                let mask = ContentMask {
                    bounds: Bounds { origin: point(ScaledPixels(0.), ScaledPixels(0.)), size: size(ScaledPixels(w as f32), ScaledPixels(h as f32)) },
                };
                for (i, (_, tile)) in ring.iter().enumerate() {
                    let (cx, cy) = ((i % 16) as f32 * 100.0, (i / 16) as f32 * 100.0);
                    full.insert_primitive(PolychromeSprite {
                        order: 0,
                        pad: 0,
                        grayscale: false.into(),
                        opacity: 1.0,
                        bounds: Bounds { origin: point(ScaledPixels(cx), ScaledPixels(cy)), size: size(ScaledPixels(96.), ScaledPixels(96.)) },
                        content_mask: mask.clone(),
                        corner_radii: Corners::default(),
                        tile: *tile,
                    });
                }
                full.finish();
                let sz = size(DevicePixels(w as i32), DevicePixels(h as i32));
                let mut time = |sc: &Scene| {
                    let mut v = Stats(vec![]);
                    for _ in 0..30 {
                        let t = Instant::now();
                        r.render_scene_to_image(sc, sz).unwrap();
                        v.0.push(t.elapsed().as_secs_f64() * 1e3);
                    }
                    v.pct(0.5)
                };
                let e = time(&empty);
                let f = time(&full);
                println!("draw+readback 200 sprites @tier{s}: {f:.3} ms vs empty {e:.3} ms (delta {:.3})", f - e);
            }
            for (img, _) in ring {
                atlas.remove(&key(&img));
            }
        }
    }
}

// ----------------------------------------------------------------- churn

fn cmd_churn(cfg: &str, secs: u64) {
    let tiers: Vec<u32> = match cfg {
        "all4" => vec![64, 128, 256, 384],
        "two" => vec![128, 256],
        "only384" => vec![384],
        _ => panic!("cfg"),
    };
    let r = MetalHeadlessRenderer::new();
    let atlas = r.sprite_atlas();
    let pools: HashMap<u32, Vec<u8>> = tiers.iter().map(|&s| (s, pool_bytes(s, s as u64 + 3))).collect();
    let budget_bytes: f64 = 256.0 * 1024.0 * 1024.0;
    let mut rng = Rng(0x9E3779B97F4A7C15);
    // live tiles in LRU order (front = oldest)
    let mut lru: VecDeque<(Arc<RenderImage>, AtlasTile, u32)> = VecDeque::new();
    let mut live_bytes = 0.0f64;
    let mut pages: HashMap<u32, (u32, f64)> = HashMap::new(); // page -> (tiles, bytes)
    let mut max_pages = 0usize;
    let mut created_pages = 0u64;
    let mut seen_pages: HashSet<u32> = HashSet::new();
    let start = Instant::now();
    let mut win = Stats(vec![]);
    let mut next_sample = Duration::from_secs(10);
    let frame = Duration::from_micros(16_667);
    let mut deadline = Instant::now();
    println!("# cfg={cfg} tiers={tiers:?} budget=256MB secs={secs}");
    println!("t_s pages ideal_pages util% sparse_pages(<25%) maxpage_idx tiles live_MB upload_mean_ms upload_p99_ms rss_MB page_creates");
    let mut frame_no: u64 = 0;
    while start.elapsed() < Duration::from_secs(secs) {
        frame_no += 1;
        let t_s = start.elapsed().as_secs();
        // zoom phase: 90 s each, preferring one tier
        let phase = ((t_s / 90) as usize) % tiers.len();
        // scroll model: 2 s fling (24 new tiles/frame), 3 s idle (0..2/frame)
        let flinging = (frame_no / 60) % 5 < 2;
        let n_new = if flinging { 24 } else { rng.below(3) as usize };
        for _ in 0..n_new {
            let s = if rng.unit() < 0.7 { tiers[phase] } else { tiers[rng.below(tiers.len() as u64) as usize] };
            let img = make_image(s, s, pools[&s].clone());
            let t = Instant::now();
            let tile = upload(&*atlas, &img);
            win.0.push(t.elapsed().as_secs_f64() * 1e3);
            let b = (s * s * 4) as f64;
            let e = pages.entry(tile.texture_id.index).or_insert((0, 0.0));
            e.0 += 1;
            e.1 += b;
            if seen_pages.insert(tile.texture_id.index) || e.0 == 1 {
                created_pages += 1;
            }
            live_bytes += b;
            lru.push_back((img, tile, s));
            // re-touch ~15%: move a random live tile to the back
            if rng.unit() < 0.15 && lru.len() > 10 {
                let i = rng.below(lru.len() as u64 - 1) as usize;
                let x = lru.remove(i).unwrap();
                lru.push_back(x);
            }
            while live_bytes > budget_bytes {
                let (img, tile, s) = lru.pop_front().unwrap();
                atlas.remove(&key(&img));
                let b = (s * s * 4) as f64;
                live_bytes -= b;
                let e = pages.get_mut(&tile.texture_id.index).unwrap();
                e.0 -= 1;
                e.1 -= b;
                if e.0 == 0 {
                    pages.remove(&tile.texture_id.index);
                }
            }
        }
        max_pages = max_pages.max(pages.len());
        if start.elapsed() >= next_sample {
            next_sample += Duration::from_secs(10);
            let np = pages.len();
            let util = if np > 0 { live_bytes / (np as f64 * PAGE_BYTES) * 100.0 } else { 0.0 };
            let sparse = pages.values().filter(|p| p.1 < PAGE_BYTES * 0.25).count();
            let maxidx = pages.keys().max().copied().unwrap_or(0);
            println!(
                "{} {} {} {:.1} {} {} {} {:.1} {:.4} {:.4} {:.0} {}",
                start.elapsed().as_secs(),
                np,
                (live_bytes / PAGE_BYTES).ceil() as usize,
                util,
                sparse,
                maxidx,
                lru.len(),
                live_bytes / 1048576.0,
                win.mean(),
                win.pct(0.99),
                rss_mb(),
                created_pages
            );
            win.0.clear();
        }
        deadline += frame;
        let now = Instant::now();
        if deadline > now {
            std::thread::sleep(deadline - now);
        }
    }
    println!("# done frames={frame_no} max_pages={max_pages} page_creates={created_pages}");
}

// ----------------------------------------------------------------- cpumem

fn cmd_cpumem() {
    let r = MetalHeadlessRenderer::new();
    let atlas = r.sprite_atlas();
    let s = 256u32;
    let n = 1000;
    let pool = pool_bytes(s, 99);
    let base = rss_mb();
    let hbase = heap_mb();
    println!("baseline rss {base:.0} MB; {n} tiles of {s}^2 = {:.0} MB", (n as f64) * (s * s * 4) as f64 / 1048576.0);
    // A: stock: Arc<RenderImage> retained for later paints / drop_image
    let mut held = Vec::new();
    for _ in 0..n {
        let img = make_image(s, s, pool.clone());
        upload(&*atlas, &img);
        held.push(img);
    }
    let a = rss_mb();
    println!("A stock (RenderImage retained after upload): rss {a:.0} MB (+{:.0}); live heap +{:.0} MB", a - base, heap_mb() - hbase);
    // B: what a fork patch gives: only (id, frame_count) kept, bytes freed after upload.
    let tokens: Vec<AtlasKey> = held.iter().map(|i| key(i)).collect();
    drop(held);
    unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
    let b = rss_mb();
    println!("B bytes freed after upload (key kept only): rss {b:.0} MB; live heap +{:.0} MB (RSS stays: shared-storage atlas pages are counted in RSS)", heap_mb() - hbase);
    // Prove atlas entries survive the RenderImage: re-lookup must hit without calling build.
    let mut built = 0;
    for k in &tokens {
        atlas.get_or_insert_with(k.clone(), &mut || { built += 1; Ok(None) }).unwrap().unwrap();
    }
    println!("re-lookup of {n} keys after bytes dropped: build callback called {built} times (0 = atlas hit, no CPU bytes needed)");
    for k in &tokens {
        atlas.remove(k);
    }
    let mut miss_panics = 0;
    let k = tokens[0].clone();
    let res = atlas.get_or_insert_with(k, &mut || Ok(None)).unwrap();
    if res.is_none() { miss_panics += 1; }
    println!("after remove, lookup w/o bytes returns None (stock paint_image would `.expect()` and panic): {miss_panics}");
}

// --------------------------------------------------------------- shimmer

fn gen_source(seed: f32) -> Vec<f32> {
    let n = 384usize;
    let mut v = vec![0f32; n * n];
    for y in 0..n {
        for x in 0..n {
            let (fx, fy) = (x as f32, y as f32);
            let base = 128.0 + 40.0 * (fx * 0.02 + seed).sin() * (fy * 0.017).cos();
            let h = {
                let mut k = (x as u64).wrapping_mul(73856093) ^ (y as u64).wrapping_mul(19349663) ^ 0x5bd1e995;
                k ^= k >> 15;
                k = k.wrapping_mul(0x2c1b3c6d);
                k ^= k >> 12;
                ((k & 0xff) as f32 / 255.0) - 0.5
            };
            let d = if x < 128 {
                if (x / 2 + y / 3) % 2 == 0 { 70.0 } else { -70.0 } // fine stripes, 2-3 px pitch
            } else if y < 192 {
                h * 120.0 // noise texture (foliage/grain)
            } else if ((x / 7) + (y / 7)) % 2 == 0 {
                60.0 // checker edges, text-like
            } else if (x + y) % 11 == 0 {
                -80.0
            } else {
                0.0
            };
            v[y * n + x] = (base + d).clamp(0.0, 255.0);
        }
    }
    v
}

fn resample(src: &[f32], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<f32> {
    // exact area-weighted box filter, separable
    let weights = |sn: usize, dn: usize| -> Vec<Vec<(usize, f32)>> {
        let ratio = sn as f32 / dn as f32;
        (0..dn)
            .map(|d| {
                let (a, b) = (d as f32 * ratio, (d + 1) as f32 * ratio);
                let mut w = vec![];
                for i in a.floor() as usize..(b.ceil() as usize).min(sn) {
                    let o = (b.min(i as f32 + 1.0) - a.max(i as f32)).max(0.0);
                    if o > 0.0 {
                        w.push((i, o / ratio));
                    }
                }
                w
            })
            .collect()
    };
    let (wx, wy) = (weights(sw, dw), weights(sh, dh));
    let mut tmp = vec![0f32; dw * sh];
    for y in 0..sh {
        for x in 0..dw {
            tmp[y * dw + x] = wx[x].iter().map(|&(i, w)| src[y * sw + i] * w).sum();
        }
    }
    let mut out = vec![0f32; dw * dh];
    for y in 0..dh {
        for x in 0..dw {
            out[y * dw + x] = wy[y].iter().map(|&(i, w)| tmp[i * dw + x] * w).sum();
        }
    }
    out
}

fn to_image(lum: &[f32], w: u32, h: u32) -> Arc<RenderImage> {
    let mut b = Vec::with_capacity(lum.len() * 4);
    for &l in lum {
        let c = l.round().clamp(0.0, 255.0) as u8;
        b.extend_from_slice(&[c, c, c, 255]);
    }
    make_image(w, h, b)
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Src384,
    Tier,
    Ideal,
}

struct Cell {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

fn gray(img: &RgbaImage, c: &Cell) -> Vec<f32> {
    let mut v = Vec::with_capacity(c.w * c.h);
    for y in 0..c.h {
        for x in 0..c.w {
            v.push(img.get_pixel((c.x + x) as u32, (c.y + y) as u32).0[0] as f32);
        }
    }
    v
}

fn cmd_shimmer(out: &str) {
    std::fs::create_dir_all(out).unwrap();
    let mut r = MetalHeadlessRenderer::new();
    let atlas = r.sprite_atlas();
    let src = gen_source(0.3);
    let tier_sizes = [64usize, 128, 256, 384];
    let tier_imgs: Vec<(usize, Arc<RenderImage>, Vec<f32>)> = tier_sizes
        .iter()
        .map(|&t| {
            let l = if t == 384 { src.clone() } else { resample(&src, 384, 384, t, t) };
            (t, to_image(&l, t as u32, t as u32), l)
        })
        .collect();
    let tiles: Vec<AtlasTile> = tier_imgs.iter().map(|(_, i, _)| upload(&*atlas, i)).collect();
    let mut ideal_cache: HashMap<(usize, usize), (Arc<RenderImage>, AtlasTile, Vec<f32>)> = HashMap::new();
    println!("scale cell_pt mode rmse_vs_ideal temporal_diff temporal_vs_ideal");
    let frames = 24;
    for &scale in &[2.0f32, 1.0] {
        for &cpt in &[64.0f32, 80.0, 96.0, 128.0] {
            let gap = 8.0f32;
            let (cols, rows) = (5usize, 5usize);
            let vw = ((gap + cols as f32 * (cpt + gap)) * scale) as u32;
            let vh = ((gap + 4.0 * (cpt + gap)) * scale) as u32;
            let mut results: Vec<(Mode, f64, f64)> = vec![];
            let mut shots: HashMap<u8, Vec<(Vec<f32>, usize, usize)>> = HashMap::new();
            for mode in [Mode::Src384, Mode::Tier, Mode::Ideal] {
                let mut errs = vec![];
                let mut tdiffs = vec![];
                let mut prev: Vec<Option<Vec<f32>>> = vec![None; cols * rows];
                let mut prevdim = vec![(0usize, 0usize); cols * rows];
                for f in 0..frames {
                    let off = f as f32 * 0.37;
                    let mut scene = Scene::default();
                    let mask = ContentMask {
                        bounds: Bounds { origin: point(ScaledPixels(0.), ScaledPixels(0.)), size: size(ScaledPixels(vw as f32), ScaledPixels(vh as f32)) },
                    };
                    let mut cells = vec![];
                    for row in 0..rows {
                        for col in 0..cols {
                            let xp = gap + col as f32 * (cpt + gap);
                            let yp = gap + row as f32 * (cpt + gap) - off;
                            // gpui snap_bounds: round each edge to a device pixel
                            let l = (xp * scale).round();
                            let t = (yp * scale).round();
                            let rr = ((xp + cpt) * scale).round().max(l);
                            let bb = ((yp + cpt) * scale).round().max(t);
                            let (dw, dh) = ((rr - l) as usize, (bb - t) as usize);
                            let tile = match mode {
                                Mode::Src384 => tiles[3],
                                Mode::Tier => {
                                    let need = dw.max(dh);
                                    let i = tier_sizes.iter().position(|&t| t >= need).unwrap_or(3);
                                    tiles[i]
                                }
                                Mode::Ideal => {
                                    let e = ideal_cache.entry((dw, dh)).or_insert_with(|| {
                                        let l = resample(&src, 384, 384, dw, dh);
                                        let im = to_image(&l, dw as u32, dh as u32);
                                        let t = upload(&*atlas, &im);
                                        (im, t, l)
                                    });
                                    e.1
                                }
                            };
                            scene.insert_primitive(PolychromeSprite {
                                order: 0,
                                pad: 0,
                                grayscale: false.into(),
                                opacity: 1.0,
                                bounds: Bounds::from_corners(point(ScaledPixels(l), ScaledPixels(t)), point(ScaledPixels(rr), ScaledPixels(bb))),
                                content_mask: mask.clone(),
                                corner_radii: Corners::default(),
                                tile,
                            });
                            cells.push(Cell { x: l as usize, y: t.max(0.0) as usize, w: dw, h: dh });
                            if t < 0.0 {
                                cells.last_mut().unwrap().h = 0;
                            }
                        }
                    }
                    scene.finish();
                    let img = r.render_scene_to_image(&scene, size(DevicePixels(vw as i32), DevicePixels(vh as i32))).unwrap();
                    if f == 0 && mode == Mode::Src384 && cpt == 64.0 && scale == 2.0 {
                        img.save(format!("{out}/viewport-src384-c64-s2-f0.png")).unwrap();
                    }
                    for (ci, c) in cells.iter().enumerate() {
                        let row = ci / cols;
                        if !(1..=2).contains(&row) || c.w == 0 || c.h == 0 || c.y + c.h > vh as usize || c.x + c.w > vw as usize {
                            continue;
                        }
                        let g = gray(&img, c);
                        let ideal = resample(&src, 384, 384, c.w, c.h);
                        let mse: f32 = g.iter().zip(&ideal).map(|(a, b)| (a - b) * (a - b)).sum::<f32>() / g.len() as f32;
                        errs.push(mse.sqrt() as f64);
                        if let Some(p) = &prev[ci] {
                            let (pw, ph) = prevdim[ci];
                            let (cw, ch) = (pw.min(c.w), ph.min(c.h));
                            let mut s = 0.0f64;
                            for y in 0..ch {
                                for x in 0..cw {
                                    s += (p[y * pw + x] - g[y * c.w + x]).abs() as f64;
                                }
                            }
                            tdiffs.push(s / (cw * ch) as f64);
                        }
                        if ci == cols + 1 && f < 4 && cpt == 64.0 && scale == 2.0 {
                            let k = match mode { Mode::Src384 => 0u8, Mode::Tier => 1, Mode::Ideal => 2 };
                            shots.entry(k).or_default().push((g.clone(), c.w, c.h));
                        }
                        prev[ci] = Some(g);
                        prevdim[ci] = (c.w, c.h);
                    }
                }
                let me = errs.iter().sum::<f64>() / errs.len() as f64;
                let mt = tdiffs.iter().sum::<f64>() / tdiffs.len() as f64;
                results.push((mode, me, mt));
            }
            let ti = results[2].2;
            for (m, e, t) in &results {
                println!(
                    "{scale} {cpt} {} {:.3} {:.3} {:.2}x",
                    match m { Mode::Src384 => "src384-linear-nomip", Mode::Tier => "cpu-tier", Mode::Ideal => "ideal-area" },
                    e, t, t / ti
                );
            }
            if cpt == 64.0 && scale == 2.0 {
                // composite: rows=modes, cols=frames 0..3, 4x nearest zoom
                let z = 4usize;
                let cw = 140 * z;
                let mut comp = RgbaImage::from_pixel((cw * 4 + 5 * 4) as u32, (cw * 3 + 4 * 4) as u32, image::Rgba([40, 40, 40, 255]));
                for m in 0..3u8 {
                    for (fi, (g, w, h)) in shots[&m].iter().enumerate() {
                        for y in 0..(*h * z).min(cw) {
                            for x in 0..(*w * z).min(cw) {
                                let v = g[(y / z) * w + x / z] as u8;
                                comp.put_pixel((4 + fi * (cw + 4) + x) as u32, (4 + m as usize * (cw + 4) + y) as u32, image::Rgba([v, v, v, 255]));
                            }
                        }
                    }
                }
                comp.save(format!("{out}/shimmer-c64-s2-rows-src384_tier_ideal-cols-frames0-3-zoom4.png")).unwrap();
            }
        }
    }
}

/// Zoom sweep: one cell, size changes every frame (pinch/zoom animation).
/// Shimmer = mean |frame_n - frame_n-1| after resampling both to 64x64, vs ideal.
fn cmd_zoom() {
    let mut r = MetalHeadlessRenderer::new();
    let atlas = r.sprite_atlas();
    let src = gen_source(0.3);
    let tier_sizes = [64usize, 128, 256, 384];
    let tiers: Vec<(Arc<RenderImage>, AtlasTile)> = tier_sizes
        .iter()
        .map(|&t| {
            let l = if t == 384 { src.clone() } else { resample(&src, 384, 384, t, t) };
            let im = to_image(&l, t as u32, t as u32);
            let tl = upload(&*atlas, &im);
            (im, tl)
        })
        .collect();
    println!("range_dev_px mode mean_frame_diff rmse_vs_ideal tier_switches");
    for &(lo, hi) in &[(64usize, 128usize), (128, 256), (192, 384)] {
        let mut res: Vec<(String, f64, f64, usize)> = vec![];
        for mode in [Mode::Src384, Mode::Tier, Mode::Ideal] {
            let mut prev: Option<Vec<f32>> = None;
            let (mut diffs, mut errs, mut sw, mut last_t) = (vec![], vec![], 0, usize::MAX);
            for d in lo..=hi {
                let tile = match mode {
                    Mode::Src384 => tiers[3].1,
                    Mode::Tier => {
                        let i = tier_sizes.iter().position(|&t| t >= d).unwrap_or(3);
                        if i != last_t && last_t != usize::MAX { sw += 1; }
                        last_t = i;
                        tiers[i].1
                    }
                    Mode::Ideal => {
                        let l = resample(&src, 384, 384, d, d);
                        let im = to_image(&l, d as u32, d as u32);
                        let t = upload(&*atlas, &im);
                        let tl = t;
                        std::mem::forget(im);
                        tl
                    }
                };
                let mut scene = Scene::default();
                let mask = ContentMask { bounds: Bounds { origin: point(ScaledPixels(0.), ScaledPixels(0.)), size: size(ScaledPixels(400.), ScaledPixels(400.)) } };
                scene.insert_primitive(PolychromeSprite {
                    order: 0, pad: 0, grayscale: false.into(), opacity: 1.0,
                    bounds: Bounds::from_corners(point(ScaledPixels(8.), ScaledPixels(8.)), point(ScaledPixels(8. + d as f32), ScaledPixels(8. + d as f32))),
                    content_mask: mask, corner_radii: Corners::default(), tile,
                });
                scene.finish();
                let img = r.render_scene_to_image(&scene, size(DevicePixels(400), DevicePixels(400))).unwrap();
                let g = gray(&img, &Cell { x: 8, y: 8, w: d, h: d });
                let ideal = resample(&src, 384, 384, d, d);
                errs.push((g.iter().zip(&ideal).map(|(a, b)| (a - b) * (a - b)).sum::<f32>() / g.len() as f32).sqrt() as f64);
                let norm = resample(&g, d, d, 64, 64);
                if let Some(p) = &prev {
                    diffs.push(p.iter().zip(&norm).map(|(a, b)| (a - b).abs() as f64).sum::<f64>() / 4096.0);
                }
                prev = Some(norm);
            }
            res.push((match mode { Mode::Src384 => "src384-linear-nomip", Mode::Tier => "cpu-tier", Mode::Ideal => "ideal-area" }.into(),
                diffs.iter().sum::<f64>() / diffs.len() as f64, errs.iter().sum::<f64>() / errs.len() as f64, sw));
        }
        for (m, d, e, sw) in res {
            println!("{lo}-{hi} {m} {d:.3} {e:.3} {sw}");
        }
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    match a.get(1).map(String::as_str) {
        Some("upload") => cmd_upload(),
        Some("churn") => cmd_churn(&a[2], a[3].parse().unwrap()),
        Some("cpumem") => cmd_cpumem(),
        Some("zoom") => cmd_zoom(),
        Some("shimmer") => cmd_shimmer(&a[2]),
        _ => eprintln!("usage: upload | churn <all4|two|only384> <secs> | cpumem | shimmer <outdir>"),
    }
}
