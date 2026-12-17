//! Media uploads: decode dimensions with `image`, generate 100x100 JPEG
//! thumbnails like the JVM backend, store bytes in `assets/<storage-id>`.

use super::shapes::{new_uuid, now_ms};
use super::store::{MediaRow, Store};
use super::AppState;
use std::io::Cursor;

const MAX_MEDIA_SIZE: usize = 50 * 1024 * 1024;
const THUMB_MAX: u32 = 100;

struct ImageInfo {
    width: i64,
    height: i64,
    mtype: String,
    bytes: Vec<u8>,
    thumbnail: Option<(String, Vec<u8>)>, // (mtype, bytes)
}

fn clean_name(name: &str) -> String {
    let n = name.trim().replace(['/', '\\'], "_");
    if n.is_empty() {
        "image".to_string()
    } else {
        n.chars().take(250).collect()
    }
}

fn looks_like_svg(bytes: &[u8]) -> bool {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]);
    let trimmed = head.trim_start();
    trimmed.starts_with("<svg") || (trimmed.starts_with("<?xml") && head.contains("<svg"))
}

fn attr_number(svg: &str, attr: &str) -> Option<f64> {
    let needle = format!("{}=\"", attr);
    let pos = svg.find(&needle)?;
    let rest = &svg[pos + needle.len()..];
    let end = rest.find('"')?;
    let value = rest[..end].trim().trim_end_matches("px");
    value.parse::<f64>().ok()
}

fn svg_dimensions(svg: &[u8]) -> (i64, i64) {
    let text = String::from_utf8_lossy(svg);
    // Only look at the opening tag.
    let open = text.find('>').map(|i| &text[..i]).unwrap_or(&text);
    let w = attr_number(open, "width");
    let h = attr_number(open, "height");
    if let (Some(w), Some(h)) = (w, h) {
        if w > 0.0 && h > 0.0 {
            return (w.round() as i64, h.round() as i64);
        }
    }
    if let Some(pos) = open.find("viewBox=") {
        let rest = &open[pos..];
        let q1 = rest.find('"');
        if let Some(q1) = q1 {
            let rest = &rest[q1 + 1..];
            if let Some(q2) = rest.find('"') {
                let nums: Vec<f64> = rest[..q2]
                    .split(|c: char| c == ' ' || c == ',')
                    .filter_map(|n| n.trim().parse::<f64>().ok())
                    .collect();
                if nums.len() == 4 && nums[2] > 0.0 && nums[3] > 0.0 {
                    return (nums[2].round() as i64, nums[3].round() as i64);
                }
            }
        }
    }
    (0, 0)
}

fn analyze(bytes: Vec<u8>) -> Result<ImageInfo, String> {
    if bytes.is_empty() {
        return Err("empty media file".to_string());
    }
    if bytes.len() > MAX_MEDIA_SIZE {
        return Err("media file is too large".to_string());
    }

    if looks_like_svg(&bytes) {
        let (w, h) = svg_dimensions(&bytes);
        return Ok(ImageInfo {
            width: w,
            height: h,
            mtype: "image/svg+xml".to_string(),
            bytes,
            thumbnail: None,
        });
    }

    let format = image::guess_format(&bytes).map_err(|_| "unsupported or invalid image format".to_string())?;
    let mtype = match format {
        image::ImageFormat::Png => "image/png",
        image::ImageFormat::Jpeg => "image/jpeg",
        image::ImageFormat::Gif => "image/gif",
        image::ImageFormat::WebP => "image/webp",
        image::ImageFormat::Bmp => "image/bmp",
        image::ImageFormat::Ico => "image/x-icon",
        image::ImageFormat::Tiff => "image/tiff",
        _ => return Err("unsupported image format".to_string()),
    };
    let img = image::load_from_memory_with_format(&bytes, format)
        .map_err(|e| format!("invalid image: {}", e))?;
    let width = img.width() as i64;
    let height = img.height() as i64;

    let thumbnail = if width > THUMB_MAX as i64 || height > THUMB_MAX as i64 {
        let thumb = img.thumbnail(THUMB_MAX, THUMB_MAX);
        let mut buf = Vec::new();
        let mut cursor = Cursor::new(&mut buf);
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut cursor, 85);
        encoder
            .encode_image(&thumb)
            .map_err(|e| format!("thumbnail encoding failed: {}", e))?;
        Some(("image/jpeg".to_string(), buf))
    } else {
        None
    };

    Ok(ImageInfo {
        width,
        height,
        mtype: mtype.to_string(),
        bytes,
        thumbnail,
    })
}

pub fn process_and_store(
    state: &AppState,
    file_id: &str,
    name: &str,
    is_local: bool,
    id: Option<String>,
    bytes: Vec<u8>,
) -> Result<MediaRow, String> {
    let info = analyze(bytes)?;
    let row_id = id.unwrap_or_else(new_uuid);
    let now = now_ms();
    let store: &Store = &state.store;

    let media_storage_id = new_uuid();
    store
        .write_blob(&media_storage_id, &info.mtype, &info.bytes)
        .map_err(|e| e.to_string())?;

    let thumbnail_id = match &info.thumbnail {
        Some((mtype, data)) => {
            let tid = new_uuid();
            store.write_blob(&tid, mtype, data).map_err(|e| e.to_string())?;
            Some(tid)
        }
        None => None,
    };

    let row = MediaRow {
        id: row_id,
        file_id: file_id.to_string(),
        name: clean_name(name),
        mtype: info.mtype,
        width: info.width,
        height: info.height,
        size: info.bytes.len() as i64,
        media_id: media_storage_id,
        thumbnail_id,
        is_local,
        created_at: now,
    };
    store.insert_media(&row).map_err(|e| e.to_string())?;
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_png() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(4, 3, image::Rgba([255, 0, 0, 255]));
        let mut buf = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        buf
    }

    #[test]
    fn decodes_png_dimensions() {
        let info = analyze(tiny_png()).unwrap();
        assert_eq!(info.mtype, "image/png");
        assert_eq!((info.width, info.height), (4, 3));
        assert!(info.thumbnail.is_none());
    }

    #[test]
    fn large_image_gets_jpeg_thumbnail() {
        let img = image::RgbaImage::from_pixel(300, 150, image::Rgba([0, 255, 0, 255]));
        let mut buf = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        let info = analyze(buf).unwrap();
        assert_eq!((info.width, info.height), (300, 150));
        let (mtype, thumb) = info.thumbnail.expect("thumbnail");
        assert_eq!(mtype, "image/jpeg");
        assert!(!thumb.is_empty());
        let t = image::load_from_memory(&thumb).unwrap();
        assert!(t.width() <= 100 && t.height() <= 100);
    }

    #[test]
    fn svg_supported() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="20"></svg>"#;
        let info = analyze(svg.to_vec()).unwrap();
        assert_eq!(info.mtype, "image/svg+xml");
        assert_eq!((info.width, info.height), (32, 20));
    }
}
