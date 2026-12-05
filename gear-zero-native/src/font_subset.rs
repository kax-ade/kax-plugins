//! Native OpenType glyph/layout closure on a captured copy; failures preserve the font.
use read_fonts::{
    collections::IntSet,
    types::{GlyphId, NameId, Tag},
    FontRef, TableProvider,
};
use std::collections::BTreeSet;

pub fn characters(text: &BTreeSet<u32>) -> BTreeSet<u32> {
    let mut kept = text.clone();
    for (first, last) in [
        (0x20, 0x7e),
        (0xa0, 0xff),
        (0x2000, 0x206f),
        (0x3000, 0x30ff),
        (0xe000, 0xf8ff),
        (0xfe00, 0xfe0f),
        (0xff00, 0xffef),
    ] {
        kept.extend(first..=last);
    }
    kept
}
pub fn subset(data: &[u8], kept: &BTreeSet<u32>) -> Result<Option<Vec<u8>>, &'static str> {
    let font = FontRef::new(data).map_err(|_| "unsupported or invalid standalone font")?;
    if font
        .os2()
        .map_err(|_| "font permissions could not be read")?
        .fs_type()
        & 0x0302
        != 0
    {
        return Err("font embedding or no-subsetting permissions retain the original");
    }
    // These tables need shaping/colour behavior outside this subsetter's supported
    // OpenType path. Preserve the entire font instead of dropping their data.
    for record in font.table_directory().table_records() {
        if matches!(
            &record.tag().to_be_bytes(),
            b"morx" | b"mort" | b"kerx" | b"Silf" | b"SVG " | b"CBDT" | b"EBDT" | b"sbix"
        ) {
            return Err("font layout retained unchanged");
        }
    }
    // Skera 0.9 does not implement CFF/CFF2 outline subsetting and drops
    // those tables as unrecognized. Preserve the entire original font.
    if font.data_for_tag(Tag::new(b"CFF ")).is_some()
        || font.data_for_tag(Tag::new(b"CFF2")).is_some()
    {
        return Err("CFF/CFF2 outlines are unsupported; whole font retained");
    }
    let unicodes: IntSet<u32> = kept.iter().copied().collect();
    // Keep legacy kerning byte-for-byte with stable glyph IDs. Removed glyphs
    // become empty; the old kern pairs cannot point at a different character.
    let mut plan = skera::Plan::new(
        &IntSet::<GlyphId>::empty(),
        &unicodes,
        &font,
        skera::SubsetFlags::SUBSET_FLAGS_RETAIN_GIDS,
        &skera::DEFAULT_DROP_TABLES
            .iter()
            .copied()
            .filter(|tag| *tag != Tag::new(b"kern"))
            .collect(),
        &IntSet::<Tag>::all(),
        &IntSet::<Tag>::all(),
        &IntSet::<NameId>::all(),
        &IntSet::<u16>::all(),
    );
    plan.set_no_subset_tables(&[Tag::new(b"kern")].into_iter().collect());
    let out = skera::subset_font(&font, &plan).map_err(|_| "font subset could not be produced")?;
    if out.len() >= data.len() {
        return Ok(None);
    }
    // Validate the subset's character map against every selected original mapping.
    let next = FontRef::new(&out).map_err(|_| "font subset could not be validated")?;
    let old = font
        .cmap()
        .map_err(|_| "missing original font character map")?;
    let new = next.cmap().map_err(|_| "missing subset character map")?;
    if kept.iter().any(|c| {
        old.map_codepoint(*c)
            .filter(|id| *id != GlyphId::new(0))
            .is_some_and(|id| new.map_codepoint(*c) != Some(id))
    }) {
        return Err("font subset lost a selected character");
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn real_font_subset_keeps_requested_glyphs_and_removes_other_coverage() {
        let original = include_bytes!("game_export/fixtures/Abel-Regular.ttf");
        let out = subset(original, &BTreeSet::from(['A' as u32]))
            .unwrap()
            .expect("real font shrinks");
        let font = FontRef::new(&out).unwrap();
        let cmap = font.cmap().unwrap();
        assert!(cmap.map_codepoint('A' as u32).is_some());
        assert!(cmap.map_codepoint('B' as u32).is_none());
        assert!(out.len() < original.len());
        assert_eq!(&original[..4], &[0, 1, 0, 0]);
    }
    #[test]
    fn cff_and_cff2_outline_fonts_are_retained_whole() {
        let original = include_bytes!("game_export/fixtures/NotoSansCJKsc-Regular-Subset.otf");
        assert!(FontRef::new(original)
            .unwrap()
            .data_for_tag(Tag::new(b"CFF "))
            .is_some());
        assert!(subset(original, &BTreeSet::from(['掷' as u32]))
            .unwrap_err()
            .contains("CFF/CFF2"));
        // Exercise the same guard for CFF2 without pretending this modified
        // directory is a valid CFF2 font: rejection must happen before subsetting.
        let mut cff2 = original.to_vec();
        let count = u16::from_be_bytes(cff2[4..6].try_into().unwrap()) as usize;
        let table = (0..count)
            .map(|i| 12 + i * 16)
            .find(|i| &cff2[*i..*i + 4] == b"CFF ")
            .unwrap();
        cff2[table..table + 4].copy_from_slice(b"CFF2");
        assert!(subset(&cff2, &BTreeSet::from(['掷' as u32]))
            .unwrap_err()
            .contains("CFF/CFF2"));
    }
    #[test]
    fn embedding_and_no_subset_permissions_preserve_the_original() {
        let original = include_bytes!("game_export/fixtures/Abel-Regular.ttf");
        let count = u16::from_be_bytes(original[4..6].try_into().unwrap()) as usize;
        let table = (0..count)
            .map(|i| 12 + i * 16)
            .find(|i| &original[*i..*i + 4] == b"OS/2")
            .unwrap();
        let offset =
            u32::from_be_bytes(original[table + 8..table + 12].try_into().unwrap()) as usize;
        for permission in [0x0002u16, 0x0100, 0x0200] {
            let mut font = original.to_vec();
            font[offset + 8..offset + 10].copy_from_slice(&permission.to_be_bytes());
            assert!(subset(&font, &BTreeSet::from(['A' as u32]))
                .unwrap_err()
                .contains("permissions"));
        }
    }
    #[test]
    fn baseline_ranges_and_game_characters_remain_and_invalid_fonts_fallback() {
        let kept = characters(&BTreeSet::from([0x4e2d, 0x1f600]));
        for c in [
            0x41, 0xe9, 0x2026, 0x3042, 0xe000, 0xfe0f, 0xff01, 0x4e2d, 0x1f600,
        ] {
            assert!(kept.contains(&c));
        }
        assert!(subset(b"invalid font", &kept).is_err());
    }
}
