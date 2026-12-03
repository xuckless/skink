//! Pictures: reading PNG, JPEG, WebP and SVG, scaling them to a box of
//! cells on a worker thread, and writing them in the terminal's own way
//! (Kitty graphics, iTerm2 inline images, Sixel) or as half-block cells.

use skink_core::DiskStamp;
use std::collections::HashMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

/// Files larger than this, or with more pixels, are not decoded.
const MAX_BYTES: u64 = 64 << 20;
const MAX_PIXELS: u64 = 50_000_000;
/// Scaled pictures kept.
const KEEP: usize = 24;

type Rgb = (u8, u8, u8);

/// How the terminal shows pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Graphics {
    Kitty,
    ITerm,
    Sixel,
    /// Two pixels per cell, works everywhere.
    Blocks,
    /// Alt text only.
    Off,
}

/// Pixels, row by row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rgba {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Png,
    Jpeg,
    WebP,
    Svg,
}

/// By content, so a wrong extension does not matter.
fn format_of(data: &[u8]) -> Option<Format> {
    let svg = |d: &[u8]| {
        let head = String::from_utf8_lossy(&d[..d.len().min(1024)]).to_lowercase();
        head.contains("<svg")
    };
    match data {
        [0x89, b'P', b'N', b'G', ..] => Some(Format::Png),
        [0xff, 0xd8, 0xff, ..] => Some(Format::Jpeg),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some(Format::WebP),
        d if svg(d) => Some(Format::Svg),
        _ => None,
    }
}

/// A raster image file, by name.
pub fn is_raster(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ["png", "jpg", "jpeg", "webp"].contains(&e.to_ascii_lowercase().as_str()))
}

/// Read an image file that is not too large (never a pipe or device).
pub fn read(path: &Path) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("not a file".into());
    }
    if meta.len() > MAX_BYTES {
        return Err("the file is too large to preview".into());
    }
    std::fs::read(path).map_err(|e| e.to_string())
}

fn check_pixels(w: u32, h: u32) -> Result<(), String> {
    match w > 0 && h > 0 && u64::from(w) * u64::from(h) <= MAX_PIXELS {
        true => Ok(()),
        false => Err(format!("{w}×{h} pixels is too large to preview")),
    }
}

fn jpeg(data: &[u8]) -> zune_jpeg::JpegDecoder<io::Cursor<&[u8]>> {
    use zune_core::{colorspace::ColorSpace, options::DecoderOptions};
    let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
    zune_jpeg::JpegDecoder::new_with_options(io::Cursor::new(data), opts)
}

fn text(e: impl std::fmt::Display) -> String {
    format!("not a valid image: {e}")
}

/// Width and height, from the header.
pub fn size(data: &[u8]) -> Result<(u32, u32), String> {
    let (w, h) = match format_of(data).ok_or("not a PNG, JPEG, WebP or SVG image")? {
        Format::Png => {
            let r = png::Decoder::new(io::Cursor::new(data))
                .read_info()
                .map_err(text)?;
            (r.info().width, r.info().height)
        }
        Format::Jpeg => {
            let mut d = jpeg(data);
            d.decode_headers().map_err(text)?;
            let i = d.info().ok_or("not a valid image")?;
            (u32::from(i.width), u32::from(i.height))
        }
        Format::WebP => image_webp::WebPDecoder::new(io::Cursor::new(data))
            .map_err(text)?
            .dimensions(),
        Format::Svg => svg_size(data)?,
    };
    check_pixels(w, h)?;
    Ok((w, h))
}

/// How much of a picture shows, around its middle (parts per thousand).
pub type Region = (u16, u16);
pub const WHOLE: Region = (1000, 1000);

/// Decode `data` and scale `region` of it to exactly `w` x `h`.
pub fn scaled(data: &[u8], w: u32, h: u32, region: Region) -> Result<Rgba, String> {
    size(data)?;
    match format_of(data) {
        Some(Format::Svg) => draw_svg(data, w, h, region),
        Some(f) => Ok(shrink(&decode(data, f)?, w, h, region)),
        None => Err("not an image".into()),
    }
}

fn decode(data: &[u8], f: Format) -> Result<Rgba, String> {
    match f {
        Format::Png => {
            let mut d = png::Decoder::new(io::Cursor::new(data));
            d.set_transformations(png::Transformations::normalize_to_color8());
            let mut r = d.read_info().map_err(text)?;
            let len = r.output_buffer_size().ok_or("too large to preview")?;
            let mut buf = vec![0; len];
            let info = r.next_frame(&mut buf).map_err(text)?;
            buf.truncate(info.buffer_size());
            let channels = info.color_type.samples();
            Ok(to_rgba(info.width, info.height, &buf, channels))
        }
        Format::Jpeg => {
            let mut d = jpeg(data);
            let buf = d.decode().map_err(text)?;
            let i = d.info().ok_or("not a valid image")?;
            let (w, h) = (u32::from(i.width), u32::from(i.height));
            let channels = buf.len() / (w as usize * h as usize).max(1);
            Ok(to_rgba(w, h, &buf, channels))
        }
        Format::WebP => {
            let mut d = image_webp::WebPDecoder::new(io::Cursor::new(data)).map_err(text)?;
            let (w, h) = d.dimensions();
            let len = d.output_buffer_size().ok_or("too large to preview")?;
            let mut buf = vec![0; len];
            d.read_image(&mut buf).map_err(text)?;
            Ok(to_rgba(w, h, &buf, if d.has_alpha() { 4 } else { 3 }))
        }
        Format::Svg => Err("not a raster image".into()),
    }
}

/// Grey, grey + alpha, RGB or RGBA samples as RGBA.
fn to_rgba(w: u32, h: u32, buf: &[u8], channels: usize) -> Rgba {
    let mut data: Vec<u8> = buf
        .chunks_exact(channels.max(1))
        .flat_map(|p| match *p {
            [g] => [g, g, g, 255],
            [g, a] => [g, g, g, a],
            [r, g, b] => [r, g, b, 255],
            [r, g, b, a, ..] => [r, g, b, a],
            [] => [0; 4],
        })
        .collect();
    data.resize(w as usize * h as usize * 4, 0);
    Rgba { w, h, data }
}

/// Scale by averaging the source pixels under each target pixel (nearest
/// when growing), weighting colours by their alpha.
fn shrink(src: &Rgba, w: u32, h: u32, region: Region) -> Rgba {
    let (w, h) = (w.max(1), h.max(1));
    let middle = |of: u32, part: u16| {
        let n = (u64::from(of) * u64::from(part) / 1000).clamp(1, u64::from(of.max(1))) as u32;
        ((of - n) / 2, n)
    };
    let ((ox, rw), (oy, rh)) = (middle(src.w, region.0), middle(src.h, region.1));
    let span = |i: u32, n: u32, of: u32| {
        let a = (u64::from(i) * u64::from(of) / u64::from(n)) as u32;
        let b = (u64::from(i + 1) * u64::from(of)).div_ceil(u64::from(n)) as u32;
        (a, b.clamp(a + 1, of.max(a + 1)))
    };
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let (y0, y1) = span(y, h, rh);
        for x in 0..w {
            let (x0, x1) = span(x, w, rw);
            let (mut sum, mut alpha, mut n) = ([0u64; 3], 0u64, 0u64);
            for sy in y0..y1 {
                let line = (sy + oy) * src.w + ox;
                let row = ((line + x0) * 4) as usize..((line + x1) * 4) as usize;
                for p in src.data[row].as_chunks::<4>().0 {
                    let a = u64::from(p[3]);
                    for (s, c) in sum.iter_mut().zip(p) {
                        *s += u64::from(*c) * a;
                    }
                    alpha += a;
                    n += 1;
                }
            }
            data.extend(sum.map(|s| s.checked_div(alpha).unwrap_or(0) as u8));
            data.push(alpha.checked_div(n).unwrap_or(0) as u8);
        }
    }
    Rgba { w, h, data }
}

#[cfg(feature = "svg-preview")]
fn svg_tree(data: &[u8]) -> Result<resvg::usvg::Tree, String> {
    resvg::usvg::Tree::from_data(data, &resvg::usvg::Options::default())
        .map_err(|e| format!("not a valid SVG: {e}"))
}

#[cfg(feature = "svg-preview")]
fn svg_size(data: &[u8]) -> Result<(u32, u32), String> {
    let s = svg_tree(data)?.size();
    Ok((s.width().ceil() as u32, s.height().ceil() as u32))
}

#[cfg(feature = "svg-preview")]
fn draw_svg(data: &[u8], w: u32, h: u32, region: Region) -> Result<Rgba, String> {
    use resvg::tiny_skia::{Pixmap, Transform};
    let tree = svg_tree(data)?;
    let mut pm = Pixmap::new(w.max(1), h.max(1)).ok_or("the image is too large")?;
    let axis = |px: u32, own: f32, part: u16| {
        let scale = px as f32 / own * 1000.0 / f32::from(part.max(1));
        (scale, (px as f32 - own * scale) / 2.0)
    };
    let (sx, tx) = axis(pm.width(), tree.size().width(), region.0);
    let (sy, ty) = axis(pm.height(), tree.size().height(), region.1);
    let place = Transform::from_row(sx, 0.0, 0.0, sy, tx, ty);
    resvg::render(&tree, place, &mut pm.as_mut());
    let data = pm
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    let (w, h) = (pm.width(), pm.height());
    Ok(Rgba { w, h, data })
}

#[cfg(not(feature = "svg-preview"))]
fn svg_size(_: &[u8]) -> Result<(u32, u32), String> {
    Err("this build has no SVG support".into())
}

#[cfg(not(feature = "svg-preview"))]
fn draw_svg(_: &[u8], _: u32, _: u32, _: Region) -> Result<Rgba, String> {
    Err("this build has no SVG support".into())
}

/// The cells a `size` picture takes: its own size or smaller, at most
/// `max`, keeping its shape. `cell` is a cell in pixels.
pub fn fit(size: (u32, u32), cell: (u16, u16), max: (u16, u16), zoom: f32) -> (u16, u16) {
    let (w, h) = (size.0.max(1) as f32, size.1.max(1) as f32);
    let (cw, ch) = (f32::from(cell.0.max(1)), f32::from(cell.1.max(1)));
    let scale = (f32::from(max.0) * cw / w).min(f32::from(max.1) * ch / h) * zoom;
    let cells = |px: f32, c: f32| ((px * scale / c).round() as u16).clamp(1, 500);
    (cells(w, cw), cells(h, ch))
}

/// [`fit`], but never larger than the picture is.
pub fn fit_inline(size: (u32, u32), cell: (u16, u16), max: (u16, u16)) -> (u16, u16) {
    let own = (
        size.0.div_ceil(u32::from(cell.0.max(1))).max(1),
        size.1.div_ceil(u32::from(cell.1.max(1))).max(1),
    );
    let room = |n: u32, m: u16| n.min(u32::from(m)) as u16;
    fit(size, cell, (room(own.0, max.0), room(own.1, max.1)), 1.0)
}

/// `img` on `bg`: no transparency left.
fn flatten(mut img: Rgba, bg: Rgb) -> Rgba {
    for p in img.data.as_chunks_mut::<4>().0 {
        let a = u16::from(p[3]);
        for (c, b) in p.iter_mut().zip([bg.0, bg.1, bg.2]) {
            *c = ((u16::from(*c) * a + u16::from(b) * (255 - a)) / 255) as u8;
        }
        p[3] = 255;
    }
    img
}

// ---- the store --------------------------------------------------------------

/// One scaled picture.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Key {
    /// Which version of the picture.
    pub hash: u64,
    pub px: (u32, u32),
    pub region: Region,
    pub bg: Rgb,
}

#[derive(Debug)]
pub struct Picture {
    /// The terminal's name for it (Kitty).
    pub id: u32,
    pub img: Rgba,
}

#[derive(Debug, Clone)]
pub enum State {
    Loading,
    Ready(Arc<Picture>),
    Failed(String),
}

enum Slot {
    Loading(Receiver<Result<Rgba, String>>),
    Ready(Arc<Picture>),
    Failed(String),
}

/// Scaled pictures, made on worker threads.
#[derive(Default)]
pub struct Store {
    slots: HashMap<Key, (Slot, u64)>,
    clock: u64,
    next_id: u32,
}

impl Store {
    #[cfg(test)]
    pub fn loading(&self) -> bool {
        self.slots.values().any(|s| matches!(s.0, Slot::Loading(_)))
    }

    pub fn get(
        &mut self,
        key: &Key,
        data: &Arc<Vec<u8>>,
        wake: Option<skink_term::WakeFn>,
    ) -> State {
        self.clock += 1;
        let now = self.clock;
        if let Some((slot, used)) = self.slots.get_mut(key) {
            *used = now;
            if let Slot::Loading(rx) = slot {
                *slot = match rx.try_recv() {
                    Ok(Ok(img)) => {
                        self.next_id += 1;
                        Slot::Ready(Arc::new(Picture {
                            id: self.next_id,
                            img,
                        }))
                    }
                    Ok(Err(e)) => Slot::Failed(e),
                    Err(TryRecvError::Empty) => return State::Loading,
                    Err(TryRecvError::Disconnected) => Slot::Failed("could not be drawn".into()),
                };
            }
            return match slot {
                Slot::Loading(_) => State::Loading,
                Slot::Ready(p) => State::Ready(Arc::clone(p)),
                Slot::Failed(e) => State::Failed(e.clone()),
            };
        }
        if self.slots.len() >= KEEP {
            let oldest = self.slots.iter().min_by_key(|(_, s)| s.1);
            if let Some(k) = oldest.map(|(k, _)| k.clone()) {
                self.slots.remove(&k);
            }
        }
        let (tx, rx) = channel();
        let (data, want) = (Arc::clone(data), key.clone());
        std::thread::spawn(move || {
            let img = scaled(&data, want.px.0, want.px.1, want.region).map(|i| flatten(i, want.bg));
            let _ = tx.send(img);
            if let Some(w) = wake {
                w();
            }
        });
        self.slots.insert(key.clone(), (Slot::Loading(rx), now));
        State::Loading
    }
}

/// An image file's bytes and size.
#[derive(Debug, Clone)]
pub struct Loaded {
    pub data: Arc<Vec<u8>>,
    pub hash: u64,
    pub size: (u32, u32),
    pub stamp: DiskStamp,
}

/// Image files read for Markdown previews, kept while they do not change.
#[derive(Default)]
pub struct Files(HashMap<PathBuf, Loaded>);

impl Files {
    pub fn load(&mut self, path: &Path) -> Option<Loaded> {
        let stamp = DiskStamp::of(path)?;
        if let Some(l) = self.0.get(path).filter(|l| l.stamp == stamp) {
            return Some(l.clone());
        }
        let data = read(path).ok()?;
        let loaded = Loaded {
            hash: hash(&data),
            size: size(&data).ok()?,
            data: Arc::new(data),
            stamp,
        };
        if self.0.len() >= KEEP {
            self.0.clear();
        }
        self.0.insert(path.to_owned(), loaded.clone());
        Some(loaded)
    }
}

/// A short name for a version of some bytes.
pub fn hash(data: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    data.hash(&mut h);
    h.finish()
}

// ---- writing it -------------------------------------------------------------

/// `rows` (of `all`) of the picture.
fn crop(img: &Rgba, top: u16, rows: u16, all: u16) -> Rgba {
    let at = |r: u16| img.h * u32::from(r) / u32::from(all.max(1));
    let (a, b) = (at(top), at(top + rows).max(at(top) + 1).min(img.h));
    let line = img.w as usize * 4;
    Rgba {
        w: img.w,
        h: b - a,
        data: img.data[a as usize * line..b as usize * line].to_vec(),
    }
}

fn png_bytes(img: &Rgba) -> Vec<u8> {
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, img.w, img.h);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    e.set_compression(png::Compression::Fast);
    let ok = e
        .write_header()
        .and_then(|mut w| w.write_image_data(&img.data));
    debug_assert!(ok.is_ok());
    out
}

/// Where a picture is drawn: `rows` rows from row `top` of its `all` rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Part {
    pub cols: u16,
    pub top: u16,
    pub rows: u16,
    pub all: u16,
}

/// Send a picture's pixels to a Kitty-style terminal, undrawn.
pub fn kitty_send(out: &mut impl Write, p: &Picture) -> io::Result<()> {
    let data = crate::clip::base64(&png_bytes(&p.img));
    let mut chunks = data.as_bytes().chunks(4096).peekable();
    let mut first = format!("a=t,f=100,q=2,i={},", p.id);
    while let Some(c) = chunks.next() {
        let more = u8::from(chunks.peek().is_some());
        write!(out, "\x1b_G{first}m={more};")?;
        out.write_all(c)?;
        write!(out, "\x1b\\")?;
        first = String::new();
    }
    Ok(())
}

/// Draw at the cursor a part of a picture sent before, as `placement`.
pub fn kitty_place(
    out: &mut impl Write,
    p: &Picture,
    part: Part,
    placement: u32,
) -> io::Result<()> {
    let at = |r: u16| p.img.h * u32::from(r) / u32::from(part.all.max(1));
    let (y, end) = (at(part.top), at(part.top + part.rows));
    write!(
        out,
        "\x1b_Ga=p,q=2,C=1,i={},p={placement},x=0,y={y},w={},h={},c={},r={}\x1b\\",
        p.id,
        p.img.w,
        (end - y).max(1),
        part.cols,
        part.rows
    )
}

pub fn iterm(out: &mut impl Write, p: &Picture, part: Part) -> io::Result<()> {
    let data = png_bytes(&crop(&p.img, part.top, part.rows, part.all));
    write!(
        out,
        "\x1b]1337;File=inline=1;doNotMoveCursor=1;preserveAspectRatio=0;size={};width={};height={}:{}\x07",
        data.len(),
        part.cols,
        part.rows,
        crate::clip::base64(&data)
    )
}

/// Sixel with a fixed 6x7x6 palette and Floyd-Steinberg dithering.
pub fn sixel(out: &mut impl Write, p: &Picture, part: Part) -> io::Result<()> {
    const LEVELS: [i32; 3] = [6, 7, 6];
    let img = crop(&p.img, part.top, part.rows, part.all);
    let (w, h) = (img.w as usize, img.h as usize);
    let mut px: Vec<[i32; 3]> = img
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| [i32::from(c[0]), i32::from(c[1]), i32::from(c[2])])
        .collect();
    let mut index = vec![0usize; w * h];
    for y in 0..h {
        for x in 0..w {
            let old = px[y * w + x];
            let (mut i, mut err) = (0, [0; 3]);
            for c in 0..3 {
                let top = LEVELS[c] - 1;
                let level = (old[c].clamp(0, 255) * top + 127) / 255;
                err[c] = old[c] - level * 255 / top;
                i = i * LEVELS[c] + level;
            }
            index[y * w + x] = i as usize;
            let mut spread = |dx: isize, dy: usize, part: i32| {
                let nx = x as isize + dx;
                if (0..w as isize).contains(&nx) && y + dy < h {
                    let n = &mut px[(y + dy) * w + nx as usize];
                    for c in 0..3 {
                        n[c] += err[c] * part / 16;
                    }
                }
            };
            spread(1, 0, 7);
            spread(-1, 1, 3);
            spread(0, 1, 5);
            spread(1, 1, 1);
        }
    }
    let mut s = format!("\x1bP0;1;0q\"1;1;{w};{h}");
    let colours = (LEVELS[0] * LEVELS[1] * LEVELS[2]) as usize;
    let mut used = vec![false; colours];
    index.iter().for_each(|&i| used[i] = true);
    for (i, _) in used.iter().enumerate().filter(|u| *u.1) {
        let n = i as i32;
        let (b, rest) = (n % LEVELS[2], n / LEVELS[2]);
        let (g, r) = (rest % LEVELS[1], rest / LEVELS[1]);
        let pct = |v: i32, c: usize| v * 100 / (LEVELS[c] - 1);
        s.push_str(&format!("#{i};2;{};{};{}", pct(r, 0), pct(g, 1), pct(b, 2)));
    }
    for band in (0..h).step_by(6) {
        // The bits of each colour in this band.
        let mut rows: HashMap<usize, Vec<u8>> = HashMap::new();
        for bit in 0..6.min(h - band) {
            for x in 0..w {
                let i = index[(band + bit) * w + x];
                rows.entry(i).or_insert_with(|| vec![0; w])[x] |= 1 << bit;
            }
        }
        for (i, bits) in rows {
            s.push_str(&format!("#{i}"));
            for run in bits.chunk_by(|a, b| a == b) {
                let c = char::from(63 + run[0]);
                match run.len() {
                    n @ 1..=3 => s.extend(std::iter::repeat_n(c, n)),
                    n => s.push_str(&format!("!{n}{c}")),
                }
            }
            s.push('$');
        }
        s.push('-');
    }
    s.push_str("\x1b\\");
    out.write_all(s.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checker(w: u32, h: u32) -> Rgba {
        let data = (0..w * h)
            .flat_map(|i| match i % 2 {
                0 => [255, 0, 0, 255],
                _ => [0, 0, 255, 255],
            })
            .collect();
        Rgba { w, h, data }
    }

    #[test]
    fn pictures_decode_by_content_and_bad_ones_say_why() {
        let img = checker(4, 2);
        let png = png_bytes(&img);
        assert_eq!(size(&png), Ok((4, 2)));
        assert_eq!(scaled(&png, 4, 2, WHOLE).unwrap(), img);
        // Half the size: each pixel is the average of red and blue.
        let half = scaled(&png, 2, 1, WHOLE).unwrap();
        assert_eq!(&half.data[..4], &[127, 0, 127, 255]);
        for bad in [&png[..20], b"hello", b"", &[0xff, 0xd8, 0xff, 0xe0]] {
            assert!(size(bad).is_err());
        }
        if cfg!(feature = "svg-preview") {
            let svg = b"<svg xmlns='http://www.w3.org/2000/svg' width='8' height='4'>\
                <rect width='8' height='4' fill='#00ff00'/></svg>";
            assert_eq!(size(svg), Ok((8, 4)));
            assert_eq!(
                &scaled(svg, 2, 1, WHOLE).unwrap().data[..4],
                &[0, 255, 0, 255]
            );
        }
    }

    #[test]
    fn pictures_keep_their_shape_and_stay_in_their_box() {
        // (picture, cell, room) -> cells
        for (size, max, want) in [
            ((100, 100), (80, 24), (10, 5)),    // its own size
            ((2000, 1000), (80, 24), (80, 20)), // as wide as fits
            ((100, 4000), (80, 24), (1, 24)),   // as tall as fits
        ] {
            assert_eq!(fit_inline(size, (10, 20), max), want, "{size:?}");
        }
        assert_eq!(
            fit((10, 10), (10, 20), (80, 24), 1.0),
            (48, 24),
            "grows to fit"
        );
    }

    #[test]
    fn every_protocol_writes_the_visible_part() {
        let p = Picture {
            id: 7,
            img: checker(12, 24),
        };
        let part = Part {
            cols: 6,
            top: 1,
            rows: 2,
            all: 4,
        };
        let write = |f: &dyn Fn(&mut Vec<u8>) -> io::Result<()>| {
            let mut v = Vec::new();
            f(&mut v).unwrap();
            String::from_utf8(v).unwrap()
        };
        let sent = write(&|v| kitty_send(v, &p));
        assert!(sent.starts_with("\x1b_Ga=t,f=100,q=2,i=7,m=0;") && sent.ends_with("\x1b\\"));
        let placed = write(&|v| kitty_place(v, &p, part, 3));
        assert!(
            placed.contains("i=7,p=3,x=0,y=6,w=12,h=12,c=6,r=2"),
            "{placed:?}"
        );
        assert!(write(&|v| iterm(v, &p, part)).contains("width=6;height=2:"));
        let six = write(&|v| sixel(v, &p, part));
        assert!(six.starts_with("\x1bP0;1;0q\"1;1;12;12#"), "{six:?}");
        assert_eq!(six.matches('-').count(), 2, "12 rows are two bands");
        // Pure red and blue are in the palette: two colours, no noise.
        assert_eq!(six.matches(";2;").count(), 2);
    }
}
