//! Declarative keyboard controls for captured public pages. No project source is executed here.
use serde::{Deserialize, Serialize};
use std::io;

pub const LAYOUT: &str = "data/touch.json";
pub const WORDS: &str = "data/words.json";
pub const SCRIPT: &str = "cadre-touch-controls.js";
pub const MAX_LAYOUT: u64 = 16 * 1024;
pub const MAX_WORDS: u64 = 1024 * 1024;
pub const MAX_HTML: u64 = 4 * 1024 * 1024;
const MARKER: &str = "data-cadre-touch-controls";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLayout {
    stick: Option<serde_json::Value>,
    #[serde(default)]
    buttons: Vec<RawButton>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawButton {
    key: String,
    id: Option<String>,
    label: Option<serde_json::Value>,
    word: Option<String>,
    #[serde(default)]
    hidden: bool,
}
#[derive(Serialize)]
struct Layout {
    stick: Option<[String; 4]>, // up, right, down, left
    buttons: Vec<Button>,
}
#[derive(Serialize)]
struct Button {
    key: String,
    id: String,
    labels: [String; 3], // en, zh, ja
    hidden: bool,
}
pub struct Patch {
    pub html: Vec<u8>,
    pub script: Vec<u8>,
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("Touch controls: {message}"),
    )
}
fn key(code: &str) -> bool {
    matches!(
        code,
        "ArrowUp"
            | "ArrowRight"
            | "ArrowDown"
            | "ArrowLeft"
            | "Space"
            | "Enter"
            | "Escape"
            | "Tab"
            | "Backspace"
            | "ShiftLeft"
            | "ShiftRight"
            | "ControlLeft"
            | "ControlRight"
            | "AltLeft"
            | "AltRight"
    ) || code
        .strip_prefix("Key")
        .is_some_and(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_uppercase())
        || code
            .strip_prefix("Digit")
            .is_some_and(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_digit())
        || (1..=12).any(|n| code == format!("F{n}"))
}
fn name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 32
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
fn text(value: Option<&serde_json::Value>) -> Option<String> {
    let s = value?.as_str()?.trim();
    if s.is_empty() {
        None
    } else {
        Some(s.chars().take(12).collect())
    }
}
fn labels(
    raw: Option<&serde_json::Value>,
    word: Option<&serde_json::Value>,
    key: &str,
) -> [String; 3] {
    let all = text(raw);
    let fallback = all
        .clone()
        .or_else(|| {
            ["en", "zh", "ja"]
                .into_iter()
                .find_map(|l| text(raw?.get(l)))
        })
        .unwrap_or_else(|| {
            key.strip_prefix("Key")
                .or_else(|| key.strip_prefix("Digit"))
                .unwrap_or(key)
                .into()
        });
    ["en", "zh", "ja"].map(|l| {
        text(word.and_then(|w| w.get(l)))
            .or_else(|| all.clone())
            .or_else(|| text(raw.and_then(|r| r.get(l))))
            .unwrap_or_else(|| fallback.clone())
    })
}
fn parse(bytes: &[u8], words: Option<&[u8]>) -> io::Result<Layout> {
    if bytes.len() as u64 > MAX_LAYOUT {
        return Err(invalid("data/touch.json exceeds 16 KiB"));
    }
    let raw: RawLayout = serde_json::from_slice(bytes)
        .map_err(|_| invalid("invalid declarative data/touch.json"))?;
    if raw.buttons.len() > 6 {
        return Err(invalid("at most six buttons are supported"));
    }
    let stick = match raw.stick {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) if s == "wasd" => {
            Some(["KeyW", "KeyD", "KeyS", "KeyA"].map(str::to_owned))
        }
        Some(serde_json::Value::String(s)) if s == "arrows" => {
            Some(["ArrowUp", "ArrowRight", "ArrowDown", "ArrowLeft"].map(str::to_owned))
        }
        Some(serde_json::Value::Object(map)) if map.len() == 4 => {
            let mut codes = Vec::new();
            for field in ["up", "right", "down", "left"] {
                let code = map
                    .get(field)
                    .and_then(|v| v.as_str())
                    .filter(|s| key(s))
                    .ok_or_else(|| invalid("invalid stick key"))?;
                codes.push(code.into());
            }
            Some(codes.try_into().unwrap())
        }
        _ => return Err(invalid("stick must be wasd, arrows or four declared keys")),
    };
    let words: Option<serde_json::Value> = match words {
        Some(b) if b.len() as u64 > MAX_WORDS => {
            return Err(invalid("data/words.json exceeds 1 MiB"))
        }
        Some(b) => serde_json::from_slice(b).ok(),
        None => None,
    };
    let mut ids = std::collections::BTreeSet::from(["stick".to_owned()]);
    let mut buttons = Vec::new();
    for (i, b) in raw.buttons.into_iter().enumerate() {
        if !key(&b.key) {
            return Err(invalid("unsupported button key"));
        }
        if b.word.as_ref().is_some_and(|w| {
            w.len() > 80
                || !w
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        }) {
            return Err(invalid("invalid word identifier"));
        }
        if b.label
            .as_ref()
            .is_some_and(|v| !v.is_string() && !v.is_object())
        {
            return Err(invalid("label must be text or a language map"));
        }
        if let Some(serde_json::Value::Object(map)) = &b.label {
            if map.iter().any(|(key, value)| {
                !matches!(key.as_str(), "en" | "zh" | "ja") || !value.is_string()
            }) {
                return Err(invalid("label map accepts only en/zh/ja string values"));
            }
        }
        let id = b.id.unwrap_or_else(|| format!("button-{i}"));
        if !name(&id) || !ids.insert(id.clone()) {
            return Err(invalid("button ids must be unique; stick is reserved"));
        }
        let word = b
            .word
            .as_ref()
            .and_then(|id| words.as_ref()?.get("words")?.get(id));
        buttons.push(Button {
            labels: labels(b.label.as_ref(), word, &b.key),
            key: b.key,
            id,
            hidden: b.hidden,
        });
    }
    if stick.is_none() && buttons.is_empty() {
        return Err(invalid("layout has no controls"));
    }
    Ok(Layout { stick, buttons })
}

/// Scan bounded UTF-8 HTML. Accept only an actual closing body outside comments,
/// quoted attributes and raw-text elements. Refuse base URLs and ambiguous markup;
/// never repair a game page or weaken its CSP. The generated script is external.
fn insertion(
    html: &str,
    expected: &str,
    marker_name: &str,
    early: bool,
) -> io::Result<(usize, bool)> {
    let lower = html.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut at = 0;
    let mut body_end = None;
    let mut marker = None;
    let mut head_at = None;
    while at < bytes.len() {
        let Some(found) = lower[at..].find('<') else {
            break;
        };
        if early && head_at.is_none() && !lower[at..at + found].trim().is_empty() {
            return Err(invalid("text before explicit head is unsupported"));
        }
        at += found;
        if lower[at..].starts_with("<!--") {
            at += 4;
            let length = lower[at..]
                .find("-->")
                .ok_or_else(|| invalid("unclosed HTML comment"))?;
            let comment = &lower[at..at + length];
            if comment.starts_with('>') || comment.starts_with("->") || comment.contains("--") {
                return Err(invalid("ambiguous HTML comment"));
            }
            at += length + 3;
            continue;
        }
        if lower[at..].starts_with("<!") {
            let length = lower[at..]
                .find('>')
                .ok_or_else(|| invalid("unclosed HTML declaration"))?
                + 1;
            if lower[at..at + length].trim() != "<!doctype html>" {
                return Err(invalid(
                    "only a plain HTML doctype declaration is supported",
                ));
            }
            at += length;
            continue;
        }
        let start = at;
        at += 1;
        let closing = bytes.get(at) == Some(&b'/');
        if closing {
            at += 1;
        }
        let name_start = at;
        if !bytes.get(at).is_some_and(u8::is_ascii_alphabetic) {
            return Err(invalid(
                "ambiguous HTML tag start; escape literal less-than signs",
            ));
        }
        while bytes
            .get(at)
            .is_some_and(|b| !b.is_ascii_whitespace() && !matches!(b, b'/' | b'>'))
        {
            if !bytes[at].is_ascii_alphanumeric() && !matches!(bytes[at], b'-' | b'_' | b':' | b'.')
            {
                return Err(invalid("unsupported HTML tag name"));
            }
            at += 1;
        }
        let tag = &lower[name_start..at];
        // Parse attributes conservatively: quotes in bare values/names must not
        // hide a later tag which the browser would recognize independently.
        loop {
            while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
                at += 1;
            }
            match bytes.get(at) {
                Some(b'>') => {
                    at += 1;
                    break;
                }
                Some(b'/') if bytes.get(at + 1) == Some(&b'>') => {
                    at += 2;
                    break;
                }
                None => return Err(invalid("unclosed HTML tag")),
                _ if closing => return Err(invalid("unsupported closing-tag attributes")),
                _ => {}
            }
            let attribute_start = at;
            while bytes.get(at).is_some_and(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':' | b'.')
            }) {
                at += 1;
            }
            if at == attribute_start {
                return Err(invalid("unsupported HTML attribute name"));
            }
            while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
                at += 1;
            }
            if bytes.get(at) != Some(&b'=') {
                continue;
            }
            at += 1;
            while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
                at += 1;
            }
            if let Some(quote @ (b'\'' | b'"')) = bytes.get(at).copied() {
                at += 1;
                while bytes.get(at).is_some_and(|b| *b != quote) {
                    at += 1;
                }
                if bytes.get(at) != Some(&quote) {
                    return Err(invalid("unclosed quoted HTML attribute"));
                }
                at += 1;
                if !bytes
                    .get(at)
                    .is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'>'))
                {
                    return Err(invalid("ambiguous quoted HTML attribute"));
                }
            } else {
                let value_start = at;
                while bytes
                    .get(at)
                    .is_some_and(|b| !b.is_ascii_whitespace() && *b != b'>')
                {
                    if matches!(bytes[at], b'<' | b'=' | b'\'' | b'"' | b'`') {
                        return Err(invalid("ambiguous bare HTML attribute"));
                    }
                    at += 1;
                }
                if at == value_start {
                    return Err(invalid("missing HTML attribute value"));
                }
            }
        }
        if early {
            if tag == "meta" && lower[start..at].contains("http-equiv") {
                return Err(invalid(
                    "HTTP-equivalent meta tags are unsupported for phone insertion",
                ));
            }
            if tag == "meta"
                && lower[start..at].contains("charset")
                && marker.is_none()
                && at.saturating_add(expected.len()) > 1024
            {
                return Err(invalid("phone insertion would move an encoding declaration beyond the first 1024 bytes"));
            }
            if tag == "head" && !closing {
                if head_at.replace(at).is_some() {
                    return Err(invalid("multiple HTML heads are unsupported"));
                }
            } else if head_at.is_none() && (tag != "html" || closing) {
                return Err(invalid("an explicit head must precede page content"));
            }
        }
        if matches!(tag, "select" | "frameset" | "frame") {
            return Err(invalid(
                "HTML select/frameset parsing contexts are unsupported with touch controls",
            ));
        }
        if matches!(tag, "svg" | "math") {
            return Err(invalid(
                "inline foreign HTML content is unsupported with touch controls",
            ));
        }
        if tag == "base" && !closing {
            return Err(invalid("HTML base URLs are unsupported"));
        }
        if lower[start..at].contains(marker_name) {
            if marker.is_some() || !html[start..].starts_with(expected) {
                return Err(invalid("conflicting touch script marker"));
            }
            marker = Some(start);
        }
        if tag == "body" && closing {
            body_end = Some(start);
        }
        if !closing
            && matches!(
                tag,
                "script"
                    | "style"
                    | "textarea"
                    | "title"
                    | "xmp"
                    | "iframe"
                    | "noembed"
                    | "noframes"
                    | "noscript"
                    | "plaintext"
                    | "template"
            )
        {
            // Templates and plaintext need a full parser; reject rather than guess.
            if matches!(tag, "plaintext" | "template") {
                return Err(invalid(
                    "HTML plaintext/templates are unsupported with touch controls",
                ));
            }
            let needle = format!("</{tag}");
            loop {
                let end = lower[at..]
                    .find(&needle)
                    .ok_or_else(|| invalid("unclosed raw-text HTML element"))?
                    + at;
                if tag == "script"
                    && (lower[at..end].contains("<!--") || lower[at..end].contains("<script"))
                {
                    return Err(invalid(
                        "escaped script markup is unsupported with touch controls",
                    ));
                }
                let next = bytes.get(end + needle.len());
                if next.is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'>')) {
                    at = end;
                    break;
                }
                at = end + needle.len();
            }
        }
    }
    let end = body_end.ok_or_else(|| invalid("page must have an explicit closing body"))?;
    if early {
        let head = head_at.ok_or_else(|| invalid("page must have an explicit head"))?;
        if marker.is_some_and(|at| at != head) {
            return Err(invalid("phone runtime must be first in the head"));
        }
        return Ok((head, marker.is_some()));
    }
    if marker.is_some_and(|at| at > end) {
        return Err(invalid("touch script must be inside the body"));
    }
    Ok((end, marker.is_some()))
}

/// Reuse the conservative scanner for an early export-only runtime.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub(crate) fn phone_insertion(html: &str, expected: &str) -> io::Result<(usize, bool)> {
    insertion(html, expected, "data-cadre-phone-runtime", true)
}

pub fn prepare(
    layout: &[u8],
    words: Option<&[u8]>,
    html: &[u8],
    entry: &str,
    existing: Option<&[u8]>,
) -> io::Result<Patch> {
    let layout = parse(layout, words)?;
    if html.len() as u64 > MAX_HTML {
        return Err(invalid("HTML entry exceeds 4 MiB"));
    }
    // Stateful legacy encodings can reinterpret ASCII tag delimiters after ESC.
    // Refuse their transition byte even though it is itself valid UTF-8.
    if html.contains(&0x1b) {
        return Err(invalid("HTML encoding escape transitions are unsupported"));
    }
    let html = std::str::from_utf8(html).map_err(|_| invalid("HTML must be UTF-8"))?;
    let prefix = "../".repeat(entry.bytes().filter(|b| *b == b'/').count());
    let tag = format!("<script src=\"{prefix}{SCRIPT}\" {MARKER} defer></script>");
    let (at, has_script) = insertion(html, &tag, MARKER, false)?;
    let mut output = html.to_owned();
    if !has_script {
        output.insert_str(at, &tag);
    }
    // ASCII JSON keeps labels exact even when a static page declares another
    // legacy charset; supplementary characters use a UTF-16 surrogate pair.
    let mut json = String::new();
    for ch in serde_json::to_string(&layout)?.chars() {
        if ch.is_ascii() {
            json.push(ch);
        } else {
            for unit in ch.encode_utf16(&mut [0; 2]) {
                json.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    let script = format!(
        "(() => {{\nconst layout = {};\n{}\n}})();\n",
        json,
        include_str!("runtime.js")
    )
    .into_bytes();
    match existing {
        Some(bytes) if bytes == script && has_script => {}
        None if !has_script => {}
        _ => {
            return Err(invalid(
                "generated script name or declaration conflicts; review the original output",
            ))
        }
    }
    Ok(Patch {
        html: output.into_bytes(),
        script,
    })
}

#[cfg(test)]
mod tests;
