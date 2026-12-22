//! COR-3a spike bench. Subcommands:
//!   formats <env> <photos...>          per-format bytes/tile + enc/dec time
//!   disk <n> <env> <dir> <photos...>   real pvcache of n tiles: disk blocks, write/open/read timings
//!   scan <slots> <dir>                 PvcacheReader::open + writer reopen slot-scan time
//!   index <n> <dir>                    persisted open-addressing index section vs scan
//!   evict <photos...>                  LRU hit rate + write amplification simulation
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    os::unix::fs::MetadataExt,
    path::Path,
    time::Instant,
};

use sd_pvcache::{Frame, Pvcache, PvcacheReader};
use uuid::Uuid;

const PAGE: u64 = 16384;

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
    fn f64(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

struct Tile {
    frame: Frame,
    bgra: Vec<u8>,
}

/// Real photos, cropped to several aspects and aspect-fit into an `env` square.
fn load_tiles(env: u32, photos: &[String]) -> Vec<Tile> {
    let aspects = [(0u32, 0u32), (3, 2), (2, 3), (4, 3), (1, 1), (16, 9)];
    let mut out = Vec::new();
    for p in photos {
        let Ok(img) = image::open(p) else { continue };
        let img = img.to_rgba8();
        let (w, h) = img.dimensions();
        for (i, &(aw, ah)) in aspects.iter().enumerate() {
            let (cw, ch) = if aw == 0 {
                (w, h)
            } else {
                let t = aw as f64 / ah as f64;
                if w as f64 / h as f64 > t {
                    (((h as f64) * t) as u32, h)
                } else {
                    (w, ((w as f64) / t) as u32)
                }
            };
            let (cw, ch) = (cw.clamp(1, w), ch.clamp(1, h));
            let x = (w - cw) * (i as u32 % 3) / 2;
            let y = (h - ch) * ((i as u32 + 1) % 3) / 2;
            let crop = image::imageops::crop_imm(&img, x, y, cw, ch).to_image();
            let s = env as f64 / cw.max(ch) as f64;
            let tw = ((cw as f64 * s).round() as u32).clamp(1, env);
            let th = ((ch as f64 * s).round() as u32).clamp(1, env);
            let small = image::imageops::resize(&crop, tw, th, image::imageops::FilterType::Triangle);
            let mut bgra = small.into_raw();
            for px in bgra.chunks_exact_mut(4) {
                px.swap(0, 2);
            }
            out.push(Tile {
                frame: Frame { content_width: tw, content_height: th, source_width: w, source_height: h },
                bgra,
            });
        }
    }
    assert!(!out.is_empty(), "no photos decoded");
    out
}

fn rgba_of(t: &Tile) -> Vec<u8> {
    let mut v = t.bgra.clone();
    for px in v.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    v
}

fn psnr(a: &[u8], b: &[u8]) -> f64 {
    let mut se = 0f64;
    let mut n = 0f64;
    for (x, y) in a.chunks_exact(4).zip(b.chunks_exact(4)) {
        for c in 0..3 {
            let d = x[c] as f64 - y[c] as f64;
            se += d * d;
            n += 1.0;
        }
    }
    10.0 * (255.0 * 255.0 / (se / n).max(1e-9)).log10()
}

struct FmtStat {
    name: &'static str,
    sizes: Vec<u32>,
    enc_us: f64,
    dec_us: f64,
    psnr: Option<f64>,
}

fn measure_formats(tiles: &[Tile]) -> Vec<FmtStat> {
    let n = tiles.len() as f64;
    let mut stats = Vec::new();
    let raw_page = |len: usize| (((len as u64 + 64) + PAGE - 1) / PAGE * PAGE) as u32;
    stats.push(FmtStat { name: "raw BGRA (pvcache today, page-rounded)", sizes: tiles.iter().map(|t| raw_page(t.frame.len())).collect(), enc_us: 0.0, dec_us: 0.0, psnr: None });
    stats.push(FmtStat { name: "raw BGR 24-bit (drop alpha), page-rounded", sizes: tiles.iter().map(|t| raw_page(t.frame.len() / 4 * 3)).collect(), enc_us: 0.0, dec_us: 0.0, psnr: None });

    macro_rules! run {
        ($name:expr, $enc:expr, $dec:expr, $psnr:expr) => {{
            let mut sizes = Vec::new();
            let (mut te, mut td, mut ps, mut pc) = (0f64, 0f64, 0f64, 0f64);
            for t in tiles {
                let rgba = rgba_of(t);
                let t0 = Instant::now();
                let c: Vec<u8> = $enc(t, &rgba);
                te += t0.elapsed().as_secs_f64() * 1e6;
                sizes.push(c.len() as u32);
                let t0 = Instant::now();
                let d: Vec<u8> = $dec(t, &c);
                td += t0.elapsed().as_secs_f64() * 1e6;
                if $psnr {
                    ps += psnr(&rgba, &d);
                    pc += 1.0;
                }
            }
            stats.push(FmtStat { name: $name, sizes, enc_us: te / n, dec_us: td / n, psnr: if $psnr { Some(ps / pc) } else { None } });
        }};
    }
    run!("lz4 (lossless)", |t: &Tile, _r: &[u8]| lz4_flex::block::compress(&t.bgra), |t: &Tile, c: &[u8]| lz4_flex::block::decompress(c, t.bgra.len()).unwrap(), false);
    run!("zstd-1 (lossless)", |t: &Tile, _r: &[u8]| zstd::bulk::compress(&t.bgra, 1).unwrap(), |t: &Tile, c: &[u8]| zstd::bulk::decompress(c, t.bgra.len()).unwrap(), false);
    run!("zstd-3 (lossless)", |t: &Tile, _r: &[u8]| zstd::bulk::compress(&t.bgra, 3).unwrap(), |t: &Tile, c: &[u8]| zstd::bulk::decompress(c, t.bgra.len()).unwrap(), false);
    run!("webp lossless", |t: &Tile, r: &[u8]| webp::Encoder::from_rgba(r, t.frame.content_width, t.frame.content_height).encode_lossless().to_vec(), |_t: &Tile, c: &[u8]| webp_rgba(c), false);
    run!("webp lossy q90", |t: &Tile, r: &[u8]| webp::Encoder::from_rgba(r, t.frame.content_width, t.frame.content_height).encode(90.0).to_vec(), |_t: &Tile, c: &[u8]| webp_rgba(c), true);
    run!("webp lossy q80", |t: &Tile, r: &[u8]| webp::Encoder::from_rgba(r, t.frame.content_width, t.frame.content_height).encode(80.0).to_vec(), |_t: &Tile, c: &[u8]| webp_rgba(c), true);
    stats
}

fn webp_rgba(c: &[u8]) -> Vec<u8> {
    let img = webp::Decoder::new(c).decode().unwrap();
    if img.is_alpha() {
        img.to_vec()
    } else {
        img.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect()
    }
}

fn mean(v: &[u32]) -> f64 {
    v.iter().map(|&x| x as f64).sum::<f64>() / v.len() as f64
}

fn cmd_formats(env: u32, photos: &[String]) {
    let tiles = load_tiles(env, photos);
    println!("### envelope {env}, {} tiles from {} photos", tiles.len(), photos.len());
    println!("| format | mean KB/tile | vs raw BGRA | 100k tiles GB | encode µs | decode µs | PSNR dB |");
    println!("|---|---|---|---|---|---|---|");
    let stats = measure_formats(&tiles);
    let base = mean(&stats[0].sizes);
    for s in &stats {
        let m = mean(&s.sizes);
        println!("| {} | {:.1} | {:.2}x | {:.2} | {:.0} | {:.0} | {} |", s.name, m / 1000.0, m / base, m * 100_000.0 / 1e9, s.enc_us, s.dec_us, s.psnr.map_or("-".into(), |p| format!("{p:.1}")));
    }
}

fn cmd_disk(n: u64, env: u32, dir: &Path, photos: &[String]) {
    let tiles = load_tiles(env, photos);
    let path = dir.join("thumbs.pvcache");
    let mean_frame = tiles.iter().map(|t| t.frame.len() as f64).sum::<f64>() / tiles.len() as f64;
    let t0 = Instant::now();
    let mut w = Pvcache::open_or_create_with_capacity(&path, env, env, n).unwrap();
    for i in 0..n {
        let t = &tiles[(i as usize * 7919) % tiles.len()];
        w.write(Uuid::from_u128(i as u128 + 1), 1, t.frame, &t.bgra).unwrap();
    }
    let write_s = t0.elapsed().as_secs_f64();
    let t0 = Instant::now();
    drop(w);
    let flush_s = t0.elapsed().as_secs_f64();
    let md = fs::metadata(&path).unwrap();
    let disk = md.blocks() * 512;
    let t0 = Instant::now();
    let mut r = PvcacheReader::open(&path).unwrap();
    let open_s = t0.elapsed().as_secs_f64();
    let mut rng = Rng(0x9E3779B97F4A7C15);
    let mut buf = vec![0u8; (env * env * 4) as usize];
    let reads = 20_000u64.min(n);
    let t0 = Instant::now();
    for _ in 0..reads {
        let id = rng.below(n) as u128 + 1;
        r.get(Uuid::from_u128(id), 1, &mut buf).unwrap();
    }
    let read_us = t0.elapsed().as_secs_f64() * 1e6 / reads as f64;
    let t0 = Instant::now();
    let w2 = Pvcache::open_or_create_with_capacity(&path, env, env, n).unwrap();
    let wopen_s = t0.elapsed().as_secs_f64();
    drop(w2);
    println!("| {env} | {n} | {:.0} | {:.2} | {:.2} | {:.2} | {:.1} | {:.1} | {:.0} | {:.0} | {:.0} | {:.0} |",
        mean_frame / 1000.0, md.len() as f64 / 1e9, disk as f64 / 1e9, disk as f64 / n as f64 / 1000.0,
        write_s, flush_s, open_s * 1000.0, wopen_s * 1000.0, read_us, n as f64 / write_s);
    drop(r);
    fs::remove_file(&path).unwrap();
}

fn cmd_scan(slots: u64, dir: &Path) {
    let path = dir.join("scan.pvcache");
    let frame = Frame { content_width: 1, content_height: 1, source_width: 1, source_height: 1 };
    let t0 = Instant::now();
    let mut w = Pvcache::open_or_create_with_capacity(&path, 384, 384, slots).unwrap();
    for i in 0..slots {
        w.write(Uuid::from_u128(i as u128 + 1), 1, frame, &[0, 0, 0, 255]).unwrap();
    }
    drop(w);
    let build_s = t0.elapsed().as_secs_f64();
    let md = fs::metadata(&path).unwrap();
    let t0 = Instant::now();
    let r = PvcacheReader::open(&path).unwrap();
    let open_s = t0.elapsed().as_secs_f64();
    assert_eq!(r.len() as u64, slots);
    drop(r);
    let t0 = Instant::now();
    let w = Pvcache::open_or_create_with_capacity(&path, 384, 384, slots).unwrap();
    let wopen_s = t0.elapsed().as_secs_f64();
    drop(w);
    println!("| {slots} | {:.0} | {:.1} | {:.1} | {:.0} | {:.0} | {:.0} |", md.len() as f64 / 1e9, md.blocks() as f64 * 512.0 / 1e9, build_s, open_s * 1000.0, wopen_s * 1000.0, open_s * 1e9 / slots as f64);
    fs::remove_file(&path).unwrap();
}

/// Open-addressing uuid -> slot table, mmap-able as-is. Bucket = uuid[16] + (slot+1)[8].
fn cmd_index(n: u64, dir: &Path) {
    let buckets = (n * 3 / 2).next_power_of_two();
    let mask = buckets - 1;
    let mut table = vec![0u8; 16 + buckets as usize * 24];
    table[..8].copy_from_slice(b"SDPVIDX1");
    table[8..16].copy_from_slice(&buckets.to_le_bytes());
    let ids: Vec<Uuid> = (0..n).map(|_| Uuid::new_v4()).collect();
    let t0 = Instant::now();
    for (slot, id) in ids.iter().enumerate() {
        let b = id.as_bytes();
        let mut h = u64::from_le_bytes(b[8..16].try_into().unwrap()) & mask;
        loop {
            let o = 16 + h as usize * 24;
            if table[o + 16..o + 24] == [0; 8] {
                table[o..o + 16].copy_from_slice(b);
                table[o + 16..o + 24].copy_from_slice(&(slot as u64 + 1).to_le_bytes());
                break;
            }
            h = (h + 1) & mask;
        }
    }
    let build_s = t0.elapsed().as_secs_f64();
    let path = dir.join("index.bin");
    fs::write(&path, &table).unwrap();
    drop(table);
    let t0 = Instant::now();
    let f = fs::File::open(&path).unwrap();
    let map = unsafe { memmap2::Mmap::map(&f).unwrap() };
    assert_eq!(&map[..8], b"SDPVIDX1");
    let open_us = t0.elapsed().as_secs_f64() * 1e6;
    let lookup = |id: &Uuid| -> Option<u64> {
        let b = id.as_bytes();
        let mut h = u64::from_le_bytes(b[8..16].try_into().unwrap()) & mask;
        loop {
            let o = 16 + h as usize * 24;
            let s = u64::from_le_bytes(map[o + 16..o + 24].try_into().unwrap());
            if s == 0 { return None; }
            if &map[o..o + 16] == b { return Some(s - 1); }
            h = (h + 1) & mask;
        }
    };
    let mut rng = Rng(12345);
    let q = 1_000_000u64;
    let t0 = Instant::now();
    let mut hit = 0u64;
    for _ in 0..q {
        if lookup(&ids[rng.below(n) as usize]).is_some() { hit += 1; }
    }
    let lookup_ns = t0.elapsed().as_secs_f64() * 1e9 / q as f64;
    assert_eq!(hit, q);
    let t0 = Instant::now();
    let mut hm: HashMap<Uuid, u64> = HashMap::new();
    for h in 0..buckets as usize {
        let o = 16 + h * 24;
        let s = u64::from_le_bytes(map[o + 16..o + 24].try_into().unwrap());
        if s != 0 { hm.insert(Uuid::from_bytes(map[o..o + 16].try_into().unwrap()), s - 1); }
    }
    let load_ms = t0.elapsed().as_secs_f64() * 1e3;
    let hm_buckets = ((n * 8 / 7).next_power_of_two()) as f64;
    println!("| {n} | {:.1} | {:.0} | {:.0} | {:.1} | {:.0} | {:.1} | {:.1} |", (16 + buckets * 24) as f64 / 1e6, build_s * 1e3, open_us, lookup_ns, load_ms, hm.len() as f64 / 1e6 * 0.0 + hm_buckets * 25.0 / 1e6, 24.0 * n as f64 / 1e6);
    fs::remove_file(&path).unwrap();
}

// ---------------------------------------------------------------- eviction sim

/// Browse workload: 100 folders of 1000 tiles, zipf folder popularity, each
/// visit scans a contiguous 256-tile window (viewport +- margin).
fn workload(universe: u32, visits: usize, seed: u64) -> Vec<u32> {
    let folders = (universe / 1000) as usize;
    let w: Vec<f64> = (0..folders).map(|k| 1.0 / (k as f64 + 1.0)).collect();
    let tot: f64 = w.iter().sum();
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(visits * 256);
    for _ in 0..visits {
        let mut x = rng.f64() * tot;
        let mut f = 0;
        while f + 1 < folders && x > w[f] { x -= w[f]; f += 1; }
        let start = rng.below(1000 - 256) as u32;
        for i in 0..256 { out.push(f as u32 * 1000 + start + i); }
    }
    out
}

struct Lru {
    clock: u64,
    ts: HashMap<u32, u64>,
    order: BTreeMap<u64, u32>,
}
impl Lru {
    fn new() -> Self { Self { clock: 0, ts: HashMap::new(), order: BTreeMap::new() } }
    fn touch(&mut self, id: u32) {
        self.clock += 1;
        if let Some(old) = self.ts.insert(id, self.clock) { self.order.remove(&old); }
        self.order.insert(self.clock, id);
    }
    fn pop(&mut self) -> Option<u32> {
        let (&t, &id) = self.order.iter().next()?;
        self.order.remove(&t);
        self.ts.remove(&id);
        Some(id)
    }
}

/// Fixed-size slots with a free list (no compaction needed). Returns hit rate.
fn sim_fixed(acc: &[u32], size: &dyn Fn(u32) -> u64, cap: u64, slot_bytes: u64) -> f64 {
    let slots = (cap / slot_bytes).max(1);
    let (mut lru, mut used, mut hits) = (Lru::new(), 0u64, 0u64);
    for &id in acc {
        let _ = size(id);
        if lru.ts.contains_key(&id) { hits += 1; lru.touch(id); continue; }
        if used == slots { lru.pop(); used -= 1; }
        lru.touch(id);
        used += 1;
    }
    hits as f64 / acc.len() as f64
}

struct Seg { total: u64, live: u64, ids: Vec<u32> }

/// Log-structured variable-size tiles: tombstone on evict, compact segments.
/// `live_frac` = share of `cap` allowed to be live (rest is dead-space slack).
fn sim_log(acc: &[u32], size: &dyn Fn(u32) -> u64, cap: u64, seg_size: u64, live_frac: f64) -> (f64, f64) {
    let mut lru = Lru::new();
    let mut loc: HashMap<u32, (u32, u64)> = HashMap::new();
    let mut segs: HashMap<u32, Seg> = HashMap::new();
    let (mut next_seg, mut active) = (1u32, 0u32);
    segs.insert(0, Seg { total: 0, live: 0, ids: vec![] });
    let (mut live, mut alloc, mut hits, mut new_b, mut copy_b) = (0u64, 0u64, 0u64, 0u64, 0u64);
    let live_cap = (cap as f64 * live_frac) as u64;
    macro_rules! append { ($id:expr, $sz:expr) => {{
        if segs[&active].total + $sz > seg_size {
            active = next_seg; next_seg += 1;
            segs.insert(active, Seg { total: 0, live: 0, ids: vec![] });
        }
        let s = segs.get_mut(&active).unwrap();
        s.total += $sz; s.live += $sz; s.ids.push($id);
        alloc += $sz;
        loc.insert($id, (active, $sz));
    }}}
    for &id in acc {
        if loc.contains_key(&id) { hits += 1; lru.touch(id); continue; }
        let sz = size(id);
        while live + sz > live_cap {
            let Some(v) = lru.pop() else { break };
            let (sg, vs) = loc.remove(&v).unwrap();
            segs.get_mut(&sg).unwrap().live -= vs;
            live -= vs;
        }
        while alloc + sz > cap {
            let victim = segs.iter().filter(|(&k, s)| k != active && s.total > 0)
                .min_by(|a, b| (a.1.live as f64 / a.1.total as f64).partial_cmp(&(b.1.live as f64 / b.1.total as f64)).unwrap())
                .map(|(&k, _)| k);
            let Some(v) = victim else { break };
            let seg = segs.remove(&v).unwrap();
            alloc -= seg.total;
            for vid in seg.ids {
                if let Some(&(sg, vs)) = loc.get(&vid) {
                    if sg == v { loc.remove(&vid); append!(vid, vs); copy_b += vs; }
                }
            }
        }
        append!(id, sz);
        new_b += sz; live += sz;
        lru.touch(id);
    }
    (hits as f64 / acc.len() as f64, (new_b + copy_b) as f64 / new_b as f64)
}

fn cmd_evict(photos: &[String]) {
    let universe = 100_000u32;
    let acc = workload(universe, 15_000, 42);
    println!("workload: {} accesses over {} tiles, {} unique", acc.len(), universe, { let mut s = acc.clone(); s.sort(); s.dedup(); s.len() });
    let cap = 10_000_000_000u64;
    let mut rows: Vec<(String, Vec<u32>)> = Vec::new();
    for env in [384u32, 256, 128] {
        let tiles = load_tiles(env, photos);
        let st = measure_formats(&tiles);
        let sel: &[usize] = if env == 384 { &[0, 1, 2, 3, 5, 7] } else { &[0] };
        for &i in sel { rows.push((format!("{} @{env}", st[i].name), st[i].sizes.clone())); }
    }
    println!("\n### hit rate under 10 GB LRU cap (fixed slots = slot stride; log = sizes as stored)");
    println!("| format | mean KB | tiles in 10 GB | % of 100k | LRU hit rate |");
    println!("|---|---|---|---|---|");
    for (name, sizes) in &rows {
        let size = |id: u32| sizes[(id as u64 * 2654435761 % sizes.len() as u64) as usize] as u64;
        let m = mean(sizes);
        let hit = if name.starts_with("raw") { sim_fixed(&acc, &size, cap, m as u64) } else { sim_log(&acc, &size, cap, 64 << 20, 0.9).0 };
        println!("| {name} | {:.1} | {:.0} | {:.0}% | {:.1}% |", m / 1000.0, cap as f64 / m, (cap as f64 / m / universe as f64 * 100.0).min(100.0), hit * 100.0);
    }
    println!("\n### write amplification, log-structured (tombstone + segment compaction), 10 GB file cap");
    println!("| format | segment | live share of cap | WA | hit rate |");
    println!("|---|---|---|---|---|");
    for (name, sizes) in rows.iter().filter(|(n, _)| n.contains("webp lossy q80 @384") || n.contains("zstd-1 @384") || n.contains("raw BGRA") && n.contains("@384")) {
        let size = |id: u32| sizes[(id as u64 * 2654435761 % sizes.len() as u64) as usize] as u64;
        for seg in [64u64 << 20, 1 << 30] {
            for f in [0.95, 0.9, 0.8, 0.7] {
                let (hit, wa) = sim_log(&acc, &size, cap, seg, f);
                println!("| {name} | {} MB | {:.0}% | {:.2}x | {:.1}% |", seg >> 20, f * 100.0, wa, hit * 100.0);
            }
        }
    }
    println!("\nanalytic whole-file rewrite: freeing fraction x of cap per compaction rewrites (1-x)*cap => WA = 1 + (1-x)/x:");
    for x in [0.05, 0.1, 0.2, 0.3] { println!("  x={x}: WA={:.1}x", 1.0 + (1.0 - x) / x); }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    match a[0].as_str() {
        "formats" => cmd_formats(a[1].parse().unwrap(), &a[2..]),
        "disk" => cmd_disk(a[1].parse().unwrap(), a[2].parse().unwrap(), Path::new(&a[3]), &a[4..]),
        "scan" => cmd_scan(a[1].parse().unwrap(), Path::new(&a[2])),
        "index" => cmd_index(a[1].parse().unwrap(), Path::new(&a[2])),
        "evict" => cmd_evict(&a[1..]),
        _ => eprintln!("unknown subcommand"),
    }
}
