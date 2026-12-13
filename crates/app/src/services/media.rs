use std::io::Cursor;

use image::{DynamicImage, ImageFormat, ImageReader, Limits};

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
}
