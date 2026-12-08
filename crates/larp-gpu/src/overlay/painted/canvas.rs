// Ported from the author's own panel (crates/darner-gpu/src/host/blend.rs, their Darner branch).
//! Our F3 panel as the user drew it: two translucent bars over the picture, Windows'
//! own fonts (Segoe UI, and a narrow Bahnschrift where asked for, smoothed), drawn into a premultiplied RGBA picture on the processor and
//! blended over the swap chain's buffer by a small pixel program (the panel of `hud.rs` used to
//! be copied over the picture, which cannot be translucent).

use std::cell::RefCell;

/// How much larger the figures (Bahnschrift) are drawn than the size asked.
pub(crate) const FIGURES: f32 = 1.18;

/// A premultiplied RGBA picture (bytes R, G, B, A).
pub(crate) struct Canvas {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
    /// The face of the texts from here on.
    pub face: Face,
    /// The layout's scale (pixels a reference unit): figures up to 21 units are drawn larger.
    pub k: f32,
}

/// A text's face: Segoe UI, or Windows' own Bahnschrift, semibold and a little narrow (Segoe UI
/// where Windows has not got it).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum Face {
    #[default]
    Plain,
    Names,
}

impl Face {
    /// The name Windows knows it by, and gives back.
    fn name(self) -> &'static str {
        match self {
            Face::Plain => "Verdana",
            Face::Names => "Bahnschrift SemiBold Condensed",
        }
    }
}

/// Horizontal placement of a text.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Align {
    Left,
    Right,
    Center,
}

impl Canvas {
    pub fn new(w: u32, h: u32) -> Canvas {
        Canvas {
            w,
            h,
            px: vec![0; (w * h * 4) as usize],
            face: Face::Plain,
            k: 1.0,
        }
    }

    /// `color` at `alpha` over what is there, at one pixel.
    fn put(&mut self, x: i32, y: i32, [r, g, b]: [u8; 3], alpha: f32) {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 || alpha <= 0.0 {
            return;
        }
        let a = alpha.min(1.0);
        let i = ((y as u32 * self.w + x as u32) * 4) as usize;
        let keep = 1.0 - a;
        let p = &mut self.px[i..i + 4];
        p[0] = (f32::from(r) * a + f32::from(p[0]) * keep).round() as u8;
        p[1] = (f32::from(g) * a + f32::from(p[1]) * keep).round() as u8;
        p[2] = (f32::from(b) * a + f32::from(p[2]) * keep).round() as u8;
        p[3] = (255.0 * a + f32::from(p[3]) * keep).round() as u8;
    }

    /// A rectangle of `color` at `alpha` (floating coordinates, rounded).
    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: [u8; 3], alpha: f32) {
        let (x0, y0) = (x.round() as i32, y.round() as i32);
        let (x1, y1) = (
            (x + w).round().max(x0 as f32 + 1.0) as i32,
            (y + h).round().max(y0 as f32 + 1.0) as i32,
        );
        let left = x0.clamp(0, self.w as i32) as usize;
        let right = x1.clamp(0, self.w as i32) as usize;
        if left >= right || alpha <= 0.0 { return; }
        let a = alpha.min(1.0);
        let source = [color[0], color[1], color[2], 255].map(|v| f32::from(v) * a);
        let clear = source.map(|v| v.round() as u8);
        for yy in y0.max(0)..y1.min(self.h as i32) {
            let at = yy as usize * self.w as usize;
            let (row, _) = self.px[(at + left) * 4..(at + right) * 4].as_chunks_mut::<4>();
            for p in row {
                if *p == [0; 4] || a == 1.0 {
                    *p = clear;
                } else {
                    *p = std::array::from_fn(|i| (source[i] + f32::from(p[i]) * (1.0 - a)).round() as u8);
                }
            }
        }
    }

    /// The outline of a box with rounded corners, `thick` wide inside its edge.
    #[allow(clippy::too_many_arguments)]
    pub fn round_outline(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        thick: f32,
        color: [u8; 3],
    ) {
        let (x, y, w, h) = (x.round(), y.round(), w.round(), h.round());
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        for yy in y as i32..(y + h) as i32 {
            for xx in x as i32..(x + w) as i32 {
                // The pixel middle's distance outside the rounded box (negative inside).
                let dx = (xx as f32 + 0.5 - cx).abs() - (w / 2.0 - radius);
                let dy = (yy as f32 + 0.5 - cy).abs() - (h / 2.0 - radius);
                let out = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius;
                let cover = (0.5 - out).min(out + thick + 0.5).clamp(0.0, 1.0);
                if cover > 0.0 {
                    self.put(xx, yy, color, cover);
                }
            }
        }
    }

    /// `text` in Segoe UI of `size` pixels and `weight` (400 normal, 600 semibold, 700 bold),
    /// its cell's top at `y`; returns its width.
    #[allow(clippy::too_many_arguments)]
    pub fn text(
        &mut self,
        x: f32,
        y: f32,
        size: f32,
        weight: i32,
        color: [u8; 3],
        alpha: f32,
        align: Align,
        text: &str,
    ) -> f32 {
        // (Bahnschrift's condensed figures look smaller than Verdana's labels at one size.)
        let size = if weight >= 600 && size <= 18.0 * self.k {
            size * FIGURES
        } else {
            size
        };
        let Some(found) = GDI.with(|g| {
            let mut g = g.borrow_mut();
            let g = g.get_or_insert_with(Gdi::new);
            // (As the settings menu: figures and headings in Bahnschrift, the rest in Verdana.)
            g.choose(if weight >= 600 {
                Face::Names
            } else {
                self.face
            });
            g.cached(size, weight, text)
        }) else {
            return 0.0;
        };
        let (w, h, mask) = (found.0, found.1, &found.2);
        let x0 = match align {
            Align::Left => x,
            Align::Right => x - w as f32,
            Align::Center => x - w as f32 / 2.0,
        }
        .round() as i32;
        // (Bahnschrift's letters sit higher in their cell: the same middle as Segoe UI's.)
        let lower = if narrow_here(if weight >= 600 {
            Face::Names
        } else {
            self.face
        }) {
            size * 0.08
        } else {
            0.0
        };
        let y0 = (y + lower).round() as i32;
        // A dark halo first (below and to the right, and a lighter one on the other sides), so that
        // small text reads over a bright picture and over a grey one (no backdrop).
        let off = (size / 14.0).round().max(1.0) as i32;
        for (dx, dy, c, a, table) in [
            (off, off, [0u8, 0, 0], 0.80 * alpha, 0),
            (off, 0, [0u8, 0, 0], 0.55 * alpha, 1),
            (0, off, [0u8, 0, 0], 0.55 * alpha, 1),
            (-off, 0, [0u8, 0, 0], 0.30 * alpha, 2),
            (0, -off, [0u8, 0, 0], 0.30 * alpha, 2),
            (0, 0, color, alpha, 3),
        ] {
            if alpha == 1.0 && table < 3 {
                self.black_halo(x0 + dx, y0 + dy, w, h, mask, table);
                continue;
            }
            for yy in 0..h {
                for xx in 0..w {
                    let m = mask[(yy * w + xx) as usize];
                    if m > 0 {
                        self.put(
                            x0 + xx as i32 + dx,
                            y0 + yy as i32 + dy,
                            c,
                            a * f32::from(m) / 255.0,
                        );
                    }
                }
            }
        }
        w as f32
    }

    /// Blend one black halo pass. Each byte lookup uses the same rounded
    /// source-over expression as put(), indexed by coverage and destination.
    fn black_halo(&mut self, x: i32, y: i32, w: u32, h: u32, mask: &[u8], pass: usize) {
        type Tables = Vec<([u8; 256], [u8; 256])>;
        static TABLES: std::sync::OnceLock<[Tables; 3]> = std::sync::OnceLock::new();
        let tables = &TABLES.get_or_init(|| [0.80_f32, 0.55, 0.30].map(|opacity| {
            (0..256).map(|coverage| {
                let a = opacity * f32::from(coverage as u8) / 255.0;
                let dst = |d: usize| d as f32 * (1.0 - a);
                (std::array::from_fn(|d| dst(d).round() as u8),
                 std::array::from_fn(|d| (255.0 * a + dst(d)).round() as u8))
            }).collect()
        }))[pass];
        let left = (-x).clamp(0, w as i32) as usize;
        let right = (self.w as i32 - x).clamp(0, w as i32) as usize;
        if left >= right { return; }
        for yy in (-y).clamp(0, h as i32)..(self.h as i32 - y).clamp(0, h as i32) {
            let at = yy as usize * w as usize;
            let start = ((y + yy) as usize * self.w as usize + (x + left as i32) as usize) * 4;
            let row = &mut self.px[start..start + (right - left) * 4];
            for (p, &m) in row.chunks_exact_mut(4).zip(&mask[at + left..at + right]) {
                if m != 0 {
                    let (rgb, alpha) = &tables[m as usize];
                    for c in &mut p[..3] { *c = rgb[*c as usize]; }
                    p[3] = alpha[p[3] as usize];
                }
            }
        }
    }

    /// The width `text` would take.
    pub fn measure(&self, size: f32, weight: i32, text: &str) -> f32 {
        let size = if weight >= 600 && size <= 18.0 * self.k {
            size * FIGURES
        } else {
            size
        };
        GDI.with(|g| {
            let mut g = g.borrow_mut();
            let g = g.get_or_insert_with(Gdi::new);
            // (As the settings menu: figures and headings in Bahnschrift, the rest in Verdana.)
            g.choose(if weight >= 600 {
                Face::Names
            } else {
                self.face
            });
            g.measure(size, weight, text)
        }) as f32
    }
}

/// Whether this thread's GDI draws `face` in one of Bahnschrift's.
fn narrow_here(face: Face) -> bool {
    face != Face::Plain
        && GDI.with(|g| {
            g.borrow()
                .as_ref()
                .is_some_and(|g| g.found.get(&face) == Some(&true))
        })
}

fn is_digit(unit: u16) -> bool {
    (u16::from(b'0')..=u16::from(b'9')).contains(&unit)
}

/// Whether a text is laid out digit by digit: the figures' face (Bahnschrift) has digits of
/// different widths (the labels' does not). (Not with a surrogate pair, which must not be split.)
fn tabular(weight: i32, wide: &[u16]) -> bool {
    weight >= 600
        && wide.iter().any(|&u| is_digit(u))
        && !wide.iter().any(|u| (0xD800..0xE000).contains(u))
}

thread_local! {
    static GDI: RefCell<Option<Gdi>> = const { RefCell::new(None) };
}

/// A memory device context with a 32-bit picture to draw text into, and the fonts made so far.
struct Gdi {
    dc: windows_sys::Win32::Graphics::Gdi::HDC,
    bits: *mut u8,
    bitmap: windows_sys::Win32::Graphics::Gdi::HBITMAP,
    bw: u32,
    bh: u32,
    fonts: Vec<((Face, u32, i32), windows_sys::Win32::Graphics::Gdi::HFONT)>,
    /// The face of the texts now, and which of the narrow ones Windows has (each asked once).
    face: Face,
    found: std::collections::HashMap<Face, bool>,
    /// Texts drawn before (labels repeat every picture; numbers often do).
    cache: std::collections::HashMap<(Face, u32, i32, String), std::rc::Rc<(u32, u32, Vec<u8>)>>,
}

impl Drop for Gdi {
    /// The painting thread ends with its panel: what it made is given back.
    fn drop(&mut self) {
        use windows_sys::Win32::Graphics::Gdi::{DeleteDC, DeleteObject};
        // SAFETY: our DC, deleted first so that nothing of ours is selected into a live one,
        // then the bitmap and the fonts we made; none is used after.
        unsafe {
            DeleteDC(self.dc);
            DeleteObject(self.bitmap);
            for &(_, font) in &self.fonts {
                DeleteObject(font);
            }
        }
    }
}

impl Gdi {
    fn new() -> Gdi {
        use windows_sys::Win32::Graphics::Gdi::*;
        let (bw, bh) = (4096u32, 512u32);
        // SAFETY: a memory DC and a DIB section of our own, selected into it for the run.
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = bw as i32;
            bi.bmiHeader.biHeight = -(bh as i32);
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB;
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            SelectObject(dc, bmp);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, 0x00FF_FFFF);
            Gdi {
                dc,
                bits: bits.cast(),
                bitmap: bmp,
                bw,
                bh,
                fonts: Vec::new(),
                face: Face::Plain,
                found: std::collections::HashMap::new(),
                cache: std::collections::HashMap::new(),
            }
        }
    }

    /// The face for the texts from here on: `face` if Windows gives it (it gives another for a
    /// name it has not got, which is asked back), else Segoe UI.
    fn choose(&mut self, face: Face) {
        use windows_sys::Win32::Graphics::Gdi::GetTextFaceW;
        if face != Face::Plain && !self.found.contains_key(&face) {
            self.face = face;
            self.font(20.0, 400);
            let mut name = [0u16; 64];
            // SAFETY: our DC, with the font just selected; the buffer and its length.
            let n = unsafe { GetTextFaceW(self.dc, name.len() as i32, name.as_mut_ptr()) };
            let got = String::from_utf16_lossy(&name[..(n.max(0) as usize).min(name.len())]);
            self.found
                .insert(face, got.trim_end_matches('\0') == face.name());
        }
        let here = self.found.get(&face) == Some(&true);
        self.face = if here { face } else { Face::Plain };
    }

    fn font(&mut self, size: f32, weight: i32) {
        use windows_sys::Win32::Graphics::Gdi::*;
        let key = (self.face, size.round() as u32, weight);
        let font = match self.fonts.iter().find(|f| f.0 == key) {
            Some(f) => f.1,
            None => {
                let face: Vec<u16> = self.face.name().encode_utf16().chain([0]).collect();
                // SAFETY: a plain font creation; kept for the run.
                let f = unsafe {
                    CreateFontW(
                        -(key.1 as i32),
                        0,
                        0,
                        0,
                        weight,
                        0,
                        0,
                        0,
                        u32::from(DEFAULT_CHARSET),
                        u32::from(OUT_TT_PRECIS),
                        u32::from(CLIP_DEFAULT_PRECIS),
                        u32::from(ANTIALIASED_QUALITY),
                        u32::from(VARIABLE_PITCH | FF_SWISS),
                        face.as_ptr(),
                    )
                };
                self.fonts.push((key, f));
                f
            }
        };
        // SAFETY: our DC and a font of ours.
        unsafe { SelectObject(self.dc, font) };
    }

    fn measure(&mut self, size: f32, weight: i32, text: &str) -> u32 {
        use windows_sys::Win32::Graphics::Gdi::GetTextExtentPoint32W;
        let times = self.times(size);
        self.font(size.round() * times as f32, weight);
        let wide: Vec<u16> = text.encode_utf16().collect();
        if tabular(weight, &wide) {
            return self.places(&wide).1.div_ceil(times);
        }
        let mut sz = windows_sys::Win32::Foundation::SIZE::default();
        // SAFETY: our DC; the string and its length.
        unsafe { GetTextExtentPoint32W(self.dc, wide.as_ptr(), wide.len() as i32, &mut sz) };
        (sz.cx.max(0) as u32).div_ceil(times)
    }

    /// How many times as large a text of `size` is drawn before it is brought down: GDI fits
    /// small letters to the pixels, which opened holes in words ("Tem p"); drawn large and
    /// averaged down they keep their shapes. Less for a text too tall for the picture.
    fn times(&self, size: f32) -> u32 {
        (self.bh / (size.round().max(1.0) as u32 * 2)).clamp(1, 4)
    }

    /// Where each character of `wide` goes in the font selected when every digit takes the same
    /// room (a narrower one in its middle), and the whole width: a live figure
    /// keeps its size and place as it changes.
    fn places(&self, wide: &[u16]) -> (Vec<i32>, u32) {
        use windows_sys::Win32::Graphics::Gdi::GetTextExtentPoint32W;
        let width = |unit: u16| {
            let mut sz = windows_sys::Win32::Foundation::SIZE::default();
            // SAFETY: our DC; one character.
            unsafe { GetTextExtentPoint32W(self.dc, &unit, 1, &mut sz) };
            sz.cx.max(0)
        };
        let cell = (u16::from(b'0')..=u16::from(b'9'))
            .map(width)
            .max()
            .unwrap_or(0);
        let mut x = 0;
        let places = wide
            .iter()
            .map(|&unit| {
                let own = width(unit);
                let room = if is_digit(unit) { cell } else { own };
                let at = x + (room - own) / 2;
                x += room;
                at
            })
            .collect();
        (places, x.max(0) as u32)
    }

    /// [`Gdi::draw`], kept: a text drawn before is not drawn again.
    fn cached(
        &mut self,
        size: f32,
        weight: i32,
        text: &str,
    ) -> Option<std::rc::Rc<(u32, u32, Vec<u8>)>> {
        let key = (
            self.face,
            (size * 4.0).round() as u32,
            weight,
            text.to_owned(),
        );
        if let Some(found) = self.cache.get(&key) {
            return Some(found.clone());
        }
        if self.cache.len() > 2000 {
            self.cache.clear();
        }
        let made = std::rc::Rc::new(self.draw(size, weight, text)?);
        self.cache.insert(key, made.clone());
        Some(made)
    }

    /// The text's coverage, one byte a pixel: (width, height, mask).
    fn draw(&mut self, size: f32, weight: i32, text: &str) -> Option<(u32, u32, Vec<u8>)> {
        use windows_sys::Win32::Graphics::Gdi::*;
        if self.dc.is_null() || self.bits.is_null() || text.is_empty() {
            return None;
        }
        let times = self.times(size);
        self.font(size.round() * times as f32, weight);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut sz = windows_sys::Win32::Foundation::SIZE::default();
        // SAFETY: our DC, its DIB's memory (bw x bh x 4 bytes), the string and its length.
        unsafe {
            GetTextExtentPoint32W(self.dc, wide.as_ptr(), wide.len() as i32, &mut sz);
            let places =
                tabular(weight, &wide).then(|| self.places(&wide));
            if let Some((_, total)) = &places {
                sz.cx = *total as i32;
            }
            // The picture's size once brought down (a little room right and under for what
            // reaches past the text's own), and the large one that gives it.
            let (w, h) = (
                ((sz.cx.max(1) as u32).div_ceil(times) + 4).min(self.bw / times),
                ((sz.cy.max(1) as u32).div_ceil(times) + 2).min(self.bh / times),
            );
            let (lw, lh) = (w * times, h * times);
            for row in 0..lh {
                std::ptr::write_bytes(
                    self.bits.add((row * self.bw * 4) as usize),
                    0,
                    (lw * 4) as usize,
                );
            }
            if let Some((places, _)) = &places {
                for (unit, &at) in wide.iter().zip(places) {
                    TextOutW(self.dc, at, 0, unit, 1);
                }
            } else {
                TextOutW(self.dc, 0, 0, wide.as_ptr(), wide.len() as i32);
            }
            GdiFlush();
            let mut sum = vec![0u32; (w * h) as usize];
            for row in 0..lh {
                for col in 0..lw {
                    let p = self.bits.add(((row * self.bw + col) * 4) as usize);
                    let cover = (*p).max(*p.add(1)).max(*p.add(2));
                    sum[((row / times) * w + col / times) as usize] += u32::from(cover);
                }
            }
            // (Thin strokes averaged down look faint: lifted a little.)
            let whole = (times * times * 255) as f32;
            let mask = sum
                .iter()
                .map(|&v| ((v as f32 / whole).powf(0.8) * 255.0).round() as u8)
                .collect();
            Some((w, h, mask))
        }
    }
}

#[test]
fn black_halo_matches_source_over_for_every_byte() {
    // Each row has one coverage and every destination byte, including alpha.
    let mut before = Canvas::new(256, 256);
    let mut mask = Vec::with_capacity(256 * 256);
    for (i, p) in before.px.chunks_exact_mut(4).enumerate() {
        p.fill((i % 256) as u8);
        mask.push((i / 256) as u8);
    }
    for (pass, opacity) in [0.80, 0.55, 0.30].into_iter().enumerate() {
        let mut fast = Canvas::new(256, 256);
        fast.px.copy_from_slice(&before.px);
        let mut plain = Canvas::new(256, 256);
        plain.px.copy_from_slice(&before.px);
        fast.black_halo(0, 0, 256, 256, &mask, pass);
        for (i, &coverage) in mask.iter().enumerate() {
            plain.put((i % 256) as i32, (i / 256) as i32, [0; 3], opacity * f32::from(coverage) / 255.0);
        }
        assert_eq!(fast.px, plain.px);
    }
}

#[test]
fn clipped_rect_matches_pixel_blending() {
    let mut actual = Canvas::new(8, 8);
    let mut expected = Canvas::new(8, 8);
    for (x, y, w, h, opacity) in [(-2, 1, 8, 5, 0.3), (3, -1, 8, 7, 0.85), (1, 5, 3, 5, 1.0)] {
        let color = [32, 174, 255];
        actual.rect(x as f32, y as f32, w as f32, h as f32, color, opacity);
        for yy in y..y+h {
            for xx in x..x+w {
                expected.put(xx, yy, color, opacity);
            }
        }
        assert_eq!(actual.px, expected.px);
    }
}
