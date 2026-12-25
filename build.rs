//! Build script: generate the multi-size ICO (same design as
//! assets/icon.svg) and embed it into the exe as resource id 1.
//! The binary icon is generated, never committed. No-op off Windows.

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.svg");
    println!("cargo:rerun-if-changed=build.rs");
    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.contains("windows") {
        return;
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let ico_path = out.join("glasstxtreader.ico");
    std::fs::write(&ico_path, make_ico()).expect("write ico");
    let rc_path = out.join("app.rc");
    let rc = format!("1 ICON \"{}\"\n", ico_path.display().to_string().replace('\\', "/"));
    std::fs::write(&rc_path, rc).expect("write rc");
    embed_resource::compile(&rc_path, embed_resource::NONE);
}

// ------------------------------------------------------------ raster
type Rgba = [f32; 4];

fn blend(dst: Rgba, src: Rgba) -> Rgba {
    let a = src[3];
    [
        src[0] * a + dst[0] * (1.0 - a),
        src[1] * a + dst[1] * (1.0 - a),
        src[2] * a + dst[2] * (1.0 - a),
        a + dst[3] * (1.0 - a),
    ]
}

fn rounded_rect_sdf(x: f32, y: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let qx = (x - cx).abs() - (hw - r);
    let qy = (y - cy).abs() - (hh - r);
    let ax = qx.max(0.0);
    let ay = qy.max(0.0);
    (ax * ax + ay * ay).sqrt() + qx.max(qy).min(0.0) - r
}

fn coverage(sdf: f32, px: f32) -> f32 {
    (0.5 - sdf / px).clamp(0.0, 1.0)
}

/// Render the icon at `size` px in the 256-unit design space.
fn render(size: u32) -> Vec<u8> {
    let px = 256.0 / size as f32; // design units per pixel
    let mut out = vec![0u8; (size * size * 4) as usize];
    for j in 0..size {
        for i in 0..size {
            let x = (i as f32 + 0.5) * px;
            let y = (j as f32 + 0.5) * px;
            let mut c: Rgba = [0.0, 0.0, 0.0, 0.0];
            // Glass tile.
            let tile = rounded_rect_sdf(x, y, 128.0, 128.0, 114.0, 114.0, 52.0);
            let t = (y - 14.0) / 228.0;
            let glass: Rgba = [
                1.0 - 0.19 * t,
                1.0 - 0.12 * t,
                1.0 - 0.08 * t,
                0.95 - 0.10 * t,
            ];
            c = blend(c, [glass[0], glass[1], glass[2], glass[3] * coverage(tile, px)]);
            // Top sheen.
            if y < 124.0 {
                c = blend(c, [1.0, 1.0, 1.0, 0.30 * coverage(tile, px)]);
            }
            // Hairline rim.
            let rim = coverage(tile.abs() - 1.5, px);
            c = blend(c, [1.0, 1.0, 1.0, 0.85 * rim]);
            // Open book: two page quads approximated as rounded rects
            // leaning from the spine.
            let book = |cx: f32| rounded_rect_sdf(x, y, cx, 132.0, 40.0, 56.0, 8.0);
            let page = book(88.0).min(book(168.0));
            c = blend(c, [0.99, 0.995, 1.0, coverage(page, px)]);
            let edge = coverage(page.abs() - 2.0, px);
            c = blend(c, [0.56, 0.66, 0.73, 0.9 * edge]);
            // Spine.
            if (x - 128.0).abs() < 2.0 && (80.0..188.0).contains(&y) {
                c = blend(c, [0.56, 0.66, 0.73, 0.9]);
            }
            // Text lines.
            for (lx0, lx1, ly) in [
                (62.0, 112.0, 104.0),
                (62.0, 112.0, 128.0),
                (62.0, 100.0, 152.0),
                (144.0, 194.0, 104.0),
                (144.0, 194.0, 128.0),
                (156.0, 194.0, 152.0),
            ] {
                if x >= lx0 && x <= lx1 && (y - ly).abs() < 3.5 {
                    c = blend(c, [0.36, 0.48, 0.55, 0.75]);
                }
            }
            // Bookmark ribbon.
            if (172.0..200.0).contains(&x) && y >= 58.0 && y <= 118.0 {
                let notch = 118.0 - (x - 186.0).abs();
                if y <= notch {
                    c = blend(c, [0.18, 0.49, 0.61, 0.92]);
                }
            }
            let idx = ((j * size + i) * 4) as usize;
            out[idx] = (c[2] * 255.0) as u8; // B
            out[idx + 1] = (c[1] * 255.0) as u8; // G
            out[idx + 2] = (c[0] * 255.0) as u8; // R
            out[idx + 3] = (c[3] * 255.0) as u8; // A
        }
    }
    out
}

fn make_ico() -> Vec<u8> {
    let sizes: [u32; 7] = [16, 24, 32, 48, 64, 128, 256];
    let mut images: Vec<Vec<u8>> = Vec::new();
    for &size in &sizes {
        let bgra = render(size);
        if size == 256 {
            // PNG entry keeps the exe small (DIB would add ~262 KiB).
            images.push(png_encode(size, &bgra));
            continue;
        }
        // ICO DIB: BITMAPINFOHEADER (height doubled), bottom-up BGRA,
        // then a 1bpp AND mask (all zero; alpha channel rules).
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&(size as i32).to_le_bytes());
        dib.extend_from_slice(&((size * 2) as i32).to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&32u16.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        dib.extend_from_slice(&0i32.to_le_bytes());
        dib.extend_from_slice(&0i32.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        let row = (size * 4) as usize;
        for j in (0..size as usize).rev() {
            dib.extend_from_slice(&bgra[j * row..(j + 1) * row]);
        }
        let mask_row = ((size + 31) / 32 * 4) as usize;
        dib.extend(std::iter::repeat(0u8).take(mask_row * size as usize));
        images.push(dib);
    }
    let mut ico = Vec::new();
    ico.extend_from_slice(&0u16.to_le_bytes());
    ico.extend_from_slice(&1u16.to_le_bytes());
    ico.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len();
    for (i, &size) in sizes.iter().enumerate() {
        ico.push(if size == 256 { 0 } else { size as u8 });
        ico.push(if size == 256 { 0 } else { size as u8 });
        ico.push(0);
        ico.push(0);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(images[i].len() as u32).to_le_bytes());
        ico.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += images[i].len();
    }
    for img in &images {
        ico.extend_from_slice(img);
    }
    ico
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    !crc
}

fn png_chunk(out: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(name);
    out.extend_from_slice(data);
    let mut crc_data = name.to_vec();
    crc_data.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_data).to_be_bytes());
}

/// Minimal PNG encoder with a small fixed-Huffman deflate; avoids a
/// build dependency just to shrink the 256px icon entry.
fn png_encode(size: u32, bgra: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity((size * (size * 4 + 1)) as usize);
    for j in 0..size as usize {
        raw.push(0); // filter: none
        for i in 0..size as usize {
            let idx = (j * size as usize + i) * 4;
            raw.extend_from_slice(&[bgra[idx + 2], bgra[idx + 1], bgra[idx], bgra[idx + 3]]);
        }
    }
    let mut zlib = vec![0x78u8, 0x9C];
    zlib.extend_from_slice(&deflate_fixed(&raw));
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in &raw {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut png = vec![137u8, 80, 78, 71, 13, 10, 26, 10];
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&size.to_be_bytes());
    ihdr.extend_from_slice(&size.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    png_chunk(&mut png, b"IHDR", &ihdr);
    png_chunk(&mut png, b"IDAT", &zlib);
    png_chunk(&mut png, b"IEND", &[]);
    png
}

struct BitWriter {
    out: Vec<u8>,
    acc: u32,
    bits: u32,
}
impl BitWriter {
    fn push(&mut self, code: u32, len: u32) {
        // Huffman codes are written most-significant-bit first.
        let rev = code.reverse_bits() >> (32 - len);
        self.acc |= rev << self.bits;
        self.bits += len;
        while self.bits >= 8 {
            self.out.push((self.acc & 0xFF) as u8);
            self.acc >>= 8;
            self.bits -= 8;
        }
    }
    fn push_bits(&mut self, val: u32, len: u32) {
        self.acc |= val << self.bits;
        self.bits += len;
        while self.bits >= 8 {
            self.out.push((self.acc & 0xFF) as u8);
            self.acc >>= 8;
            self.bits -= 8;
        }
    }
    fn finish(mut self) -> Vec<u8> {
        if self.bits > 0 {
            self.out.push((self.acc & 0xFF) as u8);
        }
        self.out
    }
}

fn lit_code(sym: u32) -> (u32, u32) {
    match sym {
        0..=143 => (0x30 + sym, 8),
        144..=255 => (0x190 + (sym - 144), 9),
        256..=279 => (sym - 256, 7),
        _ => (0xC0 + (sym - 280), 8),
    }
}

const LEN_BASE: [u32; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99,
    115, 131, 163, 195, 227, 258,
];
const LEN_EXTRA: [u32; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u32; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025,
    1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u32; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12,
    12, 13, 13,
];

/// Greedy LZ77 + fixed Huffman deflate (single final block).
fn deflate_fixed(data: &[u8]) -> Vec<u8> {
    let mut w = BitWriter { out: Vec::new(), acc: 0, bits: 0 };
    w.push_bits(1, 1); // BFINAL
    w.push_bits(1, 2); // BTYPE=01 fixed Huffman
    let mut table: std::collections::HashMap<u32, usize> = std::collections::HashMap::new();
    let key = |i: usize| -> u32 {
        (data[i] as u32) << 16 | (data[i + 1] as u32) << 8 | data[i + 2] as u32
    };
    let mut i = 0usize;
    while i < data.len() {
        let mut best_len = 0usize;
        let mut best_dist = 0usize;
        if i + 3 <= data.len() {
            if let Some(&cand) = table.get(&key(i)) {
                if cand < i && i - cand <= 32768 {
                    let max = (data.len() - i).min(258);
                    let mut l = 0;
                    while l < max && data[cand + l] == data[i + l] {
                        l += 1;
                    }
                    if l >= 3 {
                        best_len = l;
                        best_dist = i - cand;
                    }
                }
            }
            table.insert(key(i), i);
        }
        if best_len >= 3 {
            let mut sym = 28usize;
            for s in 0..29 {
                if best_len as u32 >= LEN_BASE[s]
                    && (s == 28 || (best_len as u32) < LEN_BASE[s + 1])
                {
                    sym = s;
                    break;
                }
            }
            let (code, len) = lit_code(257 + sym as u32);
            w.push(code, len);
            if LEN_EXTRA[sym] > 0 {
                w.push_bits(best_len as u32 - LEN_BASE[sym], LEN_EXTRA[sym]);
            }
            let mut dsym = 29usize;
            for s in 0..30 {
                if best_dist as u32 >= DIST_BASE[s]
                    && (s == 29 || (best_dist as u32) < DIST_BASE[s + 1])
                {
                    dsym = s;
                    break;
                }
            }
            w.push(dsym as u32, 5);
            if DIST_EXTRA[dsym] > 0 {
                w.push_bits(best_dist as u32 - DIST_BASE[dsym], DIST_EXTRA[dsym]);
            }
            // Index a few positions inside the match for later hits.
            let end = i + best_len;
            let mut j = i + 1;
            while j + 3 <= data.len() && j < end {
                table.insert(key(j), j);
                j += 4;
            }
            i = end;
        } else {
            let (code, len) = lit_code(data[i] as u32);
            w.push(code, len);
            i += 1;
        }
    }
    let (code, len) = lit_code(256);
    w.push(code, len);
    w.finish()
}
