use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::sync::{Arc, Mutex, OnceLock};

use ab_glyph::{Font, FontRef, PxScale, ScaleFont, point};
use image::{DynamicImage, ImageFormat, ImageReader, Limits, Rgba, RgbaImage};
use unicode_normalization::UnicodeNormalization;

pub const MAX_IMAGE_WIDTH: u32 = 8192;
pub const MAX_IMAGE_HEIGHT: u32 = 8192;
pub const MAX_IMAGE_ALLOC_BYTES: u64 = 67_108_864; // 64 MiB
pub const THUMB_MAX_EDGE: u32 = 480;
const MAX_ISOBMFF_DEPTH: usize = 16;

#[derive(Debug, Clone)]
pub struct ProcessedImage {
    pub mime_type: &'static str,
    pub ext: &'static str,
    pub width: i32,
    pub height: i32,
    pub thumb_bytes: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaError {
    UnsupportedFormat,
    InvalidImage,
}

pub fn detect_image_magic_mime(buf: &[u8]) -> Option<&'static str> {
    if buf.len() >= 3 && buf[0] == 0xFF && buf[1] == 0xD8 && buf[2] == 0xFF {
        return Some("image/jpeg");
    }
    if buf.len() >= 8 && &buf[..8] == b"\x89PNG\r\n\x1a\n" {
        return Some("image/png");
    }
    if buf.len() >= 12 && &buf[..4] == b"RIFF" && &buf[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if buf.len() >= 6 && (&buf[..6] == b"GIF87a" || &buf[..6] == b"GIF89a") {
        return Some("image/gif");
    }
    if is_avif_ftyp(buf) {
        return Some("image/avif");
    }
    None
}

fn is_avif_ftyp(buf: &[u8]) -> bool {
    if buf.len() < 16 || &buf[4..8] != b"ftyp" {
        return false;
    }
    let box_size = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    if box_size < 16 || box_size > buf.len() {
        return false;
    }
    let major_brand = &buf[8..12];
    if major_brand == b"avif" || major_brand == b"avis" {
        return true;
    }
    buf[16..box_size]
        .chunks_exact(4)
        .any(|brand| brand == b"avif" || brand == b"avis")
}

fn parse_avif_ispe_dimensions(buf: &[u8]) -> Option<(u32, u32)> {
    let mut best: Option<(u32, u32)> = None;
    if !scan_isobmff_boxes(buf, 0, &mut best) {
        return None;
    }
    best
}

fn scan_isobmff_boxes(slice: &[u8], depth: usize, best: &mut Option<(u32, u32)>) -> bool {
    if depth > MAX_ISOBMFF_DEPTH {
        return false;
    }
    let mut offset = 0usize;
    while offset + 8 <= slice.len() {
        let size32 = u32::from_be_bytes([
            slice[offset],
            slice[offset + 1],
            slice[offset + 2],
            slice[offset + 3],
        ]);
        let box_type = [
            slice[offset + 4],
            slice[offset + 5],
            slice[offset + 6],
            slice[offset + 7],
        ];

        let (header_len, box_end) = if size32 == 0 {
            (8usize, slice.len())
        } else if size32 == 1 {
            if offset + 16 > slice.len() {
                return false;
            }
            let size64 = u64::from_be_bytes([
                slice[offset + 8],
                slice[offset + 9],
                slice[offset + 10],
                slice[offset + 11],
                slice[offset + 12],
                slice[offset + 13],
                slice[offset + 14],
                slice[offset + 15],
            ]);
            let Ok(size_usize) = usize::try_from(size64) else {
                return false;
            };
            if size_usize < 16 || offset.saturating_add(size_usize) > slice.len() {
                return false;
            }
            (16usize, offset + size_usize)
        } else {
            let size_usize = size32 as usize;
            if size_usize < 8 || offset.saturating_add(size_usize) > slice.len() {
                return false;
            }
            (8usize, offset + size_usize)
        };

        let payload = &slice[offset + header_len..box_end];
        if &box_type == b"ispe" {
            if payload.len() < 12 {
                return false;
            }
            let width = u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]);
            let height = u32::from_be_bytes([payload[8], payload[9], payload[10], payload[11]]);
            if width == 0
                || height == 0
                || width > MAX_IMAGE_WIDTH
                || height > MAX_IMAGE_HEIGHT
            {
                return false;
            }
            let area = u64::from(width) * u64::from(height);
            let replace = match *best {
                Some((bw, bh)) => area > u64::from(bw) * u64::from(bh),
                None => true,
            };
            if replace {
                *best = Some((width, height));
            }
        } else if &box_type == b"meta" {
            if payload.len() > 4 && !scan_isobmff_boxes(&payload[4..], depth + 1, best) {
                return false;
            }
        } else if matches!(
            &box_type,
            b"iprp" | b"ipco" | b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" | b"dinf"
        ) && !scan_isobmff_boxes(payload, depth + 1, best)
        {
            return false;
        }

        offset = box_end;
    }
    true
}

pub fn process_uploaded_image(buf: &[u8]) -> Result<ProcessedImage, MediaError> {
    if buf.is_empty() {
        return Err(MediaError::InvalidImage);
    }

    let mime_type = detect_image_magic_mime(buf).ok_or(MediaError::UnsupportedFormat)?;

    if mime_type == "image/avif" {
        let (width, height) =
            parse_avif_ispe_dimensions(buf).ok_or(MediaError::InvalidImage)?;
        return Ok(ProcessedImage {
            mime_type: "image/avif",
            ext: "avif",
            width: width as i32,
            height: height as i32,
            thumb_bytes: buf.to_vec(),
        });
    }

    let (format, ext) = match mime_type {
        "image/jpeg" => (ImageFormat::Jpeg, "jpg"),
        "image/png" => (ImageFormat::Png, "png"),
        "image/webp" => (ImageFormat::WebP, "webp"),
        "image/gif" => (ImageFormat::Gif, "gif"),
        _ => return Err(MediaError::UnsupportedFormat),
    };

    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_WIDTH);
    limits.max_image_height = Some(MAX_IMAGE_HEIGHT);
    limits.max_alloc = Some(MAX_IMAGE_ALLOC_BYTES);

    let mut reader = ImageReader::new(Cursor::new(buf));
    reader.set_format(format);
    reader.limits(limits);

    let img = reader.decode().map_err(|_| MediaError::InvalidImage)?;
    let width = img.width();
    let height = img.height();
    if width == 0 || height == 0 || width > MAX_IMAGE_WIDTH || height > MAX_IMAGE_HEIGHT {
        return Err(MediaError::InvalidImage);
    }

    let thumb = if width > THUMB_MAX_EDGE || height > THUMB_MAX_EDGE {
        img.thumbnail(THUMB_MAX_EDGE, THUMB_MAX_EDGE)
    } else {
        img
    };

    let mut thumb_bytes = Vec::new();
    let encode_res = match format {
        ImageFormat::Jpeg => {
            DynamicImage::ImageRgb8(thumb.to_rgb8())
                .write_to(&mut Cursor::new(&mut thumb_bytes), ImageFormat::Jpeg)
        }
        ImageFormat::Png => thumb.write_to(&mut Cursor::new(&mut thumb_bytes), ImageFormat::Png),
        ImageFormat::WebP => {
            thumb.write_to(&mut Cursor::new(&mut thumb_bytes), ImageFormat::WebP)
        }
        ImageFormat::Gif => thumb.write_to(&mut Cursor::new(&mut thumb_bytes), ImageFormat::Gif),
        _ => return Err(MediaError::UnsupportedFormat),
    };

    if encode_res.is_err() || thumb_bytes.is_empty() {
        return Err(MediaError::InvalidImage);
    }

    Ok(ProcessedImage {
        mime_type,
        ext,
        width: width as i32,
        height: height as i32,
        thumb_bytes,
    })
}

pub const OG_CARD_WIDTH: u32 = 1200;
pub const OG_CARD_HEIGHT: u32 = 630;
pub const OG_CACHE_CAPACITY: usize = 128;

const FONT_REGULAR_BYTES: &[u8] = include_bytes!("../../assets/fonts/BeVietnamPro-Regular.ttf");
const FONT_BOLD_BYTES: &[u8] = include_bytes!("../../assets/fonts/BeVietnamPro-Bold.ttf");

static FONT_REGULAR: OnceLock<FontRef<'static>> = OnceLock::new();
static FONT_BOLD: OnceLock<FontRef<'static>> = OnceLock::new();
static OG_CACHE: OnceLock<Mutex<OgCache>> = OnceLock::new();

#[derive(Debug, Clone)]
pub struct OgCardInput {
    pub title: String,
    pub excerpt: String,
    pub author: String,
    pub region: String,
    pub kind: String,
}

#[derive(Default)]
struct OgCache {
    map: HashMap<(String, i32), Arc<Vec<u8>>>,
    order: VecDeque<(String, i32)>,
}

fn font_regular() -> Result<&'static FontRef<'static>, String> {
    if let Some(f) = FONT_REGULAR.get() {
        return Ok(f);
    }
    let parsed = FontRef::try_from_slice(FONT_REGULAR_BYTES)
        .map_err(|e| format!("failed to parse regular font: {e}"))?;
    let _ = FONT_REGULAR.set(parsed);
    FONT_REGULAR
        .get()
        .ok_or_else(|| "regular font init failed".to_string())
}

fn font_bold() -> Result<&'static FontRef<'static>, String> {
    if let Some(f) = FONT_BOLD.get() {
        return Ok(f);
    }
    let parsed = FontRef::try_from_slice(FONT_BOLD_BYTES)
        .map_err(|e| format!("failed to parse bold font: {e}"))?;
    let _ = FONT_BOLD.set(parsed);
    FONT_BOLD
        .get()
        .ok_or_else(|| "bold font init failed".to_string())
}

fn normalize_nfc(text: &str) -> String {
    text.trim()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .nfc()
        .collect()
}

fn format_post_kind_label(kind: &str) -> String {
    match kind.trim() {
        "place_story" => "Câu chuyện địa điểm".to_string(),
        "itinerary_share" => "Chia sẻ lịch trình".to_string(),
        "travel_guide" => "Cẩm nang du lịch".to_string(),
        "trip" => "Lịch trình cộng đồng".to_string(),
        other if !other.is_empty() => normalize_nfc(other),
        _ => "TripTracker".to_string(),
    }
}

fn measure_text_width(font: &FontRef<'_>, scale: PxScale, text: &str) -> f32 {
    let scaled = font.as_scaled(scale);
    let mut width = 0.0f32;
    let mut prev = None;
    for ch in text.chars() {
        let id = scaled.glyph_id(ch);
        if let Some(prev_id) = prev {
            width += scaled.kern(prev_id, id);
        }
        width += scaled.h_advance(id);
        prev = Some(id);
    }
    width
}

fn truncate_with_ellipsis(
    font: &FontRef<'_>,
    scale: PxScale,
    text: &str,
    max_width: f32,
) -> String {
    if measure_text_width(font, scale, text) <= max_width {
        return text.to_string();
    }
    let ellipsis = "…";
    let mut out = String::new();
    for ch in text.chars() {
        let mut candidate = out.clone();
        candidate.push(ch);
        candidate.push_str(ellipsis);
        if measure_text_width(font, scale, &candidate) > max_width {
            break;
        }
        out.push(ch);
    }
    if out.is_empty() {
        ellipsis.to_string()
    } else {
        out.push_str(ellipsis);
        out
    }
}

fn wrap_text_lines(
    font: &FontRef<'_>,
    scale: PxScale,
    text: &str,
    max_width: f32,
    max_lines: usize,
) -> Vec<String> {
    if max_lines == 0 || text.is_empty() {
        return Vec::new();
    }

    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut words = text.split_whitespace().peekable();

    while let Some(word) = words.next() {
        let candidate = if current.is_empty() {
            word.to_string()
        } else {
            format!("{current} {word}")
        };

        if measure_text_width(font, scale, &candidate) <= max_width {
            current = candidate;
            continue;
        }

        if !current.is_empty() {
            if lines.len() + 1 == max_lines {
                let mut rest = current;
                rest.push(' ');
                rest.push_str(word);
                for w in words {
                    rest.push(' ');
                    rest.push_str(w);
                }
                lines.push(truncate_with_ellipsis(font, scale, &rest, max_width));
                return lines;
            }
            lines.push(current);
        }

        // Split oversized unbroken token by glyph advance.
        if measure_text_width(font, scale, word) > max_width {
            let mut chunk = String::new();
            let mut chars = word.chars().peekable();
            while let Some(ch) = chars.next() {
                let mut next_chunk = chunk.clone();
                next_chunk.push(ch);
                if measure_text_width(font, scale, &next_chunk) <= max_width || chunk.is_empty() {
                    chunk = next_chunk;
                } else {
                    if lines.len() + 1 == max_lines {
                        chunk.push(ch);
                        chunk.extend(chars);
                        for w in words {
                            chunk.push(' ');
                            chunk.push_str(w);
                        }
                        lines.push(truncate_with_ellipsis(font, scale, &chunk, max_width));
                        return lines;
                    }
                    lines.push(chunk);
                    chunk = ch.to_string();
                }
            }
            current = chunk;
        } else {
            current = word.to_string();
        }
    }

    if !current.is_empty() {
        if lines.len() < max_lines {
            lines.push(truncate_with_ellipsis(font, scale, &current, max_width));
        } else if let Some(last) = lines.last_mut() {
            *last = truncate_with_ellipsis(font, scale, &format!("{last} {current}"), max_width);
        }
    }

    lines
}

fn blend_pixel(dst: &mut Rgba<u8>, src: Rgba<u8>, alpha: f32) {
    let a = (alpha * (f32::from(src[3]) / 255.0)).clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    let inv = 1.0 - a;
    dst[0] = (f32::from(src[0]) * a + f32::from(dst[0]) * inv).round() as u8;
    dst[1] = (f32::from(src[1]) * a + f32::from(dst[1]) * inv).round() as u8;
    dst[2] = (f32::from(src[2]) * a + f32::from(dst[2]) * inv).round() as u8;
    dst[3] = 255;
}

fn fill_rounded_rect(
    img: &mut RgbaImage,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    radius: i32,
    color: Rgba<u8>,
) {
    let r = radius.max(0).min(w / 2).min(h / 2);
    let r_sq = (r * r) as f32;
    for py in y.max(0)..(y + h).min(img.height() as i32) {
        for px in x.max(0)..(x + w).min(img.width() as i32) {
            let dx = if px < x + r {
                x + r - px
            } else if px >= x + w - r {
                px - (x + w - r - 1)
            } else {
                0
            };
            let dy = if py < y + r {
                y + r - py
            } else if py >= y + h - r {
                py - (y + h - r - 1)
            } else {
                0
            };
            if dx == 0 || dy == 0 || ((dx * dx + dy * dy) as f32) <= r_sq {
                let pixel = img.get_pixel_mut(px as u32, py as u32);
                blend_pixel(pixel, color, 1.0);
            }
        }
    }
}

fn draw_text(
    img: &mut RgbaImage,
    font: &FontRef<'_>,
    scale: PxScale,
    x: f32,
    baseline_y: f32,
    color: Rgba<u8>,
    text: &str,
) {
    let scaled = font.as_scaled(scale);
    let mut pen_x = x;
    let mut prev = None;
    let max_w = img.width() as i32;
    let max_h = img.height() as i32;

    for ch in text.chars() {
        let id = scaled.glyph_id(ch);
        if let Some(prev_id) = prev {
            pen_x += scaled.kern(prev_id, id);
        }
        let glyph = id.with_scale_and_position(scale, point(pen_x, baseline_y));
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, coverage| {
                let px = bounds.min.x as i32 + gx as i32;
                let py = bounds.min.y as i32 + gy as i32;
                if px >= 0 && px < max_w && py >= 0 && py < max_h && coverage > 0.01 {
                    let pixel = img.get_pixel_mut(px as u32, py as u32);
                    blend_pixel(pixel, color, coverage);
                }
            });
        }
        pen_x += scaled.h_advance(id);
        prev = Some(id);
    }
}

pub fn render_og_card_png(input: &OgCardInput) -> Result<Vec<u8>, String> {
    let regular = font_regular()?;
    let bold = font_bold()?;

    let title_nfc = normalize_nfc(&input.title);
    let excerpt_nfc = normalize_nfc(&input.excerpt);
    let author_nfc = normalize_nfc(&input.author);
    let region_nfc = normalize_nfc(&input.region);
    let kind_label = format_post_kind_label(&input.kind);

    let mut img = RgbaImage::from_fn(OG_CARD_WIDTH, OG_CARD_HEIGHT, |x, y| {
        let tx = x as f32 / (OG_CARD_WIDTH - 1) as f32;
        let ty = y as f32 / (OG_CARD_HEIGHT - 1) as f32;
        let t = (tx * 0.65 + ty * 0.35).clamp(0.0, 1.0);
        // Ocean backdrop gradient: #083D56 -> #0E7490
        let r = (8.0 + (14.0 - 8.0) * t).round() as u8;
        let g = (61.0 + (116.0 - 61.0) * t).round() as u8;
        let b = (86.0 + (144.0 - 86.0) * t).round() as u8;
        Rgba([r, g, b, 255])
    });

    // Outer frame and inner #0F172A card
    fill_rounded_rect(&mut img, 42, 42, 1116, 546, 28, Rgba([56, 189, 248, 70]));
    fill_rounded_rect(&mut img, 44, 44, 1112, 542, 26, Rgba([15, 23, 42, 245]));
    // Ocean accent stripe on left edge of card
    fill_rounded_rect(&mut img, 44, 88, 8, 454, 4, Rgba([14, 165, 233, 255]));

    // Top badges
    let badge_scale = PxScale::from(21.0);
    let mut badge_x = 92i32;
    let badge_y = 86i32;
    let kind_w = measure_text_width(bold, badge_scale, &kind_label).ceil() as i32 + 36;
    fill_rounded_rect(
        &mut img,
        badge_x,
        badge_y,
        kind_w,
        42,
        21,
        Rgba([14, 165, 233, 48]),
    );
    draw_text(
        &mut img,
        bold,
        badge_scale,
        (badge_x + 18) as f32,
        (badge_y + 28) as f32,
        Rgba([125, 211, 252, 255]),
        &kind_label,
    );
    badge_x += kind_w + 14;

    if !region_nfc.is_empty() {
        let region_display = truncate_with_ellipsis(regular, badge_scale, &region_nfc, 360.0);
        let reg_w = measure_text_width(regular, badge_scale, &region_display).ceil() as i32 + 34;
        fill_rounded_rect(
            &mut img,
            badge_x,
            badge_y,
            reg_w,
            42,
            21,
            Rgba([30, 41, 59, 255]),
        );
        draw_text(
            &mut img,
            regular,
            badge_scale,
            (badge_x + 17) as f32,
            (badge_y + 28) as f32,
            Rgba([226, 232, 240, 255]),
            &region_display,
        );
    }

    // Title (up to 3 lines)
    let content_max_w = 1016.0f32;
    let title_scale = PxScale::from(50.0);
    let title_text = if title_nfc.is_empty() {
        "TripTracker".to_string()
    } else {
        title_nfc
    };
    let title_lines = wrap_text_lines(bold, title_scale, &title_text, content_max_w, 3);
    let mut cursor_y = 200.0f32;
    for line in &title_lines {
        draw_text(
            &mut img,
            bold,
            title_scale,
            92.0,
            cursor_y,
            Rgba([248, 250, 252, 255]),
            line,
        );
        cursor_y += 64.0;
    }

    // Excerpt (up to 2 lines)
    if !excerpt_nfc.is_empty() {
        let excerpt_scale = PxScale::from(27.0);
        let excerpt_lines =
            wrap_text_lines(regular, excerpt_scale, &excerpt_nfc, content_max_w, 2);
        let mut ex_y = (cursor_y + 18.0).max(368.0);
        for line in &excerpt_lines {
            if ex_y > 490.0 {
                break;
            }
            draw_text(
                &mut img,
                regular,
                excerpt_scale,
                92.0,
                ex_y,
                Rgba([203, 213, 225, 255]),
                line,
            );
            ex_y += 38.0;
        }
    }

    // Footer divider and metadata
    fill_rounded_rect(&mut img, 92, 502, 1016, 2, 1, Rgba([51, 65, 85, 220]));

    let footer_scale = PxScale::from(24.0);
    let author_label = if author_nfc.is_empty() {
        "Cộng đồng TripTracker".to_string()
    } else {
        format!("Tác giả: {author_nfc}")
    };
    let author_truncated = truncate_with_ellipsis(regular, footer_scale, &author_label, 680.0);
    draw_text(
        &mut img,
        regular,
        footer_scale,
        92.0,
        548.0,
        Rgba([226, 232, 240, 255]),
        &author_truncated,
    );

    let brand = "TripTracker";
    let brand_scale = PxScale::from(26.0);
    let brand_w = measure_text_width(bold, brand_scale, brand);
    draw_text(
        &mut img,
        bold,
        brand_scale,
        1108.0 - brand_w,
        548.0,
        Rgba([56, 189, 248, 255]),
        brand,
    );

    let mut png_bytes = Vec::new();
    DynamicImage::ImageRgba8(img)
        .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
        .map_err(|e| format!("failed to encode OG png: {e}"))?;
    Ok(png_bytes)
}

fn og_cache() -> &'static Mutex<OgCache> {
    OG_CACHE.get_or_init(|| Mutex::new(OgCache::default()))
}

pub fn get_cached_og_card(slug: &str, version: i32) -> Option<Arc<Vec<u8>>> {
    let guard = og_cache().lock().unwrap_or_else(|e| e.into_inner());
    guard.map.get(&(slug.to_string(), version)).cloned()
}

pub fn put_cached_og_card(slug: String, version: i32, png: Vec<u8>) -> Arc<Vec<u8>> {
    let mut guard = og_cache().lock().unwrap_or_else(|e| e.into_inner());
    let key = (slug, version);
    if let Some(existing) = guard.map.get(&key) {
        return existing.clone();
    }
    while guard.order.len() >= OG_CACHE_CAPACITY {
        if let Some(oldest) = guard.order.pop_front() {
            guard.map.remove(&oldest);
        }
    }
    let arc = Arc::new(png);
    guard.order.push_back(key.clone());
    guard.map.insert(key, arc.clone());
    arc
}

pub async fn get_or_render_og_card(
    slug: &str,
    version: i32,
    input: OgCardInput,
) -> Result<Arc<Vec<u8>>, String> {
    if let Some(cached) = get_cached_og_card(slug, version) {
        return Ok(cached);
    }
    let png = tokio::task::spawn_blocking(move || render_og_card_png(&input))
        .await
        .map_err(|e| format!("og render task failed: {e}"))??;
    Ok(put_cached_og_card(slug.to_string(), version, png))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    fn encode_test_image(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
        let img = RgbaImage::from_fn(width, height, |x, y| {
            Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255])
        });
        let dyn_img = DynamicImage::ImageRgba8(img);
        let mut out = Vec::new();
        match format {
            ImageFormat::Jpeg => {
                DynamicImage::ImageRgb8(dyn_img.to_rgb8())
                    .write_to(&mut Cursor::new(&mut out), ImageFormat::Jpeg)
                    .expect("encode jpeg");
            }
            _ => {
                dyn_img
                    .write_to(&mut Cursor::new(&mut out), format)
                    .expect("encode image");
            }
        }
        out
    }

    fn make_box(box_type: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let total = (8 + payload.len()) as u32;
        let mut out = Vec::with_capacity(total as usize);
        out.extend_from_slice(&total.to_be_bytes());
        out.extend_from_slice(box_type);
        out.extend_from_slice(payload);
        out
    }

    fn make_full_box(box_type: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut full_payload = Vec::with_capacity(4 + payload.len());
        full_payload.extend_from_slice(&[0, 0, 0, 0]);
        full_payload.extend_from_slice(payload);
        make_box(box_type, &full_payload)
    }

    fn make_synthetic_avif(major_brand: &[u8; 4], width: u32, height: u32) -> Vec<u8> {
        let mut ftyp_payload = Vec::new();
        ftyp_payload.extend_from_slice(major_brand);
        ftyp_payload.extend_from_slice(&0u32.to_be_bytes());
        ftyp_payload.extend_from_slice(major_brand);
        let ftyp = make_box(b"ftyp", &ftyp_payload);

        let mut ispe_body = Vec::new();
        ispe_body.extend_from_slice(&width.to_be_bytes());
        ispe_body.extend_from_slice(&height.to_be_bytes());
        let ispe = make_full_box(b"ispe", &ispe_body);
        let ipco = make_box(b"ipco", &ispe);
        let iprp = make_box(b"iprp", &ipco);
        let meta = make_full_box(b"meta", &iprp);

        let mut out = Vec::new();
        out.extend_from_slice(&ftyp);
        out.extend_from_slice(&meta);
        out
    }

    #[test]
    fn processes_jpeg_and_resizes_thumbnail() {
        let raw = encode_test_image(640, 320, ImageFormat::Jpeg);
        let processed = process_uploaded_image(&raw).expect("jpeg should process");
        assert_eq!(processed.mime_type, "image/jpeg");
        assert_eq!(processed.ext, "jpg");
        assert_eq!(processed.width, 640);
        assert_eq!(processed.height, 320);
        assert!(!processed.thumb_bytes.is_empty());

        let thumb = ImageReader::new(Cursor::new(&processed.thumb_bytes))
            .with_guessed_format()
            .expect("guess thumb format")
            .decode()
            .expect("decode thumb");
        assert_eq!(thumb.width(), 480);
        assert_eq!(thumb.height(), 240);
    }

    #[test]
    fn processes_png_and_resizes_thumbnail() {
        let raw = encode_test_image(800, 600, ImageFormat::Png);
        let processed = process_uploaded_image(&raw).expect("png should process");
        assert_eq!(processed.mime_type, "image/png");
        assert_eq!(processed.ext, "png");
        assert_eq!(processed.width, 800);
        assert_eq!(processed.height, 600);
        assert!(!processed.thumb_bytes.is_empty());

        let thumb = ImageReader::new(Cursor::new(&processed.thumb_bytes))
            .with_guessed_format()
            .expect("guess thumb format")
            .decode()
            .expect("decode thumb");
        assert_eq!(thumb.width(), 480);
        assert_eq!(thumb.height(), 360);
    }

    #[test]
    fn processes_webp_and_resizes_thumbnail() {
        let raw = encode_test_image(1000, 500, ImageFormat::WebP);
        let processed = process_uploaded_image(&raw).expect("webp should process");
        assert_eq!(processed.mime_type, "image/webp");
        assert_eq!(processed.ext, "webp");
        assert_eq!(processed.width, 1000);
        assert_eq!(processed.height, 500);
        assert!(!processed.thumb_bytes.is_empty());

        let thumb = ImageReader::new(Cursor::new(&processed.thumb_bytes))
            .with_guessed_format()
            .expect("guess thumb format")
            .decode()
            .expect("decode thumb");
        assert_eq!(thumb.width(), 480);
        assert_eq!(thumb.height(), 240);
    }

    #[test]
    fn processes_gif_and_resizes_thumbnail() {
        let raw = encode_test_image(600, 600, ImageFormat::Gif);
        let processed = process_uploaded_image(&raw).expect("gif should process");
        assert_eq!(processed.mime_type, "image/gif");
        assert_eq!(processed.ext, "gif");
        assert_eq!(processed.width, 600);
        assert_eq!(processed.height, 600);
        assert!(!processed.thumb_bytes.is_empty());

        let thumb = ImageReader::new(Cursor::new(&processed.thumb_bytes))
            .with_guessed_format()
            .expect("guess thumb format")
            .decode()
            .expect("decode thumb");
        assert_eq!(thumb.width(), 480);
        assert_eq!(thumb.height(), 480);
    }

    #[test]
    fn rejects_decompression_bomb_dimensions() {
        // Minimal PNG with IHDR claiming 20000x20000 pixels (exceeds 8192x8192 and 64 MiB limit).
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&20_000u32.to_be_bytes()); // width
        ihdr.extend_from_slice(&20_000u32.to_be_bytes()); // height
        ihdr.push(8); // bit depth
        ihdr.push(2); // color type RGB
        ihdr.push(0); // compression
        ihdr.push(0); // filter
        ihdr.push(0); // interlace
        png.extend_from_slice(&(ihdr.len() as u32).to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&ihdr);
        png.extend_from_slice(&0u32.to_be_bytes()); // dummy CRC

        let err = process_uploaded_image(&png).expect_err("bomb must be rejected");
        assert_eq!(err, MediaError::InvalidImage);
    }

    #[test]
    fn processes_valid_avif_and_rejects_mp4_or_invalid_ispe() {
        let valid_avif = make_synthetic_avif(b"avif", 1280, 720);
        let processed = process_uploaded_image(&valid_avif).expect("valid avif should pass");
        assert_eq!(processed.mime_type, "image/avif");
        assert_eq!(processed.ext, "avif");
        assert_eq!(processed.width, 1280);
        assert_eq!(processed.height, 720);
        assert!(!processed.thumb_bytes.is_empty());

        let fake_mp4 = make_synthetic_avif(b"isom", 1280, 720);
        assert_eq!(
            process_uploaded_image(&fake_mp4).unwrap_err(),
            MediaError::UnsupportedFormat
        );

        let zero_ispe = make_synthetic_avif(b"avif", 0, 720);
        assert_eq!(
            process_uploaded_image(&zero_ispe).unwrap_err(),
            MediaError::InvalidImage
        );

        let huge_ispe = make_synthetic_avif(b"avif", 9000, 720);
        assert_eq!(
            process_uploaded_image(&huge_ispe).unwrap_err(),
            MediaError::InvalidImage
        );
    }

    #[test]
    fn renders_1200x630_og_card_png_with_vietnamese_glyphs() {
        let input = OgCardInput {
            title: "Khám phá Đà Lạt 3 ngày 2 đêm: Săn mây Cầu Đất & ẩm thực phố núi".to_string(),
            excerpt: "Lịch trình chi tiết cho nhóm bạn trẻ thích trải nghiệm cà phê sáng, đồi thông và chợ đêm.".to_string(),
            author: "Nguyễn Minh Anh".to_string(),
            region: "Lâm Đồng".to_string(),
            kind: "travel_guide".to_string(),
        };
        let bytes = render_og_card_png(&input).expect("og card png should render");
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");

        let decoded = ImageReader::new(Cursor::new(&bytes))
            .with_guessed_format()
            .expect("guess og format")
            .decode()
            .expect("decode og png");
        assert_eq!(decoded.width(), OG_CARD_WIDTH);
        assert_eq!(decoded.height(), OG_CARD_HEIGHT);

        // Verify non-blank pixels inside the title text region
        let rgba = decoded.to_rgba8();
        let mut bright_text_pixels = 0usize;
        for y in 150..260 {
            for x in 90..900 {
                let p = rgba.get_pixel(x, y);
                if p[0] > 200 && p[1] > 200 && p[2] > 200 {
                    bright_text_pixels += 1;
                }
            }
        }
        assert!(
            bright_text_pixels > 200,
            "expected rendered Vietnamese title glyphs, found only {bright_text_pixels} bright pixels"
        );
    }

    #[test]
    fn normalizes_nfd_vietnamese_and_wraps_long_tokens() {
        // Decomposed NFD Vietnamese ("Đà Lạt" + combining accents)
        let nfd_title = "Đa\u{0300} La\u{0323}t đe\u{0323}p tuye\u{0323}t vơ\u{0300}i SieuDaiKhongKhoangTrang".to_string()
            + &"x".repeat(90);
        let input = OgCardInput {
            title: nfd_title,
            excerpt: "Tra\u{0309}i nghie\u{0323}m mu\u{0300}a thu".to_string(),
            author: "Trâ\u{0300}n Va\u{0306}n A".to_string(),
            region: "".to_string(),
            kind: "place_story".to_string(),
        };
        let bytes = render_og_card_png(&input).expect("nfd og card should render");
        let decoded = ImageReader::new(Cursor::new(&bytes))
            .with_guessed_format()
            .expect("guess format")
            .decode()
            .expect("decode png");
        assert_eq!(decoded.width(), OG_CARD_WIDTH);
        assert_eq!(decoded.height(), OG_CARD_HEIGHT);
    }

    #[test]
    fn og_cache_evicts_oldest_entries_at_capacity() {
        for i in 0..(OG_CACHE_CAPACITY + 5) {
            let slug = format!("test-og-evict-{i}");
            let _ = put_cached_og_card(slug, 1, vec![1, 2, 3, i as u8]);
        }
        assert!(get_cached_og_card(&format!("test-og-evict-{}", OG_CACHE_CAPACITY + 4), 1).is_some());
        assert!(get_cached_og_card("test-og-evict-0", 1).is_none());
    }
}
