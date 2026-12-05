//! Optimize fonts only in the disposable build copy, before Godot imports it.
use regex::Regex;
use rustix::fs::{openat, renameat, unlinkat, AtFlags, Dir, FileType, Mode, OFlags};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, Read, Write},
    os::fd::OwnedFd,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        LazyLock,
    },
};

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const READ: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NONBLOCK);
const TEXT_LIMIT: u64 = 16 * 1024 * 1024;
const TOTAL_TEXT: u64 = 128 * 1024 * 1024;
const FONT_LIMIT: u64 = 64 * 1024 * 1024;
const TOTAL_FONTS: u64 = 128 * 1024 * 1024;
static OUTSIDE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
    r"\b(?:LineEdit|TextEdit|CodeEdit|ClassDB|RichTextLabel|bbcode_enabled|parse_bbcode|append_text|get_font_name|get_font_names|get_font_style_name|get_opentype_name_strings|get_supported_chars|font_get_supported_chars|decode_var|decode_var_size|get_joy_name|get_joy_info|as_text|as_text_keycode|as_text_physical_keycode|get_meta|get_meta_list|GDScript|CSharpScript|ScriptExtension|source_code|set_script|reload|set|StreamPeer|StreamPeerBuffer|PacketPeer|TextServer|TextServerManager|get_singleton|JSON|ConfigFile|Expression|str_to_var)\b|",
    r"\b(?:uri_decode|xml_unescape|c_unescape|hex_decode|base64_to_utf8|parse_utf8|parse_utf16|parse_utf32)\b|\.unicode\b|\bclipboard_get\b|\b(?:HTTPRequest|HTTPClient|WebSocketPeer|WebSocketMultiplayerPeer|ENetMultiplayerPeer|WebRTCPeerConnection|WebRTCMultiplayerPeer|StreamPeerTCP|PacketPeerUDP|UDPServer|TCPServer|JavaScriptObject|JavaScriptBridge|FileAccess|DirAccess|ResourceLoader|DisplayServer|Marshalls)\b|",
    r"\bbytes_to_var(?:_with_objects)?\b|\[[cC][hH][aA][rR]\s*=|\btop\b|\bcall(?:v|_deferred)?\b|\bCallable\b|\b(?:char|chr)\b|%c|\bget_string_from_(?:ascii|utf8|utf16|utf32|wchar)\b|\bOS\b|@rpc\b|user://"
)).unwrap()
});
static UNCERTAIN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\\[xU0-7]|&(?:#[xX]?[0-9a-fA-F]+|[a-zA-Z]+);").unwrap());

#[derive(Debug, Default)]
pub(super) struct Report {
    pub lines: Vec<String>,
}
struct Entry {
    path: String,
    bytes: u64,
    font: bool,
    text: bool,
}

fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
fn check(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::SeqCst) {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "font optimization cancelled",
        ))
    } else {
        Ok(())
    }
}
fn extension(path: &str) -> String {
    path.rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}
fn inventory(
    directory: &OwnedFd,
    prefix: &str,
    depth: usize,
    out: &mut Vec<Entry>,
    seen: &mut usize,
    cancel: &AtomicBool,
) -> io::Result<()> {
    check(cancel)?;
    if depth > 32 {
        return Err(invalid("directory depth exceeds font scan limit"));
    }
    let mut names = Vec::new();
    for entry in Dir::read_from(directory)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .to_str()
            .map_err(|_| invalid("non-UTF-8 packed name"))?;
        if matches!(name, "." | "..") {
            continue;
        }
        *seen += 1;
        if *seen > 20_000 {
            return Err(invalid("packed inventory exceeds 20000 entries"));
        }
        if name == ".gdignore" {
            return Ok(());
        }
        if name.starts_with('.') {
            continue;
        }
        if name.contains(['/', '\\']) {
            return Err(invalid("unsupported packed name"));
        }
        names.push(name.to_string());
    }
    names.sort();
    for name in names {
        check(cancel)?;
        let path = format!("{prefix}{name}");
        if path.len() > 512 {
            return Err(invalid("packed name exceeds scan limit"));
        }
        let fd = openat(directory, &name, READ, Mode::empty())?;
        let stat = rustix::fs::fstat(&fd)?;
        match FileType::from_raw_mode(stat.st_mode) {
            FileType::Directory => {
                inventory(&fd, &format!("{path}/"), depth + 1, out, seen, cancel)?
            }
            FileType::RegularFile => {
                if stat.st_size < 0 || stat.st_nlink != 1 {
                    return Err(invalid("packed file is not an independent regular copy"));
                }
                let ext = extension(&path);
                if matches!(
                    ext.as_str(),
                    "gdshader"
                        | "gdshaderinc"
                        | "glb"
                        | "scn"
                        | "res"
                        | "translation"
                        | "mo"
                        | "pck"
                        | "pak"
                        | "wasm"
                        | "cs"
                        | "dll"
                        | "so"
                        | "dylib"
                        | "gdextension"
                        | "lua"
                        | "py"
                        | "js"
                ) {
                    return Err(invalid(
                        "opaque scene, translation or executable text retains whole fonts",
                    ));
                }
                let font = matches!(ext.as_str(), "ttf" | "otf");
                let text = matches!(
                    ext.as_str(),
                    "gd" | "tscn"
                        | "tres"
                        | "json"
                        | "csv"
                        | "tsv"
                        | "po"
                        | "pot"
                        | "txt"
                        | "cfg"
                        | "godot"
                        | "xml"
                        | "yaml"
                        | "yml"
                        | "svg"
                        | "gltf"
                        | "uid"
                        | "import"
                ) && path != "assets/assets.json";
                let harmless = matches!(
                    ext.as_str(),
                    "png"
                        | "jpg"
                        | "jpeg"
                        | "webp"
                        | "bmp"
                        | "tga"
                        | "ico"
                        | "exr"
                        | "hdr"
                        | "ktx"
                        | "ktx2"
                        | "dds"
                        | "wav"
                        | "ogg"
                        | "mp3"
                        | "flac"
                        | "opus"
                        | "mp4"
                        | "webm"
                        | "ogv"
                        | "bin"
                        | "md"
                ) || path == "assets/assets.json";
                if !font && !text && !harmless {
                    return Err(invalid("unrecognized packed format retains whole fonts"));
                }
                out.push(Entry {
                    path,
                    bytes: stat.st_size as u64,
                    font,
                    text,
                });
            }
            _ => {
                return Err(invalid(
                    "links and special packed entries retain whole fonts",
                ))
            }
        }
    }
    Ok(())
}
fn parent(root: &OwnedFd, path: &str) -> io::Result<(OwnedFd, String)> {
    let mut dir = openat(root, ".", DIRECTORY, Mode::empty())?;
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        if part.is_empty() || matches!(part, "." | "..") || part.contains('\\') {
            return Err(invalid("invalid build-copy path"));
        }
        if parts.peek().is_none() {
            return Ok((dir, part.into()));
        }
        dir = openat(&dir, part, DIRECTORY, Mode::empty())?;
    }
    Err(invalid("empty build-copy path"))
}
fn read(root: &OwnedFd, entry: &Entry, limit: u64) -> io::Result<Vec<u8>> {
    if entry.bytes > limit {
        return Err(invalid("packed file exceeds bounded font scan"));
    }
    let (dir, name) = parent(root, &entry.path)?;
    let fd = openat(&dir, &name, READ, Mode::empty())?;
    let stat = rustix::fs::fstat(&fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || stat.st_nlink != 1
        || stat.st_size < 0
        || stat.st_size as u64 != entry.bytes
    {
        return Err(invalid("build copy changed during font scan"));
    }
    let mut data = Vec::new();
    File::from(fd).take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 != entry.bytes {
        return Err(invalid("build copy changed during font read"));
    }
    Ok(data)
}
fn note(characters: &mut BTreeSet<u32>, text: &str) -> io::Result<()> {
    // Decode JSON/GDScript Unicode escapes, including UTF-16 surrogate pairs.
    let mut decoded = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            decoded.push(c);
            continue;
        }
        match chars.peek().copied() {
            Some('u' | 'U') => {
                let width = if chars.next() == Some('u') { 4 } else { 6 };
                let hex: String = chars.by_ref().take(width).collect();
                if hex.len() != width {
                    return Err(invalid("uncertain Unicode escape"));
                }
                let mut code = u32::from_str_radix(&hex, 16)
                    .map_err(|_| invalid("uncertain Unicode escape"))?;
                if (0xd800..=0xdbff).contains(&code) {
                    if chars.next() != Some('\\') || chars.next() != Some('u') {
                        return Err(invalid("unpaired Unicode surrogate"));
                    }
                    let low: String = chars.by_ref().take(4).collect();
                    let low = u32::from_str_radix(&low, 16)
                        .map_err(|_| invalid("invalid Unicode surrogate"))?;
                    if !(0xdc00..=0xdfff).contains(&low) {
                        return Err(invalid("invalid Unicode surrogate"));
                    }
                    code = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
                }
                decoded.push(
                    char::from_u32(code).ok_or_else(|| invalid("invalid Unicode character"))?,
                );
            }
            // A literal escaped backslash must not make a later escape disappear;
            // retaining all fonts handles escaped encodings conservatively.
            Some('\\') => return Err(invalid("escaped text encoding retains whole fonts")),
            _ => decoded.push(c),
        }
    }
    // Godot can apply simple per-character mappings while Rust strings also
    // apply contextual mappings, such as the two lowercase Greek sigmas.
    for character in decoded.chars() {
        characters.extend(character.to_uppercase().map(u32::from));
        characters.extend(character.to_lowercase().map(u32::from));
    }
    characters.extend(
        decoded
            .chars()
            .chain(decoded.to_uppercase().chars())
            .chain(decoded.to_lowercase().chars())
            .map(u32::from),
    );
    Ok(())
}
// Treat executable GDScript as opaque. Only a small literal-data grammar is
// admitted; native property access and operator/index dispatch need no call syntax.
fn unreviewed_script(text: &str) -> bool {
    static DECLARATION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(?:class_name [A-Za-z_][A-Za-z0-9_]*|",
            r"extends (?:RefCounted|Resource|Node|Node2D|Node3D|Control)|",
            r"(?:var|const) [A-Za-z_][A-Za-z0-9_]*(?:\s*:\s*(?:String|StringName|int|float|bool))?\s*:?=\s*",
            r"(?:STRING|true|false|null|-?[0-9]+(?:\.[0-9]+)?))$"
        )).unwrap()
    });
    let bytes = text.as_bytes();
    let mut stripped = String::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if matches!(bytes[i], b'\'' | b'"') {
            let quote = bytes[i];
            let triple = bytes.get(i..i + 3) == Some(&[quote, quote, quote]);
            let width = if triple { 3 } else { 1 };
            i += width;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote
                    && (!triple || bytes.get(i..i + 3) == Some(&[quote, quote, quote]))
                {
                    i += width;
                    closed = true;
                    break;
                }
                if !triple && bytes[i] == b'\n' {
                    return true;
                }
                i += 1;
            }
            if !closed {
                return true;
            }
            stripped.push_str("STRING");
        } else {
            // Non-ASCII identifiers and unfamiliar syntax are outside the
            // deliberately narrow grammar; Unicode string contents are collected.
            if !bytes[i].is_ascii() {
                return true;
            }
            stripped.push(char::from(bytes[i]));
            i += 1;
        }
    }
    stripped.split(['\n', ';']).any(|line| {
        let line = line.trim();
        !line.is_empty() && !DECLARATION.is_match(line)
    })
}
fn unreviewed_resource(text: &str, admitted: &BTreeSet<&str>) -> bool {
    static HEADER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?m)^\s*\[(gd_resource|sub_resource|ext_resource|node)\b((?:[^\]"]|"(?:[^"\\]|\\.)*")*)\]"#).unwrap()
    });
    static KIND: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\btype\s*=\s*"([^"]+)""#).unwrap());
    static PATH: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\bpath\s*=\s*"([^"]+)""#).unwrap());
    if !text.trim_start().starts_with("[gd_scene ")
        && !text.trim_start().starts_with("[gd_resource ")
    {
        return true;
    }
    static START: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^\s*\[(?:gd_resource|sub_resource|ext_resource|node)\b").unwrap()
    });
    if HEADER.captures_iter(text).count() != START.find_iter(text).count() {
        return true;
    }
    static FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(type|path)\s*=").unwrap());
    for header in HEADER.captures_iter(text) {
        let mut kinds = 0;
        let mut paths = 0;
        for field in FIELD.captures_iter(&header[2]) {
            if &field[1] == "type" {
                kinds += 1;
            } else {
                paths += 1;
            }
        }
        if kinds > 1 || paths > 1 {
            return true;
        }
        let path = PATH.captures(&header[2]);
        if path.is_none() && (&header[1] == "ext_resource" || header[2].contains("path")) {
            return true;
        }
        if let Some(path) = path {
            let Some(relative) = path[1].strip_prefix("res://") else {
                return true;
            };
            if !admitted.contains(relative)
                || relative.is_empty()
                || relative.contains('\\')
                || relative
                    .split('/')
                    .any(|part| part.is_empty() || part.starts_with('.'))
            {
                return true;
            }
        }
        let Some(kind) = KIND.captures(&header[2]) else {
            if &header[1] == "node" && !header[2].contains("type") {
                continue;
            }
            return true;
        };
        if !matches!(
            &kind[1],
            "Node"
                | "Node2D"
                | "Node3D"
                | "Control"
                | "Label"
                | "Button"
                | "ColorRect"
                | "TextureRect"
                | "Panel"
                | "PanelContainer"
                | "MarginContainer"
                | "VBoxContainer"
                | "HBoxContainer"
                | "CenterContainer"
                | "GridContainer"
                | "ScrollContainer"
                | "Sprite2D"
                | "Sprite3D"
                | "Camera2D"
                | "Camera3D"
                | "MeshInstance3D"
                | "MultiMeshInstance3D"
                | "DirectionalLight3D"
                | "PointLight2D"
                | "WorldEnvironment"
                | "StyleBoxFlat"
                | "StyleBoxEmpty"
                | "Theme"
                | "LabelSettings"
                | "FontFile"
                | "FontVariation"
                | "Texture2D"
                | "CompressedTexture2D"
                | "ImageTexture"
                | "PackedScene"
                | "Script"
                | "GDScript"
                | "StandardMaterial3D"
                | "Environment"
                | "BoxMesh"
                | "SphereMesh"
                | "QuadMesh"
        ) {
            return true;
        }
    }
    false
}
fn outside(path: &str, text: &str, admitted: &BTreeSet<&str>) -> bool {
    text.contains("uid://")
        || text.contains("[autoload]")
        || OUTSIDE.is_match(text)
        || UNCERTAIN.is_match(text)
        || extension(path) == "gd" && unreviewed_script(text)
        || matches!(extension(path).as_str(), "tscn" | "tres")
            && unreviewed_resource(text, admitted)
}

fn replace(
    root: &OwnedFd,
    entry: &Entry,
    original: &[u8],
    smaller: &[u8],
    cancel: &AtomicBool,
) -> io::Result<()> {
    check(cancel)?;
    if read(root, entry, FONT_LIMIT)? != original {
        return Err(invalid("font changed before replacement"));
    }
    let (dir, name) = parent(root, &entry.path)?;
    let temporary = format!(".cadre-font-{}", uuid::Uuid::new_v4().simple());
    let fd = openat(
        &dir,
        &temporary,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )?;
    let result = (|| {
        let mut file = File::from(fd);
        file.write_all(smaller)?;
        file.sync_all()?;
        check(cancel)?;
        renameat(&dir, &temporary, &dir, &name)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = unlinkat(&dir, &temporary, AtFlags::empty());
    }
    result
}

pub(super) fn optimize(work: &Path, cancel: &AtomicBool) -> io::Result<Report> {
    check(cancel)?;
    let root = rustix::fs::open(work, DIRECTORY, Mode::empty())?;
    let mut entries = Vec::new();
    let mut seen = 0;
    if let Err(error) = inventory(&root, "", 0, &mut entries, &mut seen, cancel) {
        check(cancel)?;
        return Ok(Report {
            lines: vec![format!("Fonts retained whole: {error}")],
        });
    }
    let admitted: BTreeSet<&str> = entries.iter().map(|entry| entry.path.as_str()).collect();
    let mut characters = BTreeSet::new();
    // Resource paths and imported names can be displayed through class aliases.
    for entry in &entries {
        note(&mut characters, &entry.path)?;
    }
    let mut total = 0u64;
    for entry in entries.iter().filter(|e| e.text) {
        check(cancel)?;
        total = total.saturating_add(entry.bytes);
        let analyzed = (|| {
            if total > TOTAL_TEXT {
                return Err(invalid("aggregate text exceeds font scan limit"));
            }
            let bytes = read(&root, entry, TEXT_LIMIT)?;
            let text = std::str::from_utf8(&bytes).map_err(|_| invalid("non-UTF-8 packed text"))?;
            if outside(&entry.path, text, &admitted) {
                return Err(invalid("text coverage is unknown or includes runtime/native content; whole fonts retained"));
            }
            note(&mut characters, text)
        })();
        if let Err(error) = analyzed {
            return Ok(Report {
                lines: vec![format!("Fonts retained whole ({}): {error}", entry.path)],
            });
        }
    }
    let kept = crate::font_subset::characters(&characters);
    let mut work_bytes = 0u64;
    let mut report = Report::default();
    for entry in entries.iter().filter(|e| e.font) {
        check(cancel)?;
        if entry.bytes < 512 * 1024 {
            report.lines.push(format!(
                "Font unchanged ({}): below 512 KiB threshold ({} bytes)",
                entry.path, entry.bytes
            ));
            continue;
        }
        work_bytes = work_bytes.saturating_add(entry.bytes);
        if work_bytes > TOTAL_FONTS {
            report.lines.push(format!(
                "Font unchanged ({}): aggregate font work limit",
                entry.path
            ));
            continue;
        }
        let result: io::Result<Option<usize>> = (|| {
            let original = read(&root, entry, FONT_LIMIT)?;
            let smaller = crate::font_subset::subset(&original, &kept).map_err(invalid)?;
            check(cancel)?;
            if let Some(smaller) = smaller {
                replace(&root, entry, &original, &smaller, cancel)?;
                Ok(Some(smaller.len()))
            } else {
                Ok(None)
            }
        })();
        match result {
            Ok(Some(after)) => report.lines.push(format!(
                "Font optimized in build copy: {} · {} → {after} bytes",
                entry.path, entry.bytes
            )),
            Ok(None) => report.lines.push(format!(
                "Font unchanged ({}): no smaller supported subset",
                entry.path
            )),
            Err(error) => {
                check(cancel)?;
                report
                    .lines
                    .push(format!("Font unchanged ({}): {error}", entry.path));
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests;
