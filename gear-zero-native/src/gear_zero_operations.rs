//! Finite Gear Zero generation vocabulary; advertised parameters never widen it.
use crate::{
    asset_studio::StudioError, gear_zero_allowance as allowance, gear_zero_wallet as wallet,
};
use serde_json::{json, Value};
type Result<T> = std::result::Result<T, StudioError>;
pub(super) const OPERATIONS: &[&str] = &[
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
pub(super) fn operation(params: &Value) -> Result<&str> {
    let operation = params
        .get("operation")
        .and_then(Value::as_str)
        .unwrap_or("gemini.generate");
    if !OPERATIONS.contains(&operation) {
        return Err(invalid("Choose a supported generation operation."));
    }
    Ok(operation)
}
pub(super) fn price(wallet: &Value, operation: &str) -> Result<u64> {
    let alias = match operation {
        "gemini.generate" => "image.generate",
        "gemini.edit" => "image.edit",
        _ => operation,
    };
    wallet::coins(&wallet["prices"][operation])
        .or_else(|| wallet::coins(&wallet["prices"][alias]))
        .ok_or_else(|| {
            StudioError::new(
                "PRICE_UNAVAILABLE",
                "Gear Zero did not name this operation's price. Nothing was submitted.",
            )
        })
}
pub(super) fn input(params: &Value) -> Result<(&str, Value, u64)> {
    let id = params["requestId"]
        .as_str()
        .filter(|id| allowance::request_id(id))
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
    let mut body = json!({"operation":operation,"prompt":prompt,"parameters":parameters});
    for (field, prefix) in [
        ("inputId", "geninput_"),
        ("inputAssetId", "genasset_"),
        ("sourceAssetId", "genasset_"),
        ("sourceJobId", "genjob_"),
    ] {
        if let Some(value) = params.get(field) {
            if !value
                .as_str()
                .is_some_and(|id| allowance::resource_id(id, prefix))
            {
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
        let mut views = std::collections::HashSet::new();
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
                        allowance::resource_id(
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
    let cost = wallet::coins(&params["expectedCoinCost"])
        .ok_or_else(|| invalid("Read the exact native operation quote before submitting."))?;
    Ok((id, body, cost))
}
pub(super) fn advertised(
    capabilities: &Value,
    operation: &str,
    parameters: &Value,
) -> Result<Value> {
    let descriptor = capabilities["operations"]
        .as_array()
        .filter(|a| a.len() <= 256)
        .and_then(|a| {
            a.iter()
                .find(|v| v["operation"] == operation && v["available"] == true)
        })
        .ok_or_else(|| {
            StudioError::new(
                "GENERATION_UNAVAILABLE",
                "This account does not list that operation as available.",
            )
        })?;
    for (key, value) in parameters
        .as_object()
        .ok_or_else(|| invalid("Invalid parameters."))?
    {
        let shape = descriptor["parameters"]
            .as_object()
            .and_then(|p| p.get(key))
            .ok_or_else(|| {
                invalid("The account did not advertise one of these operation parameters.")
            })?;
        if shape
            .get("enum")
            .and_then(Value::as_array)
            .is_some_and(|options| !options.contains(value))
        {
            return Err(invalid("Choose an advertised parameter value."));
        }
        let kind = shape["type"].as_str().unwrap_or("");
        if match kind {
            "string" => !value.is_string(),
            "boolean" => !value.is_boolean(),
            "number" => !value.is_number(),
            "integer" => !value.is_i64() && !value.is_u64(),
            "array" => !value.is_array(),
            _ => false,
        } {
            return Err(invalid("Use the advertised parameter type."));
        }
        if let Some(number) = value.as_f64() {
            for (field, lower) in [
                ("minimum", true),
                ("min", true),
                ("maximum", false),
                ("max", false),
            ] {
                if shape[field].as_f64().is_some_and(|bound| {
                    if lower {
                        number < bound
                    } else {
                        number > bound
                    }
                }) {
                    return Err(invalid("The parameter is outside its advertised range."));
                }
            }
        }
    }
    Ok(descriptor.clone())
}

pub(super) struct LocalInput {
    pub path: String,
    pub format: String,
    pub sha256: String,
    pub bytes: Vec<u8>,
}
pub(super) fn local_input(
    root: &std::path::Path,
    params: &Value,
    operation: &str,
) -> Result<Option<LocalInput>> {
    let Some(path) = params.get("inputPath") else {
        return Ok(None);
    };
    let path = path
        .as_str()
        .filter(|p| !p.is_empty() && p.len() <= 1024)
        .ok_or_else(|| invalid("Choose a bounded game-relative input path."))?;
    if params.get("inputId").is_some() || params.get("inputAssetId").is_some() {
        return Err(invalid("Choose a local file or one server input identity."));
    }
    let format = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let image = ["png", "jpg", "jpeg", "webp"].contains(&format.as_str());
    let sound = ["wav", "mp3", "ogg", "m4a"].contains(&format.as_str());
    let takes_image = [
        "gemini.generate",
        "gemini.edit",
        "tripo.image",
        "tripo.character",
        "seedance.image",
    ]
    .contains(&operation);
    let takes_sound = ["elevenlabs.isolate", "elevenlabs.voice-change"].contains(&operation);
    if !(takes_image && image || takes_sound && sound) {
        return Err(invalid(
            "The selected operation cannot use this input kind.",
        ));
    }
    let bytes =
        crate::asset_studio::native_files::read(root, std::path::Path::new(path), 4 * 1024 * 1024)?;
    let sha256 = crate::gear_zero_api::digest(&bytes);
    if bytes.is_empty() || params["expectedInputSha256"] != sha256 {
        return Err(invalid(
            "The input changed or is missing. Inspect it again before execution.",
        ));
    }
    Ok(Some(LocalInput {
        path: path.into(),
        format,
        sha256,
        bytes,
    }))
}
pub(super) fn job_summary(value: &Value) -> Value {
    let mut ids = Vec::new();
    if let Some(id) = value["assetId"]
        .as_str()
        .filter(|id| allowance::resource_id(id, "genasset_"))
    {
        ids.push(id);
    }
    if let Some(assets) = value["assets"].as_array().filter(|a| a.len() <= 16) {
        for asset in assets {
            if let Some(id) = asset["assetId"]
                .as_str()
                .filter(|id| allowance::resource_id(id, "genasset_"))
            {
                if ids.len() < 16 && !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
    }
    json!({"jobId":value["jobId"],"status":value["status"],"assets":ids})
}

pub(super) fn local_references(
    root: &std::path::Path,
    params: &Value,
) -> Result<Vec<(usize, LocalInput)>> {
    let mut files = Vec::new();
    if let Some(references) = params["references"].as_array() {
        for (index, reference) in references.iter().enumerate() {
            if reference.get("inputPath").is_some() {
                let file = local_input(root, reference, "tripo.image")?
                    .ok_or_else(|| invalid("Missing multiview input."))?;
                files.push((index, file));
            }
        }
    }
    Ok(files)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn job_summary_never_exceeds_host_asset_limit() {
        let summary = job_summary(
            &json!({"assetId":"genasset_top","assets":(0..16).map(|n|json!({"assetId":format!("genasset_{n}")})).collect::<Vec<_>>()}),
        );
        assert_eq!(summary["assets"].as_array().unwrap().len(), 16);
        assert_eq!(summary["assets"][0], "genasset_top");
    }
    #[test]
    fn parameters_must_match_advertised_keys_types_enums_and_bounds() {
        let caps = json!({"operations":[{"operation":"seedance.text","available":true,"parameters":{"duration":{"type":"integer","minimum":1,"maximum":10},"ratio":{"type":"string","enum":["1:1","16:9"]}}}]});
        advertised(&caps, "seedance.text", &json!({"duration":5,"ratio":"1:1"})).unwrap();
        for params in [
            json!({"duration":0}),
            json!({"duration":11}),
            json!({"duration":"5"}),
            json!({"duration":1.5}),
            json!({"ratio":"unknown"}),
            json!({"unknown":true}),
        ] {
            assert!(advertised(&caps, "seedance.text", &params).is_err());
        }
        assert!(advertised(&caps, "elevenlabs.music", &json!({})).is_err());
    }
}
