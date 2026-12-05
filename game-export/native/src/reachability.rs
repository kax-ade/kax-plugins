//! Conservative, bounded names in immutable captured text. Never opens project files.
use regex::Regex;
use std::{collections::BTreeSet, sync::LazyLock};
use unicode_normalization::UnicodeNormalization;

const KINDS: &str = "glb|gltf|bin|fbx|obj|dae|blend|png|jpe?g|webp|gif|bmp|tga|svg|exr|hdr|ktx2?|basis|dds|wav|ogg|mp3|flac|opus|m4a|aac|ogv|webm|mp4|mov|ttf|otf|woff2?";
static PATHS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?i)[\p{{L}}\p{{N}}_.~@%+\-/:]+\.({KINDS})\b")).unwrap()
});
static QUOTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#""([^"\n]{1,400})"|'([^'\n]{1,400})'|`([^`\n]{1,400})`"#).unwrap()
});
// MTL paths and COLLADA init_from values need not quote names containing spaces.
static DEPENDENCY_FIELDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*(?:map_\w+|bump|disp|decal|refl|mtllib)\s+([^\r\n]+)|<init_from\b[^>]*>([^<]+)</init_from\s*>").unwrap()
});
static BUILT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#"(?i)(?:["'`}}*+)]|%\d*[a-z]|(?:[}}*]|%\d*[sdcovxf])[\p{{L}}\p{{N}}_-]+)\.({KINDS})\b"#
    ))
    .unwrap()
});
static PLACEHOLDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\$\{[^}]*\}|%\d*[a-z]|\{[^}]*\}").unwrap());
static DIRECTORY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:list_dir_begin|get_files(?:_at)?|get_directories(?:_at)?|list_directory|readdir|readDir|showDirectoryPicker|glob)\b|import\.meta\.glob|DirAccess").unwrap()
});
static OUTSIDE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(?:fetch|XMLHttpRequest|WebSocket|EventSource|eval|fromCharCode|fromCodePoint|atob|prompt|clipboard|get_string_from_utf8|HTTPRequest|HTTPClient|JavaScriptBridge)\b|contenteditable|<(?:input|textarea|iframe)\b|https?://|//[^\s]+/"#).unwrap()
});
static DYNAMIC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\b(?:fetch|load|loadAsync|import|Audio|Worker)\s*\(\s*[^\s'"`]|\.(?:src|href)\s*=\s*[^\s'"`]|\beval\s*\("#).unwrap()
});
static REMOTE_CODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)<(?:script|iframe)\b[^>]*\bsrc\s*=\s*["']?(?:https?:)?//|\b(?:import|importScripts)\s*(?:\(\s*)?\s*["'](?:https?:)?//|\bfrom\s*["'](?:https?:)?//"#).unwrap()
});
static UNCERTAIN_CHARACTERS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"&(?:#?[a-zA-Z0-9]+);|\\(?:[0-9a-fA-F]{1,6}|x[0-9a-fA-F]{2}|u\{[0-9a-fA-F]+\}|U[0-9a-fA-F]{6})|\bIntl\b|\btoLocale\w*\b").unwrap()
});

pub fn extension(path: &str) -> String {
    path.rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}
pub fn media(path: &str) -> bool {
    matches!(
        extension(path).as_str(),
        "glb"
            | "gltf"
            | "bin"
            | "fbx"
            | "obj"
            | "dae"
            | "blend"
            | "png"
            | "jpg"
            | "jpeg"
            | "webp"
            | "gif"
            | "bmp"
            | "tga"
            | "svg"
            | "exr"
            | "hdr"
            | "ktx"
            | "ktx2"
            | "basis"
            | "dds"
            | "wav"
            | "ogg"
            | "mp3"
            | "flac"
            | "opus"
            | "m4a"
            | "aac"
            | "ogv"
            | "webm"
            | "mp4"
            | "mov"
            | "ttf"
            | "otf"
            | "woff"
            | "woff2"
    )
}
pub fn text(path: &str) -> bool {
    matches!(
        extension(path).as_str(),
        "html"
            | "htm"
            | "js"
            | "mjs"
            | "cjs"
            | "css"
            | "json"
            | "gltf"
            | "fnt"
            | "obj"
            | "mtl"
            | "dae"
            | "svg"
            | "csv"
            | "tsv"
            | "xml"
            | "yaml"
            | "yml"
            | "txt"
            | "gd"
            | "gdshader"
            | "gdshaderinc"
            | "tscn"
            | "tres"
            | "godot"
            | "cfg"
            | "po"
            | "pot"
    )
}
pub fn catalogue(path: &str) -> bool {
    path == "assets/assets.json"
}
fn normalize(raw: &str) -> Option<String> {
    let raw = raw.trim().split(['?', '#']).next()?;
    let raw = if raw
        .get(..6)
        .is_some_and(|p| p.eq_ignore_ascii_case("res://"))
    {
        &raw[6..]
    } else {
        raw
    };
    if raw.contains(":") || raw.starts_with("//") {
        return None;
    }
    let decoded = percent_encoding::percent_decode_str(raw)
        .decode_utf8()
        .ok()?;
    let slashes = decoded.replace('\\', "/");
    let mut parts = Vec::new();
    for part in slashes.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    let name = parts.join("/").nfc().collect::<String>().to_lowercase();
    (!name.is_empty()).then_some(name)
}
#[derive(Default)]
pub struct Names {
    names: BTreeSet<String>,
    built: BTreeSet<(String, String)>,
    pub keep_all: bool,
    pub outside_text: bool,
    pub characters: BTreeSet<u32>,
}
impl Names {
    pub fn note(&mut self, content: &str) {
        self.keep_all |= DIRECTORY.is_match(content)
            || DYNAMIC.is_match(content)
            || REMOTE_CODE.is_match(content)
            || UNCERTAIN_CHARACTERS.is_match(content);
        self.outside_text |= OUTSIDE.is_match(content) || UNCERTAIN_CHARACTERS.is_match(content);
        for ch in content
            .chars()
            .chain(content.to_uppercase().chars())
            .chain(content.to_lowercase().chars())
        {
            self.characters.insert(ch as u32);
        }
        // JSON escapes, including surrogate pairs, are read as the characters shown at runtime.
        for quoted in QUOTED.captures_iter(content) {
            let raw = quoted.iter().skip(1).flatten().next().unwrap().as_str();
            if let Ok(decoded) = serde_json::from_str::<String>(&format!("\"{raw}\"")) {
                if media(decoded.split(['?', '#']).next().unwrap_or(&decoded)) {
                    if let Some(name) = normalize(&decoded) {
                        self.names.insert(name);
                    }
                }
                for ch in decoded
                    .chars()
                    .chain(decoded.to_uppercase().chars())
                    .chain(decoded.to_lowercase().chars())
                {
                    self.characters.insert(ch as u32);
                }
            }
            if media(raw.split(['?', '#']).next().unwrap_or(raw)) {
                if let Some(name) = normalize(raw) {
                    self.names.insert(name);
                }
            }
        }
        for capture in DEPENDENCY_FIELDS.captures_iter(content) {
            let raw = capture
                .iter()
                .skip(1)
                .flatten()
                .next()
                .unwrap()
                .as_str()
                .trim();
            if media(raw) {
                // Texture options precede the path. Each whitespace-delimited suffix
                // is conservative evidence; filenames may themselves contain spaces.
                for candidate in
                    std::iter::once(raw).chain(raw.char_indices().filter_map(|(at, ch)| {
                        ch.is_whitespace().then_some(&raw[at + ch.len_utf8()..])
                    }))
                {
                    if let Some(name) = normalize(candidate) {
                        self.names.insert(name);
                    }
                }
            }
        }
        for found in PATHS.find_iter(content) {
            if let Some(name) = normalize(found.as_str()) {
                self.names.insert(name);
            }
        }
        for line in content.lines() {
            let kinds: BTreeSet<_> = BUILT
                .captures_iter(line)
                .map(|m| m[1].to_lowercase())
                .collect();
            if kinds.is_empty() {
                continue;
            }
            let mut folders = BTreeSet::new();
            for quoted in QUOTED.captures_iter(line) {
                let raw = quoted.iter().skip(1).flatten().next().unwrap().as_str();
                for piece in PLACEHOLDER.split(raw) {
                    if piece.ends_with('/') {
                        if let Some(folder) = normalize(piece) {
                            folders.insert(folder);
                        }
                    }
                }
            }
            if folders.is_empty() {
                folders.insert(String::new());
            }
            for folder in &folders {
                for kind in &kinds {
                    self.built.insert((folder.clone(), kind.clone()));
                }
            }
        }
    }
    pub fn named(&self, path: &str) -> bool {
        if self.keep_all {
            return true;
        }
        let path = path.nfc().collect::<String>().to_lowercase();
        let folder = path.rsplit_once('/').map_or("", |(p, _)| p);
        let kind = extension(&path);
        self.built.iter().any(|(p, k)| {
            k == &kind
                && (p.is_empty()
                    || folder == p
                    || folder.starts_with(&format!("{p}/"))
                    || folder.contains(&format!("/{p}/"))
                    || folder.ends_with(&format!("/{p}")))
        }) || self.names.contains(&path)
            || path
                .match_indices('/')
                .any(|(at, _)| self.names.contains(&path[at + 1..]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn literal_names_spaces_encoded_names_and_suffixes_keep_media() {
        let mut n = Names::default();
        n.note(r#"url(../sky%20blue.png); const x = 'white horse.glb'; const y='https://other.test/unused.png';"#);
        assert!(n.named("assets/sky blue.png"));
        assert!(n.named("models/white horse.glb"));
        assert!(!n.named("unused.png"));
    }
    #[test]
    fn built_names_keep_kind_in_folder_or_anywhere_and_listing_keeps_everything() {
        let mut n = Names::default();
        n.note("const a = 'assets/sfx/' + id + '.ogg';");
        assert!(n.named("assets/sfx/jump.ogg"));
        assert!(!n.named("music/old.ogg"));
        n.note("const a = `${slug}.glb`;");
        assert!(n.named("any/model.glb"));
        assert!(!n.named("old.png"));
        n.note("const scan = readdir;");
        assert!(n.named("anything.png"));
    }
    #[test]
    fn escaped_characters_and_dynamic_text_are_conservative() {
        let mut n = Names::default();
        n.note(r#"const name = "\u4e2d\ud83d\ude00";"#);
        assert!(n.characters.contains(&0x4e2d));
        assert!(n.characters.contains(&0x1f600));
        assert!(!n.outside_text);
        n.note("fetch('/names')");
        assert!(n.outside_text);
    }
    #[test]
    fn unquoted_model_dependency_fields_keep_names_with_spaces() {
        let mut n = Names::default();
        n.note("map_Kd -s 1 1 1 textures/stone wall.png\n<init_from>textures/wood floor.png</init_from>");
        assert!(n.named("models/textures/stone wall.png"));
        assert!(n.named("textures/wood floor.png"));
        assert!(!n.named("unused.png"));
    }
    #[test]
    fn parent_segments_dynamic_subdirectories_and_unicode_brace_escapes_are_preserved() {
        let mut n = Names::default();
        n.note("const path='assets/models/../textures/stone.png';");
        assert!(n.named("assets/textures/stone.png"));
        n.note("const path=`assets/${folder}/${name}.png`;");
        assert!(n.named("assets/icons/play.png"));
        n.note(r"const label='\u{4E2D}';");
        assert!(n.outside_text);
    }
    #[test]
    fn escaped_paths_remote_code_and_shader_references_are_conservative() {
        let mut n = Names::default();
        n.note(r#"const path = "assets/\u4e2d.png";"#);
        assert!(n.named("assets/中.png"));
        assert!(!n.keep_all);
        n.note("<script src='https://cdn.test/game.js'></script>");
        assert!(n.keep_all);
        assert!(text("shader.gdshader"));
        assert!(text("shader.gdshaderinc"));
    }
    #[test]
    fn canonical_unicode_hashes_and_case_insensitive_res_scheme_retain_files() {
        let mut n = Names::default();
        n.note("const a='assets/caf%C3%A9.png'; const b='RES://assets/hash%23name.png';");
        assert!(n.named("assets/cafe\u{301}.png"));
        assert!(n.named("assets/hash#name.png"));
        n.note("image.src = path;");
        assert!(n.keep_all);
    }
}
