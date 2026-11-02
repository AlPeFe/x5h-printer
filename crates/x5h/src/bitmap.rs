//! Monochrome bitmap handling: 1 = black dot, 0 = white.

use crate::error::{Error, Result};

/// Which algorithm turns grayscale into 1-bit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Dither {
    /// Simple luminance threshold.
    Threshold,
    /// Floyd–Steinberg error diffusion (best for photos).
    #[default]
    FloydSteinberg,
}

impl Dither {
    pub fn parse(value: &str) -> Self {
        match value.to_ascii_lowercase().as_str() {
            "threshold" | "umbral" => Dither::Threshold,
            _ => Dither::FloydSteinberg,
        }
    }
}

/// A 1-bit raster held as one byte per pixel for a direct port of the
/// reference encoder (384×N pixels is small enough that this stays cheap).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bitmap {
    pub width: u16,
    pub height: u16,
    pub pixels: Vec<u8>,
}

impl Bitmap {
    pub fn new(width: u16, height: u16, value: u8) -> Self {
        let value = u8::from(value != 0);
        Self {
            width,
            height,
            pixels: vec![value; width as usize * height as usize],
        }
    }

    pub fn white(width: u16, height: u16) -> Self {
        Self::new(width, height, 0)
    }

    pub fn black(width: u16, height: u16) -> Self {
        Self::new(width, height, 1)
    }

    pub fn row(&self, row: usize) -> &[u8] {
        let start = row * self.width as usize;
        &self.pixels[start..start + self.width as usize]
    }

    pub fn get(&self, x: u16, y: u16) -> bool {
        if x >= self.width || y >= self.height {
            return false;
        }
        self.pixels[y as usize * self.width as usize + x as usize] != 0
    }

    pub fn set(&mut self, x: u16, y: u16, black: bool) {
        if x < self.width && y < self.height {
            self.pixels[y as usize * self.width as usize + x as usize] = u8::from(black);
        }
    }

    pub fn fill_rect(&mut self, x: u16, y: u16, w: u16, h: u16, black: bool) {
        for yy in y..y.saturating_add(h).min(self.height) {
            for xx in x..x.saturating_add(w).min(self.width) {
                self.set(xx, yy, black);
            }
        }
    }

    pub fn invert(&mut self) {
        for px in &mut self.pixels {
            *px = u8::from(*px == 0);
        }
    }

    /// Rotate 90° clockwise.
    pub fn rotated90(&self) -> Bitmap {
        let mut out = Bitmap::white(self.height, self.width);
        for y in 0..self.height {
            for x in 0..self.width {
                out.set(self.height - 1 - y, x, self.get(x, y));
            }
        }
        out
    }

    /// Center on a canvas of `width`, cropping symmetrically when wider.
    pub fn centered(&self, width: u16) -> Bitmap {
        if self.width == width {
            return self.clone();
        }
        let mut out = Bitmap::white(width, self.height);
        let offset = (width as i32 - self.width as i32) / 2;
        for y in 0..self.height {
            for x in 0..self.width {
                let tx = x as i32 + offset;
                if tx >= 0 && tx < width as i32 {
                    out.set(tx as u16, y, self.get(x, y));
                }
            }
        }
        out
    }

    /// Drop trailing all-white rows, keeping at least one row.
    pub fn trimmed_bottom(&self) -> Bitmap {
        let mut height = self.height;
        while height > 1 && self.row(height as usize - 1).iter().all(|&p| p == 0) {
            height -= 1;
        }
        let mut out = self.clone();
        out.pixels.truncate(height as usize * self.width as usize);
        out.height = height;
        out
    }

    /// Stack another bitmap below this one.
    pub fn stacked(&self, other: &Bitmap) -> Bitmap {
        let width = self.width.max(other.width);
        let mut out = Bitmap::white(width, self.height + other.height);
        out.blit(self, 0, 0);
        out.blit(other, 0, self.height);
        out
    }

    pub fn blit(&mut self, src: &Bitmap, dx: u16, dy: u16) {
        for y in 0..src.height {
            for x in 0..src.width {
                if src.get(x, y) {
                    self.set(dx.saturating_add(x), dy.saturating_add(y), true);
                }
            }
        }
    }

    /// Convert grayscale pixels (row-major, 8 bpp) into a dithered bitmap.
    pub fn from_luma(
        width: u16,
        height: u16,
        luma: &[u8],
        dither: Dither,
        invert: bool,
    ) -> Bitmap {
        let mut bitmap = Bitmap::white(width, height);
        match dither {
            Dither::Threshold => {
                for (i, px) in luma.iter().take(width as usize * height as usize).enumerate() {
                    let dark = if invert { *px > 127 } else { *px < 128 };
                    bitmap.pixels[i] = u8::from(dark);
                }
            }
            Dither::FloydSteinberg => {
                let w = width as usize;
                let h = height as usize;
                let mut buf: Vec<f32> = luma
                    .iter()
                    .take(w * h)
                    .map(|&v| {
                        let v = f32::from(if invert { 255 - v } else { v });
                        v
                    })
                    .collect();
                for y in 0..h {
                    for x in 0..w {
                        let idx = y * w + x;
                        let old = buf[idx];
                        let new = if old < 128.0 { 0.0 } else { 255.0 };
                        bitmap.pixels[idx] = u8::from(new == 0.0);
                        let err = old - new;
                        if x + 1 < w {
                            buf[idx + 1] += err * 7.0 / 16.0;
                        }
                        if y + 1 < h {
                            if x > 0 {
                                buf[idx + w - 1] += err * 3.0 / 16.0;
                            }
                            buf[idx + w] += err * 5.0 / 16.0;
                            if x + 1 < w {
                                buf[idx + w + 1] += err * 1.0 / 16.0;
                            }
                        }
                    }
                }
            }
        }
        bitmap
    }

    /// Decode an image file (PNG/JPEG/…) and fit it to `width` dots.
    pub fn from_image_bytes(
        bytes: &[u8],
        width: u16,
        dither: Dither,
        invert: bool,
    ) -> Result<Bitmap> {
        let img = image::load_from_memory(bytes)?;
        let luma = img.to_luma8();
        let (src_w, src_h) = luma.dimensions();
        if src_w == 0 || src_h == 0 {
            return Err(Error::Config("imagen vacía".into()));
        }
        let target_w = u32::from(width);
        let target_h = ((f64::from(src_h) * f64::from(target_w) / f64::from(src_w)).round() as u32)
            .clamp(1, 65535);
        let resized = image::imageops::resize(
            &luma,
            target_w,
            target_h,
            image::imageops::FilterType::Lanczos3,
        );
        Ok(Bitmap::from_luma(
            target_w as u16,
            target_h as u16,
            resized.as_raw(),
            dither,
            invert,
        ))
    }

    /// Render back to a 1:1 PNG (dots preserved) for previewing.
    pub fn to_png(&self, scale: u32) -> Result<Vec<u8>> {
        let scale = scale.clamp(1, 8);
        let w = u32::from(self.width) * scale;
        let h = u32::from(self.height) * scale;
        let mut buf = image::GrayImage::new(w, h);
        for y in 0..self.height {
            for x in 0..self.width {
                let value = if self.get(x, y) { 0u8 } else { 255u8 };
                for sy in 0..scale {
                    for sx in 0..scale {
                        buf.put_pixel(x as u32 * scale + sx, y as u32 * scale + sy, image::Luma([value]));
                    }
                }
            }
        }
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageLuma8(buf)
            .write_to(&mut out, image::ImageFormat::Png)
            .map_err(|e| Error::Image(e.to_string()))?;
        Ok(out.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_moves_corner() {
        let mut bm = Bitmap::white(4, 2);
        bm.set(0, 0, true);
        let r = bm.rotated90();
        assert_eq!(r.width, 2);
        assert_eq!(r.height, 4);
        assert!(r.get(1, 0));
    }

    #[test]
    fn threshold_splits_at_midpoint() {
        let bm = Bitmap::from_luma(4, 1, &[0, 127, 128, 255], Dither::Threshold, false);
        assert_eq!(bm.pixels, vec![1, 1, 0, 0]);
    }
}
