//! Rebuild common GLB containers around smaller embedded images, preserving geometry.
use image::{ImageFormat, ImageReader};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    io::Cursor,
    sync::atomic::{AtomicBool, Ordering},
};

fn word(bytes: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize)
}
fn aligned(n: usize) -> usize {
    (n + 3) & !3
}
fn references(value: &Value, found: &mut BTreeSet<usize>) {
    match value {
        Value::Object(obj) => {
            for (key, child) in obj {
                if key == "images" {
                    continue;
                }
                if key == "bufferView" {
                    if let Some(index) = child.as_u64() {
                        found.insert(index as usize);
                    }
                }
                references(child, found);
            }
        }
        Value::Array(items) => {
            for child in items {
                references(child, found);
            }
        }
        _ => {}
    }
}

/// Only bounded JSON metadata is inspected for external image/buffer names.
pub fn dependency_text(data: &[u8]) -> Result<&str, &'static str> {
    if word(data, 0) != Some(0x46546c67)
        || word(data, 4) != Some(2)
        || word(data, 8) != Some(data.len())
        || word(data, 16) != Some(0x4e4f534a)
    {
        return Err("invalid GLB dependency metadata");
    }
    let len = word(data, 12)
        .filter(|n| *n <= 4 * 1024 * 1024)
        .ok_or("GLB dependency metadata exceeds scan budget")?;
    let bytes = data
        .get(20..20 + len)
        .ok_or("invalid GLB dependency length")?;
    serde_json::from_slice::<Value>(bytes).map_err(|_| "invalid GLB dependency JSON")?;
    std::str::from_utf8(bytes).map_err(|_| "invalid GLB dependency text")
}

pub fn shrink(
    data: &[u8],
    cancel: &AtomicBool,
    remaining_pixels: &mut u64,
) -> Result<Option<Vec<u8>>, &'static str> {
    if word(data, 0) != Some(0x46546c67)
        || word(data, 4) != Some(2)
        || word(data, 8) != Some(data.len())
        || word(data, 16) != Some(0x4e4f534a)
    {
        return Err("unsupported or invalid GLB header");
    }
    let json_len = word(data, 12).ok_or("invalid JSON chunk")?;
    let json_end = 20usize
        .checked_add(json_len)
        .filter(|end| *end <= data.len())
        .ok_or("invalid JSON length")?;
    if json_len % 4 != 0 || word(data, json_end + 4) != Some(0x004e4942) {
        return Err("requires JSON and one BIN chunk");
    }
    let bin_len = word(data, json_end).ok_or("invalid BIN length")?;
    let bin_start = json_end + 8;
    if bin_len % 4 != 0 || bin_start.checked_add(bin_len) != Some(data.len()) {
        return Err("unsupported BIN layout");
    }
    let mut json: Value =
        serde_json::from_slice(&data[20..json_end]).map_err(|_| "invalid GLB JSON")?;
    if json["asset"]["version"].as_str() != Some("2.0") {
        return Err("unsupported GLB asset version");
    }
    let buffers = json["buffers"].as_array().ok_or("missing buffer")?;
    if buffers.len() != 1 || buffers[0].get("uri").is_some() {
        return Err("requires one internal buffer");
    }
    let declared = buffers[0]["byteLength"]
        .as_u64()
        .ok_or("invalid buffer length")? as usize;
    if declared > bin_len || bin_len - declared > 3 {
        return Err("invalid declared buffer length");
    }
    if json["extensionsUsed"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|v| {
            !matches!(
                v.as_str(),
                Some(
                    "KHR_materials_unlit"
                        | "KHR_texture_transform"
                        | "KHR_materials_emissive_strength"
                        | "KHR_materials_ior"
                        | "KHR_materials_transmission"
                        | "KHR_materials_volume"
                        | "KHR_materials_clearcoat"
                        | "KHR_materials_sheen"
                        | "KHR_materials_specular"
                        | "KHR_materials_iridescence"
                        | "KHR_materials_anisotropy"
                        | "KHR_mesh_quantization"
                        | "KHR_draco_mesh_compression"
                )
            )
        })
    {
        return Err("extension layout preserved unchanged");
    }
    // Undeclared extension payloads may also use absolute binary offsets.
    fn undeclared(v: &Value, allowed: &BTreeSet<String>) -> bool {
        match v {
            Value::Object(o) => o.iter().any(|(k, v)| {
                (k == "extensions"
                    && v.as_object()
                        .is_none_or(|m| m.keys().any(|k| !allowed.contains(k))))
                    || undeclared(v, allowed)
            }),
            Value::Array(a) => a.iter().any(|v| undeclared(v, allowed)),
            _ => false,
        }
    }
    let allowed = json["extensionsUsed"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    if undeclared(&json, &allowed) {
        return Err("undeclared extension layout preserved unchanged");
    }
    let views = json["bufferViews"]
        .as_array()
        .ok_or("missing buffer views")?;
    let mut spans = Vec::new();
    for view in views {
        if view.get("buffer").and_then(Value::as_u64) != Some(0) {
            return Err("external buffer view");
        }
        let start = view
            .get("byteOffset")
            .map_or(Some(0), Value::as_u64)
            .ok_or("invalid view offset")? as usize;
        let len = view["byteLength"].as_u64().ok_or("invalid view length")? as usize;
        let end = start
            .checked_add(len)
            .filter(|end| *end <= declared)
            .ok_or("view outside buffer")?;
        spans.push((start, end));
    }
    let mut sorted = spans.clone();
    sorted.sort();
    if sorted.windows(2).any(|p| p[0].1 > p[1].0) {
        return Err("overlapping views preserved unchanged");
    }
    let mut nonimages = BTreeSet::new();
    references(&json, &mut nonimages);
    let mut parts: Vec<Vec<u8>> = spans
        .iter()
        .map(|(a, b)| data[bin_start + a..bin_start + b].to_vec())
        .collect();
    let mut seen = BTreeSet::new();
    let mut changed = false;
    for image in json["images"].as_array().into_iter().flatten() {
        if cancel.load(Ordering::SeqCst) {
            return Err("image optimization cancelled");
        }
        let Some(index) = image["bufferView"].as_u64().map(|n| n as usize) else {
            continue;
        };
        if image.get("uri").is_some() || index >= parts.len() || nonimages.contains(&index) {
            return Err("shared or invalid image view preserved unchanged");
        }
        if !seen.insert(index) {
            return Err("shared image view preserved unchanged");
        }
        let format = match image["mimeType"].as_str() {
            Some("image/png") => ImageFormat::Png,
            Some("image/jpeg") => ImageFormat::Jpeg,
            _ => continue,
        };
        let bytes = &parts[index];
        let (width, height) = ImageReader::with_format(Cursor::new(bytes), format)
            .into_dimensions()
            .map_err(|_| "invalid picture dimensions")?;
        let pixels = u64::from(width) * u64::from(height);
        if pixels > *remaining_pixels {
            return Err("aggregate picture work budget exceeded");
        }
        let scale = f64::from(width.max(height)) / 2048.0;
        let out_width = (f64::from(width) / scale.max(1.0)).round().max(1.0) as u64;
        let out_height = (f64::from(height) / scale.max(1.0)).round().max(1.0) as u64;
        // Account for decoded 16-bit RGBA plus image's float vertical/horizontal
        // Lanczos buffers. Decoder limits alone do not bound the resize workspace.
        let workspace =
            pixels * 8 + u64::from(width) * out_height * 16 + out_width * out_height * 16;
        if workspace > 384 * 1024 * 1024 {
            return Err("picture resize workspace budget exceeded");
        }
        *remaining_pixels -= pixels;
        let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        limits.max_alloc = Some(96 * 1024 * 1024);
        reader.limits(limits);
        let picture = reader
            .decode()
            .map_err(|_| "picture decode failed or exceeded limits")?;
        if cancel.load(Ordering::SeqCst) {
            return Err("image optimization cancelled");
        }
        if picture.width().max(picture.height()) <= 2048 {
            continue;
        }
        let picture = picture.resize(2048, 2048, image::imageops::FilterType::Lanczos3);
        let mut out = Cursor::new(Vec::new());
        picture
            .write_to(&mut out, format)
            .map_err(|_| "picture encode failed")?;
        let out = out.into_inner();
        if !out.is_empty() && out.len() < bytes.len() {
            parts[index] = out;
            changed = true;
        }
    }
    if !changed {
        return Ok(None);
    }
    let mut bin = Vec::new();
    for (index, bytes) in parts.iter().enumerate() {
        json["bufferViews"][index]["byteOffset"] = Value::from(bin.len());
        json["bufferViews"][index]["byteLength"] = Value::from(bytes.len());
        bin.extend(bytes);
        bin.resize(aligned(bin.len()), 0);
    }
    json["buffers"][0]["byteLength"] = Value::from(bin.len());
    let mut text = serde_json::to_vec(&json).map_err(|_| "JSON encoding failed")?;
    text.resize(aligned(text.len()), b' ');
    let length = 28 + text.len() + bin.len();
    if length >= data.len() {
        return Ok(None);
    }
    let mut out = Vec::with_capacity(length);
    for n in [
        0x46546c67u32,
        2,
        length as u32,
        text.len() as u32,
        0x4e4f534a,
    ] {
        out.extend(n.to_le_bytes());
    }
    out.extend(text);
    out.extend((bin.len() as u32).to_le_bytes());
    out.extend(0x004e4942u32.to_le_bytes());
    out.extend(bin);
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn shrink(data: &[u8]) -> Result<Option<Vec<u8>>, &'static str> {
        super::shrink(data, &AtomicBool::new(false), &mut (64 * 1024 * 1024))
    }
    #[test]
    fn exhausted_work_budget_and_cancellation_preserve_original() {
        let source = fixture();
        assert!(super::shrink(&source, &AtomicBool::new(false), &mut 0)
            .unwrap_err()
            .contains("budget"));
        assert!(
            super::shrink(&source, &AtomicBool::new(true), &mut (u64::MAX - 1))
                .unwrap_err()
                .contains("cancelled")
        );
    }
    fn fixture_with_format(format: ImageFormat) -> Vec<u8> {
        let picture = image::RgbImage::from_fn(4096, 4, |x, _| {
            image::Rgb([
                (x % 251) as u8,
                ((x * 7) % 253) as u8,
                ((x * 37) % 255) as u8,
            ])
        });
        let mut encoded = Cursor::new(Vec::new());
        picture.write_to(&mut encoded, format).unwrap();
        let encoded = encoded.into_inner();
        let mut bin = vec![1, 2, 3, 4, 5, 6, 7, 8];
        bin.extend(&encoded);
        bin.resize(aligned(bin.len()), 0);
        let mut text=serde_json::to_vec(&serde_json::json!({"asset":{"version":"2.0"},"buffers":[{"byteLength":bin.len()}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":8,"target":34962},{"buffer":0,"byteOffset":8,"byteLength":encoded.len()}],"accessors":[{"bufferView":0}],"images":[{"bufferView":1,"mimeType":if format==ImageFormat::Jpeg {"image/jpeg"} else {"image/png"}}]})).unwrap();
        text.resize(aligned(text.len()), b' ');
        let mut out = Vec::new();
        for n in [
            0x46546c67u32,
            2,
            (28 + text.len() + bin.len()) as u32,
            text.len() as u32,
            0x4e4f534a,
        ] {
            out.extend(n.to_le_bytes());
        }
        out.extend(text);
        out.extend((bin.len() as u32).to_le_bytes());
        out.extend(0x004e4942u32.to_le_bytes());
        out.extend(bin);
        out
    }
    fn fixture() -> Vec<u8> {
        fixture_with_format(ImageFormat::Png)
    }
    fn change_json(data: &[u8], mutate: impl FnOnce(&mut Value)) -> Vec<u8> {
        let end = 20 + word(data, 12).unwrap();
        let mut json: Value = serde_json::from_slice(&data[20..end]).unwrap();
        mutate(&mut json);
        let mut text = serde_json::to_vec(&json).unwrap();
        text.resize(aligned(text.len()), b' ');
        let tail = &data[end..];
        let mut out = Vec::new();
        for n in [
            0x46546c67u32,
            2,
            (20 + text.len() + tail.len()) as u32,
            text.len() as u32,
            0x4e4f534a,
        ] {
            out.extend(n.to_le_bytes());
        }
        out.extend(text);
        out.extend(tail);
        out
    }
    #[test]
    fn real_jpeg_texture_remains_jpeg_and_shrinks() {
        let source = fixture_with_format(ImageFormat::Jpeg);
        let out = shrink(&source).unwrap().unwrap();
        let end = 20 + word(&out, 12).unwrap();
        let json: Value = serde_json::from_slice(&out[20..end]).unwrap();
        assert_eq!(json["images"][0]["mimeType"], "image/jpeg");
        let v = &json["bufferViews"][1];
        let start = end + 8 + v["byteOffset"].as_u64().unwrap() as usize;
        let len = v["byteLength"].as_u64().unwrap() as usize;
        let picture =
            image::load_from_memory_with_format(&out[start..start + len], ImageFormat::Jpeg)
                .unwrap();
        assert_eq!((picture.width(), picture.height()), (2048, 2));
        assert!(out.len() < source.len());
    }
    #[test]
    fn unknown_extensions_overlaps_shared_views_and_invalid_metadata_preserve_original() {
        let source = fixture();
        for changed in [
            change_json(&source, |j| {
                j["extensionsUsed"] = serde_json::json!(["EXT_meshopt_compression"])
            }),
            change_json(&source, |j| {
                j["extensions"] = serde_json::json!({"surprise":{"byteOffset":0}})
            }),
            change_json(&source, |j| {
                j["bufferViews"][1]["byteOffset"] = Value::from(4)
            }),
            change_json(&source, |j| {
                j["accessors"][0]["bufferView"] = Value::from(1)
            }),
            change_json(&source, |j| j["asset"]["version"] = Value::from("1.0")),
            change_json(&source, |j| {
                j["bufferViews"][1]["buffer"] = Value::from("0")
            }),
        ] {
            assert!(shrink(&changed).is_err());
        }
    }
    #[test]
    fn real_png_texture_shrinks_without_changing_geometry_or_source() {
        let source = fixture();
        let copy = source.clone();
        let out = shrink(&source).unwrap().expect("real image must shrink");
        assert_eq!(source, copy);
        assert!(out.len() < source.len());
        let end = 20 + word(&out, 12).unwrap();
        let json: Value = serde_json::from_slice(&out[20..end]).unwrap();
        let bin = &out[end + 8..];
        assert_eq!(&bin[..8], &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(json["bufferViews"][0]["target"], 34962);
        let view = &json["bufferViews"][1];
        let start = view["byteOffset"].as_u64().unwrap() as usize;
        let len = view["byteLength"].as_u64().unwrap() as usize;
        let image = image::load_from_memory_with_format(&bin[start..start + len], ImageFormat::Png)
            .unwrap();
        assert_eq!(image.width(), 2048);
        assert_eq!(image.height(), 2);
        assert_eq!(word(&out, 8), Some(out.len()));
    }
    #[test]
    fn invalid_header_and_unknown_layout_keep_original() {
        assert!(shrink(b"not glb").is_err());
        let mut glb = fixture();
        glb[8..12].copy_from_slice(&1u32.to_le_bytes());
        assert!(shrink(&glb).is_err());
    }
}
