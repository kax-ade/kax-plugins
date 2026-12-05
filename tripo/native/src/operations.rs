//! Pure Gear Zero operation input validation used by Tripo's free-first coin gate.

use std::collections::HashSet;

use cadre_plugin_studio_common::{StudioError, StudioResult};
use serde_json::{json, Value};

const MAX_COINS: u64 = 100_000_000;

const OPERATIONS: &[&str] = &[
    "gemini.generate",
    "gemini.edit",
    "tripo.text",
    "tripo.image",
    "tripo.multiview",
    "tripo.character",
    "tripo.texture",
    "tripo.lowpoly",
    "tripo.stylize",
    "tripo.convert",
    "tripo.prerig",
    "tripo.rig",
    "tripo.animate",
    "seedance.text",
    "seedance.image",
    "elevenlabs.sfx",
    "elevenlabs.music",
    "elevenlabs.tts",
    "elevenlabs.isolate",
    "elevenlabs.voice-change",
];

fn invalid(message: &str) -> StudioError {
    StudioError::new("INVALID_PARAMS", message)
}

fn request_id(value: &str) -> bool {
    (16..=80).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn resource_id(value: &str, prefix: &str) -> bool {
    value.len() > prefix.len()
        && value.len() <= 128
        && value.starts_with(prefix)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn coins(value: &Value) -> Option<u64> {
    value.as_u64().filter(|n| *n <= MAX_COINS)
}

fn operation(params: &Value) -> StudioResult<&str> {
    let op = params
        .get("operation")
        .and_then(Value::as_str)
        .unwrap_or("gemini.generate");
    if !OPERATIONS.contains(&op) {
        return Err(invalid("Choose a supported generation operation."));
    }
    Ok(op)
}

pub fn input(params: &Value) -> StudioResult<(&str, Value, u64)> {
    let id = params["requestId"]
        .as_str()
        .filter(|id| request_id(id))
        .ok_or_else(|| invalid("Supply a stable request ID."))?;
    let operation = operation(params)?;
    let prompt = params.get("prompt").and_then(Value::as_str).unwrap_or("");
    if prompt.chars().count() > 4000 || prompt.len() > 16000 || prompt.contains('\0') {
        return Err(invalid("Use at most 4000 prompt characters."));
    }
    if [
        "gemini.generate",
        "tripo.text",
        "seedance.text",
        "elevenlabs.sfx",
        "elevenlabs.music",
        "elevenlabs.tts",
    ]
    .contains(&operation)
        && prompt.trim().is_empty()
    {
        return Err(invalid("Describe what to generate."));
    }
    let parameters = params
        .get("parameters")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let object = parameters
        .as_object()
        .filter(|p| p.len() <= 32)
        .ok_or_else(|| invalid("Use a bounded parameters object."))?;
    if serde_json::to_vec(&parameters).map_or(true, |p| p.len() > 8192)
        || object.iter().any(|(k, v)| {
            k.len() > 80
                || k.contains('\0')
                || !(v.is_boolean()
                    || v.is_number()
                    || v.as_str()
                        .is_some_and(|s| s.len() <= 1000 && !s.contains('\0'))
                    || v.as_array().is_some_and(|a| {
                        a.len() <= 32
                            && a.iter().all(|s| {
                                s.as_str()
                                    .is_some_and(|s| s.len() <= 160 && !s.contains('\0'))
                            })
                    }))
        })
    {
        return Err(invalid("Unsupported or oversized generation parameters."));
    }
    let mut body = json!({"operation": operation, "prompt": prompt, "parameters": parameters});
    for (field, prefix) in [
        ("inputId", "geninput_"),
        ("inputAssetId", "genasset_"),
        ("sourceAssetId", "genasset_"),
        ("sourceJobId", "genjob_"),
    ] {
        if let Some(value) = params.get(field) {
            if !value.as_str().is_some_and(|id| resource_id(id, prefix)) {
                return Err(invalid("Invalid generation source identity."));
            }
            body[field] = value.clone();
        }
    }
    if let Some(references) = params.get("references") {
        let references = references
            .as_array()
            .filter(|r| (2..=4).contains(&r.len()))
            .ok_or_else(|| invalid("Use two to four multiview references."))?;
        let mut views = HashSet::new();
        for reference in references {
            let view = reference["view"]
                .as_str()
                .filter(|v| ["front", "left", "back", "right"].contains(v))
                .ok_or_else(|| invalid("Choose a valid multiview side."))?;
            let asset = reference.get("inputAssetId");
            let input = reference.get("inputId");
            let local = reference.get("inputPath").is_some();
            let valid = if local {
                asset.is_none()
                    && input.is_none()
                    && reference.as_object().is_some_and(|r| r.len() == 3)
                    && reference["inputPath"]
                        .as_str()
                        .is_some_and(|p| !p.is_empty() && p.len() <= 1024)
                    && reference["expectedInputSha256"]
                        .as_str()
                        .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            } else {
                asset.is_some() != input.is_some()
                    && reference.as_object().is_some_and(|r| r.len() == 2)
                    && asset.or(input).and_then(Value::as_str).is_some_and(|id| {
                        resource_id(
                            id,
                            if asset.is_some() {
                                "genasset_"
                            } else {
                                "geninput_"
                            },
                        )
                    })
            };
            if !views.insert(view) || !valid {
                return Err(invalid(
                    "Choose one distinct input identity or fingerprinted file for each side.",
                ));
            }
        }
        if operation != "tripo.multiview" || !views.contains("front") {
            return Err(invalid(
                "Multiview requires a front reference and its own operation.",
            ));
        }
        body["references"] = json!(references);
    }
    let has_input = body.get("inputId").is_some()
        || body.get("inputAssetId").is_some()
        || params.get("inputPath").is_some();
    if body.get("sourceAssetId").is_some() && body.get("sourceJobId").is_some() {
        return Err(invalid("Choose one retained model source."));
    }
    if has_input
        && ![
            "gemini.generate",
            "gemini.edit",
            "tripo.image",
            "tripo.character",
            "seedance.image",
            "elevenlabs.isolate",
            "elevenlabs.voice-change",
        ]
        .contains(&operation)
    {
        return Err(invalid(
            "This operation does not accept an input image or sound.",
        ));
    }
    if body.get("inputId").is_some() && body.get("inputAssetId").is_some() {
        return Err(invalid("Choose one input identity."));
    }
    if [
        "gemini.edit",
        "tripo.image",
        "seedance.image",
        "elevenlabs.isolate",
        "elevenlabs.voice-change",
    ]
    .contains(&operation)
        && !has_input
    {
        return Err(invalid("This operation requires an input."));
    }
    if [
        "tripo.texture",
        "tripo.lowpoly",
        "tripo.stylize",
        "tripo.convert",
        "tripo.prerig",
        "tripo.rig",
        "tripo.animate",
    ]
    .contains(&operation)
        && body.get("sourceAssetId").is_none()
        && body.get("sourceJobId").is_none()
    {
        return Err(invalid(
            "This operation requires a retained model asset or job.",
        ));
    }
    if operation == "tripo.multiview" && body.get("references").is_none() {
        return Err(invalid("Multiview requires two to four references."));
    }
    let cost = coins(&params["expectedCoinCost"])
        .ok_or_else(|| invalid("Read the exact native operation quote before submitting."))?;
    Ok((id, body, cost))
}
