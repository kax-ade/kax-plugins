use super::*;
use read_fonts::{FontRef, TableProvider};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::symlink;
const FONT: &[u8] = include_bytes!("fixtures/CadreCjkTest-Regular.ttf");
fn project(text: &str) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("project.godot"), "config_version=5\n").unwrap();
    fs::write(root.path().join("words.gd"), text).unwrap();
    fs::write(root.path().join("game.ttf"), FONT).unwrap();
    root
}
#[test]
fn real_cjk_font_keeps_local_escaped_case_and_baseline_glyphs_in_only_build_copy() {
    let source = project(
        r#"var title = "掷骰子 サイコロ αβ 开始"; var dragon = "\u9f8d"; var boss = "\ud840\udd64""#,
    );
    let copy = project(&fs::read_to_string(source.path().join("words.gd")).unwrap());
    let report = optimize(copy.path(), &AtomicBool::new(false)).unwrap();
    let bytes = fs::read(copy.path().join("game.ttf")).unwrap();
    assert!(bytes.len() < FONT.len(), "{:?}", report.lines);
    assert_eq!(fs::read(source.path().join("game.ttf")).unwrap(), FONT);
    let old = FontRef::new(FONT).unwrap();
    let font = FontRef::new(&bytes).unwrap();
    let before = old.cmap().unwrap();
    let after = font.cmap().unwrap();
    for c in "掷骰子サイコロαβΑΒ开始龍𠅤Score:100%¥×·“…”—，。！？（）ＡＢ１２".chars()
    {
        let original = before
            .map_codepoint(u32::from(c))
            .expect("fixture covers requested character");
        assert_eq!(after.map_codepoint(u32::from(c)), Some(original), "{c}");
        let draw = |font: &FontRef, label: &str| {
            use skrifa::{
                instance::{LocationRef, Size},
                outline::{DrawSettings, OutlinePen},
                MetadataProvider,
            };
            #[derive(Default, Debug, PartialEq)]
            struct Pen(Vec<(u8, Vec<u32>)>);
            impl Pen {
                fn record(&mut self, kind: u8, points: &[f32]) {
                    self.0
                        .push((kind, points.iter().map(|v| v.to_bits()).collect()));
                }
            }
            impl OutlinePen for Pen {
                fn move_to(&mut self, x: f32, y: f32) {
                    self.record(0, &[x, y]);
                }
                fn line_to(&mut self, x: f32, y: f32) {
                    self.record(1, &[x, y]);
                }
                fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
                    self.record(2, &[cx, cy, x, y]);
                }
                fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
                    self.record(3, &[cx0, cy0, cx1, cy1, x, y]);
                }
                fn close(&mut self) {
                    self.record(4, &[]);
                }
            }
            let outlines = font.outline_glyphs();
            let glyph = outlines.get(original).unwrap_or_else(|| {
                panic!(
                    "{c} {label} outline source {:?}, CFF {:?}",
                    outlines.format(),
                    font.cff().err()
                )
            });
            let mut pen = Pen::default();
            glyph
                .draw(
                    DrawSettings::unhinted(Size::unscaled(), LocationRef::default()),
                    &mut pen,
                )
                .unwrap();
            assert!(!pen.0.is_empty(), "{c} {label} has no drawable outline");
            pen
        };
        assert_eq!(draw(&old, "original"), draw(&font, "subset"), "{c} outline");
        assert_eq!(
            font.hmtx().unwrap().advance(original),
            old.hmtx().unwrap().advance(original),
            "{c} metrics"
        );
    }
    assert!(after.map_codepoint('鬼' as u32).is_none());
    assert!(report.lines.iter().any(
        |l| l.contains("Font optimized in build copy") && l.contains(&bytes.len().to_string())
    ));
}
#[test]
fn outside_input_network_encoded_and_opaque_text_keep_original_fonts() {
    for text in [
        r#"var x = LineEdit.new()"#,
        r#"var kind = LineEdit; var x = kind.new()"#,
        r#"var input = ClassDB.instantiate("LineEdit")"#,
        r#"label.text = "%E4%BD%A0".uri_decode()"#,
        r#"label.text = "5L2g".base64_to_utf8()"#,
        r#"extends TextEdit"#,
        r#"[node type = "CodeEdit"]"#,
        r#"var peer=HTTPRequest.new()"#,
        r#"var x=Leaderboard.top("score")"#,
        r#"var board=Leaderboard; var x=board.top("score")"#,
        r#"var board=Leaderboard; var x=board.call("top", "score")"#,
        r#"var x=JavaScriptBridge.eval("window.name",true)"#,
        r#"var x=String.chr(code)"#,
        r#"var x="%cX" % code"#,
        r#"var x=OS.get_environment("NAME")"#,
        r#"var x=data.get_string_from_utf8()"#,
        r#"var x=PackedByteArray([233]).get_string_from_ascii()"#,
        r#"msgstr "\344\270\255""#,
        r#"var x=FileAccess.get_file_as_string("data.bin")"#,
        r#"label.text=font.get_font_name()"#,
        r#"label.text=font.get_opentype_name_strings()"#,
        r#"label.text=TextServerManager.get_primary_interface().font_get_name(rid)"#,
        r#"var external=Engine.get_singleton(name)"#,
        r#"var script=GDScript.new(); script.source_code=pieces; script.reload()"#,
        r#"script.set(property, pieces)"#,
        r#"var label="&#x9f8d;""#,
        r#"var x="\ud840""#,
        r#"var x="\U0001F600""#,
        r#"label.text=JavaScriptBridge.eval("new URLSearchParams(location.search).get('lang') || ''", true)"#,
    ] {
        let root = project(text);
        let report = optimize(root.path(), &AtomicBool::new(false)).unwrap();
        assert!(
            fs::read(root.path().join("game.ttf")).unwrap() == FONT,
            "{text}"
        );
        assert!(
            report.lines.iter().any(|l| l.contains("retained whole")),
            "{text}"
        );
    }
    for path in [
        "scene.scn",
        "data.res",
        "words.translation",
        "words.mo",
        "words.gmo",
        "unknown.custom",
        "font.ttc",
        "code.cs",
        "extra.gdextension",
        "program.gdshader",
        "program.gdshaderinc",
        "program.rb",
        "unknown.resource",
    ] {
        let root = project("var title=\"开始\"");
        fs::write(root.path().join(path), b"opaque").unwrap();
        optimize(root.path(), &AtomicBool::new(false)).unwrap();
        assert!(
            fs::read(root.path().join("game.ttf")).unwrap() == FONT,
            "{path}"
        );
    }
}
#[test]
fn packed_inventory_skips_hidden_and_gdignore_text_but_never_reads_links() {
    let root = project("var title=\"开始\"");
    for dir in ["references", ".studio"] {
        fs::create_dir(root.path().join(dir)).unwrap();
        fs::write(
            root.path().join(dir).join("outside.gd"),
            "var x=HTTPRequest.new()",
        )
        .unwrap();
    }
    fs::write(root.path().join("references/.gdignore"), "").unwrap();
    let report = optimize(root.path(), &AtomicBool::new(false)).unwrap();
    assert!(report.lines.iter().any(|l| l.contains("optimized")));
    let linked = project("var title=\"开始\"");
    let outside = tempfile::tempdir().unwrap();
    let secret = outside.path().join("words.gd");
    fs::write(&secret, "var title=\"饕餮\"").unwrap();
    #[cfg(unix)]
    symlink(&secret, linked.path().join("linked.gd")).unwrap();
    #[cfg(windows)]
    {
        let junction = linked.path().join("linked-dir");
        let status = cadre_process::command("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                junction.to_str().unwrap(),
                outside.path().to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J failed");
    }
    let before = fs::read(&secret).unwrap();
    optimize(linked.path(), &AtomicBool::new(false)).unwrap();
    assert!(
        fs::read(linked.path().join("game.ttf")).unwrap() == FONT,
        "linked input must retain fonts"
    );
    assert_eq!(fs::read(secret).unwrap(), before);
}
#[test]
fn arbitrary_language_queries_and_familiar_names_do_not_bypass_external_text() {
    let text = r#"var lang=JavaScriptBridge.eval("new URLSearchParams(location.search).get('lang') || ''", true); var title="开始""#;
    let root = project(text);
    let report = optimize(root.path(), &AtomicBool::new(false)).unwrap();
    assert!(report.lines.iter().any(|l| l.contains("retained whole")));
    let root = project("var title=\"开始\"");
    fs::write(
        root.path().join("leaderboard.gd"),
        r#"var x=JavaScriptBridge.eval(expression,true)"#,
    )
    .unwrap();
    optimize(root.path(), &AtomicBool::new(false)).unwrap();
    assert!(
        fs::read(root.path().join("game.ttf")).unwrap() == FONT,
        "whole font must be retained"
    );
}
#[test]
fn pinned_starter_code_retains_whole_fonts_without_inferred_text_coverage() {
    for (name, text) in [
        ("words.gd", include_str!("fixtures/words.gd")),
        ("loading.gd", include_str!("fixtures/loading.gd")),
        ("leaderboard.gd", include_str!("fixtures/leaderboard.gd")),
    ] {
        let root = project("var title=\"开始\"");
        fs::write(root.path().join(name), text).unwrap();
        let report = optimize(root.path(), &AtomicBool::new(false)).unwrap();
        assert!(
            fs::read(root.path().join("game.ttf")).unwrap() == FONT,
            "{name}"
        );
        assert!(
            report.lines.iter().any(|l| l.contains("retained whole")),
            "{name}"
        );
    }
}
#[test]
fn unknown_native_reflected_calls_and_callback_text_keep_whole_fonts() {
    for text in [
        "func _ready():\n\tlabel.text = SomeNativeClass.display_name()",
        "var get_name = NativeText.get_name; var title=get_name()",
        "func _ready():\n\tlabel.text = unknown_callable()",
        "func _on_text_received(value):\n\tlabel.text=value",
        "func _notification(value):\n\tpass",
        "func _process(delta: String):\n\tpass",
        "func custom(delta: float):\n\tpass",
        "func _ready():\n\tlabel.text = unknown \\\n\t()",
        "var x = (NativeText.value)",
        "var title = NativeText.value",
        "var title = NativeText[\"value\"]",
        "extends FileDialog\nfunc _ready():\n\t$Label.text=current_dir",
        "extends FileDialog",
        "func _ready():\n\tpass",
        "func _process(delta):\n\tpass",
        "func _physics_process(_delta: float):\n\tpass",
    ] {
        let root = project(text);
        optimize(root.path(), &AtomicBool::new(false)).unwrap();
        assert!(
            fs::read(root.path().join("game.ttf")).unwrap() == FONT,
            "{text}"
        );
    }
}
#[test]
fn declaration_only_literal_scripts_can_shrink() {
    for text in [
        "var title=\"开始\"",
        "extends Node\nconst TITLE: String = \"开始\"",
        "class_name LocalWords\nvar title := \"开始\"",
        "var title=\"开始 (literal)\" # note(noop)\n",
        "var title=\"\"\"开始 (literal)\"\"\"",
    ] {
        let root = project(text);
        let report = optimize(root.path(), &AtomicBool::new(false)).unwrap();
        assert!(
            fs::read(root.path().join("game.ttf")).unwrap().len() < FONT.len(),
            "{text}: {:?}",
            report.lines
        );
    }
}
#[test]
fn invalid_utf8_oversized_text_and_cancel_preserve_fonts() {
    for kind in ["utf8", "large"] {
        let root = project("var title=\"开始\"");
        let path = root.path().join("data.txt");
        if kind == "utf8" {
            fs::write(path, [0xff, 0xfe]).unwrap();
        } else {
            File::create(path).unwrap().set_len(TEXT_LIMIT + 1).unwrap();
        }
        optimize(root.path(), &AtomicBool::new(false)).unwrap();
        assert!(
            fs::read(root.path().join("game.ttf")).unwrap() == FONT,
            "whole font must be retained"
        );
    }
    let root = project("var title=\"开始\"");
    assert_eq!(
        optimize(root.path(), &AtomicBool::new(true))
            .unwrap_err()
            .kind(),
        io::ErrorKind::Interrupted
    );
    assert!(
        fs::read(root.path().join("game.ttf")).unwrap() == FONT,
        "whole font must be retained"
    );
}

#[test]
fn cff_font_bytes_are_retained_with_explicit_unsupported_report() {
    let original = include_bytes!("fixtures/NotoSansCJKsc-Regular-Subset.otf");
    let root = project(r#"var title = "掷骰子""#);
    fs::remove_file(root.path().join("game.ttf")).unwrap();
    fs::write(root.path().join("original.otf"), original).unwrap();
    let report = optimize(root.path(), &AtomicBool::new(false)).unwrap();
    assert_eq!(
        fs::read(root.path().join("original.otf")).unwrap(),
        original
    );
    assert!(
        report.lines.iter().any(|line| line.contains("CFF/CFF2")),
        "{:?}",
        report.lines
    );
}

#[test]
#[ignore = "requires CADRE_GODOT_FONT_TEST_ENGINE pointing to an official Godot editor"]
fn official_godot_imports_and_shapes_subset_with_original_metrics() {
    let engine = std::env::var_os("CADRE_GODOT_FONT_TEST_ENGINE")
        .expect("set CADRE_GODOT_FONT_TEST_ENGINE to the official editor binary");
    let root = project(r#"var title = "掷骰子 サイコロ αβ ΟΣ 开始 龍 𠅤""#);
    let report = optimize(root.path(), &AtomicBool::new(false)).unwrap();
    assert!(report
        .lines
        .iter()
        .any(|line| line.contains("Font optimized")));
    fs::write(root.path().join("original.ttf"), FONT).unwrap();
    fs::write(
        root.path().join("retained.otf"),
        include_bytes!("fixtures/NotoSansCJKsc-Regular-Subset.otf"),
    )
    .unwrap();
    fs::write(
        root.path().join("font-check.gd"),
        r#"extends SceneTree
func _initialize():
    var font = load("res://game.ttf") as FontFile
    var original = load("res://original.ttf") as FontFile
    var retained = load("res://retained.otf") as FontFile
    if retained == null or not retained.has_char("掷".unicode_at(0)):
        push_error("Original CFF import failed")
        quit(1)
        return
    if font == null or original == null:
        push_error("Font import failed")
        quit(1)
        return
    var text = "掷骰子サイコロαβΑΒΟΣοσς开始龍𠅤Score:100%¥×·“…”—，。！？（）ＡＢ１２"
    for character in text:
        if not font.has_char(character.unicode_at(0)):
            push_error("Missing requested character: " + character)
            quit(1)
            return
    if font.has_char("鬼".unicode_at(0)):
        push_error("Unused glyph retained")
        quit(1)
        return
    var actual = font.get_string_size(text, HORIZONTAL_ALIGNMENT_LEFT, -1, 32)
    var expected = original.get_string_size(text, HORIZONTAL_ALIGNMENT_LEFT, -1, 32)
    if actual != expected:
        push_error("Shaped metrics differ: %s / %s" % [actual, expected])
        quit(1)
        return
    print("OFFICIAL_GODOT_FONT_OK ", actual)
    quit(0)
"#,
    )
    .unwrap();
    for args in [
        vec!["--headless", "--editor", "--import", "--path"],
        vec!["--headless", "--path"],
    ] {
        let mut cmd = cadre_process::command(&engine);
        cmd.args(&args).arg(root.path());
        let runtime = args.len() == 2;
        if runtime {
            cmd.args(["--script", "res://font-check.gd", "--quit-after", "120"]);
        }
        let output = cmd.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stdout}\n{stderr}");
        if runtime {
            assert!(
                stdout.contains("OFFICIAL_GODOT_FONT_OK"),
                "{stdout}\n{stderr}"
            );
            println!("{stdout}");
        }
    }
}

#[test]
fn encoded_variants_retain_whole_fonts() {
    for text in [
        r#"label.text=bytes_to_var(PackedByteArray([4,0,0,0,3,0,0,0,233,172,188,0]))"#,
        r#"label.text=Marshalls.base64_to_variant(payload)"#,
    ] {
        let root = project(text);
        optimize(root.path(), &AtomicBool::new(false)).unwrap();
        assert!(
            fs::read(root.path().join("game.ttf")).unwrap() == FONT,
            "whole font must be retained"
        );
    }
}
#[test]
fn bbcode_character_escapes_retain_whole_fonts() {
    let root = project(r#"label.text="[char=0x9B3C]""#);
    optimize(root.path(), &AtomicBool::new(false)).unwrap();
    assert!(
        fs::read(root.path().join("game.ttf")).unwrap() == FONT,
        "whole font must be retained"
    );
}
#[test]
fn directory_derived_names_retain_whole_fonts() {
    let root = project(r#"label.text=DirAccess.get_files_at("res://icons")[0]"#);
    fs::create_dir(root.path().join("icons")).unwrap();
    fs::write(root.path().join("icons/鬼.png"), b"image bytes").unwrap();
    optimize(root.path(), &AtomicBool::new(false)).unwrap();
    assert!(
        fs::read(root.path().join("game.ttf")).unwrap() == FONT,
        "whole font must be retained"
    );
}

#[test]
fn decoder_aliases_and_continuations_retain_whole_fonts() {
    for text in [
        "label.text=bytes_to_var\\\n(PackedByteArray([4,0,0,0,3,0,0,0,233,172,188,0]))",
        "var decode=bytes_to_var; label.text=decode(payload)",
        "var decode=data.get_string_from_utf8; label.text=decode()",
        "var top=board.top; label.text=top(\"score\")",
    ] {
        let root = project(text);
        optimize(root.path(), &AtomicBool::new(false)).unwrap();
        assert!(
            fs::read(root.path().join("game.ttf")).unwrap() == FONT,
            "{text}"
        );
    }
}
#[test]
fn constructed_bbcode_retain_whole_fonts() {
    for text in [
        r#"var label=RichTextLabel.new(); label.text="[ch"+"ar=0x9B3C]""#,
        r#"label.bbcode_enabled=true; label.text="[ch"+"ar=0x9B3C]""#,
        r#"label.parse_bbcode("[ch"+"ar=0x9B3C]")"#,
    ] {
        let root = project(text);
        optimize(root.path(), &AtomicBool::new(false)).unwrap();
        assert!(
            fs::read(root.path().join("game.ttf")).unwrap() == FONT,
            "{text}"
        );
    }
}

#[test]
fn constructed_json_escapes_retain_whole_fonts() {
    let root = project(r#"label.text=JSON.parse_string('"' + "\u005c" + 'u9B3C"')"#);
    optimize(root.path(), &AtomicBool::new(false)).unwrap();
    assert!(
        fs::read(root.path().join("game.ttf")).unwrap() == FONT,
        "decoded JSON can introduce unseen glyphs"
    );
}
#[test]
fn binary_glb_node_names_retain_whole_fonts() {
    let root = project(
        r#"var scene=preload("res://model.glb").instantiate(); label.text=scene.get_child(0).name"#,
    );
    let mut json=serde_json::to_vec(&serde_json::json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"name":"鬼"}]})).unwrap();
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    let mut glb = Vec::new();
    glb.extend_from_slice(&0x46546c67u32.to_le_bytes());
    glb.extend_from_slice(&2u32.to_le_bytes());
    glb.extend_from_slice(&u32::try_from(20 + json.len()).unwrap().to_le_bytes());
    glb.extend_from_slice(&u32::try_from(json.len()).unwrap().to_le_bytes());
    glb.extend_from_slice(&0x4e4f534au32.to_le_bytes());
    glb.extend_from_slice(&json);
    fs::write(root.path().join("model.glb"), glb).unwrap();
    optimize(root.path(), &AtomicBool::new(false)).unwrap();
    assert!(
        fs::read(root.path().join("game.ttf")).unwrap() == FONT,
        "binary imported node names are opaque text"
    );
}

#[test]
fn packed_variant_decoder_retain_whole_fonts() {
    let root = project("label.text=PackedByteArray([4,0,0,0,3,0,0,0,233,172,188,0]).decode_var(0)");
    optimize(root.path(), &AtomicBool::new(false)).unwrap();
    assert!(
        fs::read(root.path().join("game.ttf")).unwrap() == FONT,
        "packed Variant decoder introduces unseen text"
    );
}
#[test]
fn native_controller_names_retain_whole_fonts() {
    for text in [
        "label.text=Input.get_joy_name(0)",
        "label.text=Input.get_joy_info(0).name",
    ] {
        let root = project(text);
        optimize(root.path(), &AtomicBool::new(false)).unwrap();
        assert!(
            fs::read(root.path().join("game.ttf")).unwrap() == FONT,
            "{text}"
        );
    }
}
#[test]
fn resource_filename_calls_retain_whole_fonts() {
    let root = project(
        "var instance=GlyphSource.new(); label.text=instance.get_script().resource_path.get_file()",
    );
    fs::write(root.path().join("鬼.gd"), "class_name GlyphSource").unwrap();
    fs::write(root.path().join("龍.png"), b"image bytes").unwrap();
    optimize(root.path(), &AtomicBool::new(false)).unwrap();
    assert!(fs::read(root.path().join("game.ttf")).unwrap() == FONT);
}
#[test]
fn inventoried_filenames_contribute_characters_without_runtime_calls() {
    let root = project("var title=\"开始\"");
    fs::write(root.path().join("鬼.gd"), "class_name GlyphSource").unwrap();
    fs::write(root.path().join("龍.png"), b"image bytes").unwrap();
    optimize(root.path(), &AtomicBool::new(false)).unwrap();
    let bytes = fs::read(root.path().join("game.ttf")).unwrap();
    assert!(bytes.len() < FONT.len());
    let font = FontRef::new(&bytes).unwrap();
    let cmap = font.cmap().unwrap();
    assert!(
        cmap.map_codepoint('鬼' as u32).is_some(),
        "script filename is displayable text"
    );
    assert!(
        cmap.map_codepoint('龍' as u32).is_some(),
        "harmless media filename is displayable text"
    );
}
#[test]
fn font_character_set_queries_retain_whole_fonts() {
    let root = project(r#"label.text=preload("res://game.ttf").get_supported_chars()"#);
    optimize(root.path(), &AtomicBool::new(false)).unwrap();
    assert!(
        fs::read(root.path().join("game.ttf")).unwrap() == FONT,
        "font character picker needs original coverage"
    );
}

#[test]
fn contextual_and_simple_case_variants_keep_both_greek_sigmas() {
    let root = project("var title=\"ΟΣ\"");
    optimize(root.path(), &AtomicBool::new(false)).unwrap();
    let bytes = fs::read(root.path().join("game.ttf")).unwrap();
    let original = FontRef::new(FONT).unwrap();
    let font = FontRef::new(&bytes).unwrap();
    for character in "ΟΣοσς".chars() {
        assert!(
            original
                .cmap()
                .unwrap()
                .map_codepoint(character as u32)
                .is_some(),
            "fixture covers {character}"
        );
        assert!(
            font.cmap()
                .unwrap()
                .map_codepoint(character as u32)
                .is_some(),
            "simple/contextual case variant {character}"
        );
    }
}

#[test]
fn unknown_serialized_native_resources_and_external_paths_retain_fonts() {
    for (path, text) in [
        ("main.tscn", "[gd_scene format=3]\n[node name=\"FilePicker\" type=\"FileDialog\"]\n"),
        ("main.tscn", "[gd_scene format=3]\n[node name=\"Native\" type=\"SomeNativeControl\"]\n"),
        ("theme.tres", "[gd_resource type=\"UnknownNativeResource\" format=3]\n[resource]\n"),
        ("main.tscn", "[gd_scene format=3]\n[ext_resource type=\"PackedScene\" path=\"/outside/scene.tscn\" id=\"1\"]\n[node name=\"Root\" instance=ExtResource(\"1\")]\n"),
    ] {
        let root=project("var title=\"开始\"");
        fs::write(root.path().join(path),text).unwrap();
        optimize(root.path(), &AtomicBool::new(false)).unwrap();
        assert!(fs::read(root.path().join("game.ttf")).unwrap()==FONT,"{text}");
    }
}
#[test]
fn supported_declarative_label_scene_can_shrink_fonts() {
    let root = project("var title=\"开始\"");
    fs::write(
        root.path().join("main.tscn"),
        "[gd_scene format=3]\n[node name=\"Title\" type=\"Label\"]\ntext=\"开始\"\n",
    )
    .unwrap();
    let report = optimize(root.path(), &AtomicBool::new(false)).unwrap();
    assert!(
        fs::read(root.path().join("game.ttf")).unwrap().len() < FONT.len(),
        "{:?}",
        report.lines
    );
}

#[test]
fn quoted_resource_header_delimiters_cannot_hide_native_types_or_external_paths() {
    for text in [
        "[gd_scene format=3]\n[node name=\"]\" type=\"FileDialog\"]\n",
        "[gd_scene format=3]\n[ext_resource type=\"PackedScene\" path=\"/outside/foo]bar.tscn\" id=\"1\"]\n[node name=\"Root\" instance=ExtResource(\"1\")]\n",
    ] {
        let root=project("var title=\"开始\"");
        fs::write(root.path().join("main.tscn"),text).unwrap();
        optimize(root.path(), &AtomicBool::new(false)).unwrap();
        assert!(fs::read(root.path().join("game.ttf")).unwrap()==FONT,"{text}");
    }
}

#[test]
fn resource_references_outside_the_admitted_inventory_keep_whole_fonts() {
    let root = project("var title=\"开始\"");
    fs::create_dir(root.path().join("references")).unwrap();
    fs::write(root.path().join("references/.gdignore"), "").unwrap();
    fs::write(
        root.path().join("references/words.tscn"),
        "[gd_scene format=3]\n[node name=\"Ghost\" type=\"Label\"]\ntext=\"鬼\"\n",
    )
    .unwrap();
    fs::write(root.path().join("main.tscn"), "[gd_scene format=3]\n[ext_resource type=\"PackedScene\" path=\"res://references/words.tscn\" id=\"1\"]\n[node name=\"Root\" instance=ExtResource(\"1\")]\n").unwrap();
    optimize(root.path(), &AtomicBool::new(false)).unwrap();
    assert!(fs::read(root.path().join("game.ttf")).unwrap() == FONT);
}

#[test]
fn unsupported_header_attribute_syntax_keeps_fonts_whole() {
    for text in [
        "[gd_scene format=3]\n[node name=\"Native\" type=&\"FileDialog\"]\n",
        "[gd_scene format=3]\n[ext_resource type=\"PackedScene\" path=&\"/outside/main.tscn\" id=\"1\"]\n[node name=\"Root\" instance=ExtResource(\"1\")]\n",
        "[gd_scene format=3]\n[ext_resource type=\"PackedScene\" id=\"1\"]\n[node name=\"Root\" instance=ExtResource(\"1\")]\n",
    ] {
        let root=project("var title=\"开始\"");
        fs::write(root.path().join("main.tscn"),text).unwrap();
        optimize(root.path(), &AtomicBool::new(false)).unwrap();
        assert!(fs::read(root.path().join("game.ttf")).unwrap()==FONT,"{text}");
    }
}

#[test]
fn duplicate_resource_attributes_cannot_shadow_safe_types_or_paths() {
    for text in [
        "[gd_scene format=3]\n[node name=\"Native\" type=\"Label\" type=\"FileDialog\"]\n",
        "[gd_scene format=3]\n[node name=\"Native\" type=\"Label\" type=&\"FileDialog\"]\n",
        "[gd_scene format=3]\n[ext_resource type=\"PackedScene\" path=\"res://admitted.tscn\" path=\"/outside/other.tscn\" id=\"1\"]\n[node name=\"Root\" instance=ExtResource(\"1\")]\n",
    ] {
        let root=project("var title=\"开始\"");
        fs::write(root.path().join("admitted.tscn"),"[gd_scene format=3]\n[node name=\"Safe\" type=\"Label\"]\n").unwrap();
        fs::write(root.path().join("main.tscn"),text).unwrap();
        optimize(root.path(), &AtomicBool::new(false)).unwrap();
        assert!(fs::read(root.path().join("game.ttf")).unwrap()==FONT,"{text}");
    }
}

#[cfg(windows)]
#[test]
fn windows_moved_subdir_and_recreated_font_are_refused() {
    let root = project("var title=\"开始\"");
    let sub = root.path().join("sub");
    fs::create_dir(&sub).unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root_handle = win_fs::open_dir_handle(root.path()).unwrap();
    let root_path = win_fs::final_path(&root_handle).unwrap();
    let sub_handle = win_fs::open_dir_handle(&sub).unwrap();
    fs::rename(&sub, outside.path().join("moved")).unwrap();
    fs::write(outside.path().join("moved/extra.gd"), "var a=\"x\"").unwrap();
    let mut entries = Vec::new();
    let mut seen = 0;
    assert!(inventory(
        &root_handle,
        &root_path,
        &sub_handle,
        "sub/",
        1,
        &mut entries,
        &mut seen,
        &AtomicBool::new(false)
    )
    .is_err());

    let entry = Entry {
        path: "game.ttf".into(),
        bytes: FONT.len() as u64,
        font: true,
        text: false,
    };
    let (original, original_id) =
        read_with_identity(&root_handle, &root_path, &entry, FONT_LIMIT).unwrap();
    // Recreate game.ttf with identical bytes at the same path -> different NTFS file_id.
    let font_path = root.path().join("game.ttf");
    fs::rename(&font_path, root.path().join("game.ttf.old")).unwrap();
    fs::write(&font_path, &original).unwrap();
    assert!(replace(
        &root_handle,
        &root_path,
        &entry,
        &original,
        original_id,
        b"subset",
        &AtomicBool::new(false)
    )
    .is_err());
    assert_eq!(fs::read(&font_path).unwrap(), original);
}
