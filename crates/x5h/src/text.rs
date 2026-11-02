//! Text rendering with an embedded 8×8 bitmap font.

use font8x8::UnicodeFonts;

use crate::bitmap::Bitmap;

#[derive(Debug, Clone)]
pub struct TextOptions {
    /// Integer scale factor for the 8×8 glyphs.
    pub scale: u32,
    /// Blank dot rows between lines.
    pub line_gap: u32,
    /// Left/right margin in dots.
    pub margin: u16,
    /// Top/bottom margin in dots.
    pub margin_v: u16,
    /// Black text on white, or reversed.
    pub invert: bool,
}

impl Default for TextOptions {
    fn default() -> Self {
        Self {
            scale: 2,
            line_gap: 4,
            margin: 8,
            margin_v: 4,
            invert: false,
        }
    }
}

/// Fold characters the 8×8 font lacks (accents, Spanish punctuation) onto ASCII.
pub fn transliterate(c: char) -> char {
    match c {
        'á' | 'à' | 'ä' | 'â' | 'ã' | 'å' | 'Á' | 'À' | 'Ä' | 'Â' | 'Ã' | 'Å' => 'a',
        'é' | 'è' | 'ë' | 'ê' | 'É' | 'È' | 'Ë' | 'Ê' => 'e',
        'í' | 'ì' | 'ï' | 'î' | 'Í' | 'Ì' | 'Ï' | 'Î' => 'i',
        'ó' | 'ò' | 'ö' | 'ô' | 'õ' | 'Ó' | 'Ò' | 'Ö' | 'Ô' | 'Õ' => 'o',
        'ú' | 'ù' | 'ü' | 'û' | 'Ú' | 'Ù' | 'Ü' | 'Û' => 'u',
        'ñ' | 'Ñ' => 'n',
        'ç' | 'Ç' => 'c',
        '¿' => '?',
        '¡' => '!',
        '«' | '»' => '"',
        '“' | '”' => '"',
        '‘' | '’' => '\'',
        '–' | '—' => '-',
        '…' => '.',
        '·' => '.',
        '€' => 'E',
        other => other,
    }
}

fn glyph(c: char) -> [u8; 8] {
    let c = transliterate(c);
    font8x8::BASIC_FONTS
        .get(c)
        .or_else(|| font8x8::BASIC_FONTS.get('?'))
        .unwrap_or([0xFF, 0x81, 0x81, 0x81, 0x81, 0x81, 0x81, 0xFF])
}

/// Greedy word wrap to `max_chars` columns.
fn wrap(text: &str, max_chars: usize) -> Vec<String> {
    let max_chars = max_chars.max(1);
    let mut lines = Vec::new();
    for raw_line in text.split('\n') {
        let mut current = String::new();
        for word in raw_line.split_whitespace() {
            let mut word = word.to_string();
            while word.chars().count() > max_chars {
                let head: String = word.chars().take(max_chars).collect();
                if !current.is_empty() {
                    lines.push(std::mem::take(&mut current));
                }
                lines.push(head);
                word = word.chars().skip(max_chars).collect();
            }
            if current.is_empty() {
                current = word;
            } else if current.chars().count() + 1 + word.chars().count() <= max_chars {
                current.push(' ');
                current.push_str(&word);
            } else {
                lines.push(std::mem::take(&mut current));
                current = word;
            }
        }
        lines.push(current);
    }
    while lines.len() > 1 && lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines
}

/// Render wrapped text into a bitmap of `width` dots.
pub fn render_text(text: &str, width: u16, opts: &TextOptions) -> Bitmap {
    let scale = opts.scale.clamp(1, 6) as u16;
    let cell_w = 8 * scale;
    let cell_h = 8 * scale + opts.line_gap as u16;
    let usable = width.saturating_sub(opts.margin.saturating_mul(2));
    let max_chars = (usable / cell_w).max(1) as usize;

    let lines = wrap(text, max_chars);
    let frame_h = opts.margin_v.saturating_mul(2);
    let mut bm = Bitmap::white(width, frame_h + (lines.len() as u16) * cell_h);

    let mut y = opts.margin_v;
    for line in lines {
        let mut x = opts.margin;
        for ch in line.chars() {
            let rows = glyph(ch);
            for (row, bits) in rows.iter().enumerate() {
                for col in 0..8u16 {
                    if bits & (1 << col) != 0 {
                        bm.fill_rect(
                            x + col * scale,
                            y + row as u16 * scale,
                            scale,
                            scale,
                            true,
                        );
                    }
                }
            }
            x += cell_w;
            if x + cell_w > width {
                break;
            }
        }
        y += cell_h;
    }

    if opts.invert {
        bm.invert();
    }
    bm
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_long_lines() {
        let lines = wrap("uno dos tres cuatro cinco seis", 8);
        assert!(lines.len() > 1);
        assert!(lines.iter().all(|l| l.chars().count() <= 8));
    }

    #[test]
    fn renders_something_black() {
        let bm = render_text("hola", 384, &TextOptions::default());
        assert!(bm.pixels.iter().any(|&p| p != 0));
    }

    #[test]
    fn transliterates_accents() {
        assert_eq!(transliterate('á'), 'a');
        assert_eq!(transliterate('ñ'), 'n');
    }
}
