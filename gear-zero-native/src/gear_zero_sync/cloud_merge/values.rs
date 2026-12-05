//! Join independently changed tuning values without reformatting the chosen side.
use serde_json::Value;
use std::collections::BTreeMap;

type Key = Vec<String>;
struct Document<'a> {
    text: &'a str,
    shape: Value,
    values: BTreeMap<Key, Value>,
    ranges: BTreeMap<Key, (usize, usize)>,
}

fn data(value: &Value) -> bool {
    value.is_boolean() || value.is_string() || value.as_f64().is_some_and(f64::is_finite)
}

fn same(a: &Value, b: &Value) -> bool {
    if a.is_number() && b.is_number() {
        let (Some(x), Some(y)) = (a.as_f64(), b.as_f64()) else {
            return false;
        };
        if x == 0.0 && y == 0.0 {
            return x.is_sign_negative() == y.is_sign_negative();
        }
        // Do not collapse distinct JSON integers through a lossy f64 conversion.
        if x.abs() > 9_007_199_254_740_991.0 || y.abs() > 9_007_199_254_740_991.0 {
            return a == b;
        }
        return x == y;
    }
    a == b
}

fn same_kind(a: &Value, b: &Value) -> bool {
    a.is_number() && b.is_number()
        || a.is_boolean() && b.is_boolean()
        || a.is_string() && b.is_string()
}

fn skip(text: &str, cursor: &mut usize) {
    while text
        .as_bytes()
        .get(*cursor)
        .is_some_and(u8::is_ascii_whitespace)
    {
        *cursor += 1;
    }
}

// JSON is already parsed and depth-limited by serde. Capture exact primitive
// spans so names, comments-as-data, ordering, indentation and CRLF stay intact.
fn spans(
    text: &str,
    start: usize,
    path: &Key,
    out: &mut BTreeMap<Key, (usize, usize)>,
) -> Option<()> {
    if text.as_bytes().get(start) != Some(&b'{') {
        return Some(());
    }
    let mut cursor = start + 1;
    loop {
        skip(text, &mut cursor);
        if text.as_bytes().get(cursor) == Some(&b'}') {
            return Some(());
        }
        let mut key = serde_json::Deserializer::from_str(text.get(cursor..)?).into_iter::<String>();
        let key_value = key.next()?.ok()?;
        cursor += key.byte_offset();
        skip(text, &mut cursor);
        if text.as_bytes().get(cursor) != Some(&b':') {
            return None;
        }
        cursor += 1;
        skip(text, &mut cursor);
        let begin = cursor;
        let mut value =
            serde_json::Deserializer::from_str(text.get(cursor..)?).into_iter::<Value>();
        value.next()?.ok()?;
        cursor += value.byte_offset();
        let mut child = path.clone();
        child.push(key_value);
        if out.insert(child.clone(), (begin, cursor)).is_some() {
            return None; // Duplicate keys are not an unambiguous value document.
        }
        spans(text, begin, &child, out)?;
        skip(text, &mut cursor);
        match text.as_bytes().get(cursor) {
            Some(b',') => cursor += 1,
            Some(b'}') => return Some(()),
            _ => return None,
        }
    }
}

impl<'a> Document<'a> {
    fn read(text: &'a str) -> Option<Self> {
        if text.len() > 2 * 1024 * 1024 {
            return None;
        }
        let mut shape: Value = serde_json::from_str(text).ok()?;
        let root = shape.as_object_mut()?;
        let mut values = BTreeMap::new();
        for (group_name, group) in root {
            let Some(group) = group.as_object_mut() else {
                continue;
            };
            let wrapped = group.get("values").is_some_and(Value::is_object);
            let entries = if wrapped {
                group.get_mut("values")?.as_object_mut()?
            } else {
                group
            };
            for (name, entry) in entries {
                if !wrapped && name == "name" {
                    continue;
                }
                let mut key = vec![group_name.clone()];
                if wrapped {
                    key.push("values".into());
                }
                key.push(name.clone());
                let candidate = if entry.is_object() {
                    key.push("value".into());
                    entry.get_mut("value")
                } else {
                    Some(entry)
                };
                if let Some(value) = candidate.filter(|value| data(value)) {
                    values.insert(key, value.clone());
                    *value = Value::Null;
                }
            }
        }
        let mut ranges = BTreeMap::new();
        let mut start = 0;
        skip(text, &mut start);
        spans(text, start, &vec![], &mut ranges)?;
        Some(Self {
            text,
            shape,
            values,
            ranges,
        })
    }
}

pub(super) fn merge(base: &str, local: &str, cloud: &str) -> Option<String> {
    let base = Document::read(base)?;
    let local = Document::read(local)?;
    let cloud = Document::read(cloud)?;
    for (into, from) in [(&local, &cloud), (&cloud, &local)] {
        if from.shape != base.shape || !from.values.keys().eq(base.values.keys()) {
            continue;
        }
        let mut changes = Vec::new();
        let mut compatible = true;
        for (key, value) in &from.values {
            let was = base.values.get(key)?;
            if same(value, was) {
                continue;
            }
            let Some(now) = into.values.get(key) else {
                compatible = false;
                break;
            };
            if !same_kind(value, was) || !same_kind(now, was) {
                compatible = false;
                break;
            }
            if same(now, value) {
                continue;
            }
            if !same(now, was) {
                compatible = false;
                break;
            }
            let &(begin, end) = into.ranges.get(key)?;
            let &(from_begin, from_end) = from.ranges.get(key)?;
            changes.push((begin, end, &from.text[from_begin..from_end]));
        }
        if compatible {
            changes.sort_by_key(|(begin, _, _)| std::cmp::Reverse(*begin));
            let mut merged = into.text.to_owned();
            for (begin, end, replacement) in changes {
                merged.replace_range(begin..end, replacement);
            }
            return Some(merged);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_values_preserve_local_words_layout_and_cloud_numeric_spelling() {
        let base = "{\r\n  \"player\": {\"name\": \"Player\", \"values\": {\"speed\": {\"value\": 2, \"unit\": \"m/s\"}, \"jump\": 3}}\r\n}";
        let local = base
            .replace("Player", "玩家")
            .replace("\"value\": 2", "\"value\": 5");
        let cloud = base.replace("\"jump\": 3", "\"jump\": 4e0");
        assert_eq!(
            merge(base, &local, &cloud),
            Some(local.replace("\"jump\": 3", "\"jump\": 4e0"))
        );
    }

    #[test]
    fn conflicting_values_retypes_deleted_slots_and_ambiguous_json_are_not_joined() {
        let base = r#"{"g":{"a":1,"b":2}}"#;
        for (local, cloud) in [
            (r#"{"g":{"a":3,"b":2}}"#, r#"{"g":{"a":4,"b":2}}"#),
            (r#"{"g":{"a":"one","b":2}}"#, r#"{"g":{"a":4,"b":2}}"#),
            (r#"{"g":{"a":null,"b":2}}"#, r#"{"g":{"a":4,"b":2}}"#),
            (r#"{"g":{"a":1,"a":3,"b":2}}"#, r#"{"g":{"a":1,"b":4}}"#),
        ] {
            assert!(merge(base, local, cloud).is_none(), "{local} / {cloud}");
        }
    }

    #[test]
    fn zero_sign_and_large_integers_do_not_silently_collapse() {
        let base = r#"{"g":{"a":0,"b":9007199254740992}}"#;
        let local = base.replace("\"a\":0", "\"a\":-0.0");
        let cloud = base.replace("9007199254740992", "9007199254740993");
        let result = merge(base, &local, &cloud).unwrap();
        assert!(result.contains("-0.0"));
        assert!(result.contains("9007199254740993"));
    }
}
