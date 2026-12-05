//! A closed subset of Gear Zero's authored values JSON. No project code is evaluated.
use std::collections::BTreeMap;

use serde::{de::MapAccess, Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::asset_studio::{StudioError, StudioResult};

pub const MAX_BYTES: u64 = 256 * 1024;

pub fn refusal() -> StudioError {
    StudioError::recoverable("VALUES_UNSUPPORTED", "This source does not match the supported Live values schema. Temporary controls remain available.")
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Binding {
    pub path: String,
    pub version: String,
}
impl Binding {
    pub fn checked(&self) -> StudioResult<()> {
        if !matches!(
            self.path.as_str(),
            "data/values.json" | "public/data/values.json"
        ) || self.version.len() != 64
            || !self
                .version
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(refusal());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Snapshot {
    pub schema_revision: String,
    pub last_sequence: u32,
    pub source_values: Binding,
    pub values: Vec<LiveValue>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum LiveValue {
    Number {
        id: String,
        label: String,
        value: f64,
        min: f64,
        max: f64,
        step: f64,
    },
    Boolean {
        id: String,
        label: String,
        value: bool,
    },
    Enum {
        id: String,
        label: String,
        value: String,
        options: Vec<String>,
    },
}
impl LiveValue {
    fn id(&self) -> &str {
        match self {
            Self::Number { id, .. } | Self::Boolean { id, .. } | Self::Enum { id, .. } => id,
        }
    }
    pub fn value(&self) -> Value {
        match self {
            Self::Number { value, .. } => serde_json::json!(value),
            Self::Boolean { value, .. } => Value::Bool(*value),
            Self::Enum { value, .. } => Value::String(value.clone()),
        }
    }
}

fn unique_map<'de, D, T>(de: D) -> Result<BTreeMap<String, T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Visitor<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Visitor<T> {
        type Value = BTreeMap<String, T>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an object with unique keys")
        }
        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut entries = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<String, T>()? {
                if entries.insert(key, value).is_some() || entries.len() > 64 {
                    return Err(serde::de::Error::custom(
                        "duplicate or excessive source keys",
                    ));
                }
            }
            Ok(entries)
        }
    }
    de.deserialize_map(Visitor(std::marker::PhantomData))
}

#[derive(Deserialize)]
struct Source(#[serde(deserialize_with = "unique_map")] BTreeMap<String, Group>);
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Group {
    #[serde(
        default,
        deserialize_with = "cadre_protocol::serde_support::optional_non_null"
    )]
    name: Option<String>,
    #[serde(deserialize_with = "unique_map")]
    values: BTreeMap<String, Entry>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Entry {
    Boolean(bool),
    Meta(Box<Metadata>),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Metadata {
    value: Value,
    #[serde(
        default,
        deserialize_with = "cadre_protocol::serde_support::optional_non_null"
    )]
    name: Option<String>,
    #[serde(
        default,
        deserialize_with = "cadre_protocol::serde_support::optional_non_null"
    )]
    unit: Option<String>,
    #[serde(
        default,
        deserialize_with = "cadre_protocol::serde_support::optional_non_null"
    )]
    note: Option<String>,
    #[serde(
        default,
        deserialize_with = "cadre_protocol::serde_support::optional_non_null"
    )]
    when: Option<String>,
    #[serde(
        default,
        deserialize_with = "cadre_protocol::serde_support::optional_non_null"
    )]
    min: Option<f64>,
    #[serde(
        default,
        deserialize_with = "cadre_protocol::serde_support::optional_non_null"
    )]
    max: Option<f64>,
    #[serde(
        default,
        deserialize_with = "cadre_protocol::serde_support::optional_non_null"
    )]
    step: Option<f64>,
    #[serde(
        default,
        deserialize_with = "cadre_protocol::serde_support::optional_non_null"
    )]
    choices: Option<Vec<String>>,
}
fn text(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && !s.contains('\0') && s.chars().count() <= max
}
fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.as_bytes()[0].is_ascii_lowercase()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}
fn runtime_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
fn number(value: f64, min: f64, max: f64, step: f64) -> bool {
    if ![value, min, max, step]
        .iter()
        .all(|n| n.is_finite() && !(*n == 0.0 && n.is_sign_negative()))
        || min < -1e9
        || max > 1e9
        || min > max
        || step < 1e-6
        || (max - min) / step > 1e9
        || value < min
        || value > max
    {
        return false;
    }
    let count = (value - min) / step;
    (count - count.round()).abs() <= 1e-7
}
impl Snapshot {
    pub fn checked(&self) -> StudioResult<()> {
        self.source_values.checked()?;
        if !runtime_id(&self.schema_revision)
            || self.last_sequence > 0x7fff_ffff
            || self.values.is_empty()
            || self.values.len() > 64
        {
            return Err(refusal());
        }
        let mut ids = std::collections::BTreeSet::new();
        for value in &self.values {
            let parts: Vec<_> = value.id().split('.').collect();
            if parts.len() != 2
                || !parts.iter().all(|s| identifier(s))
                || !runtime_id(value.id())
                || !ids.insert(value.id())
            {
                return Err(refusal());
            }
            let valid = match value {
                LiveValue::Number {
                    label,
                    value,
                    min,
                    max,
                    step,
                    ..
                } => text(label, 160) && number(*value, *min, *max, *step),
                LiveValue::Boolean { label, .. } => text(label, 160),
                LiveValue::Enum {
                    label,
                    value,
                    options,
                    ..
                } => {
                    text(label, 160)
                        && !options.is_empty()
                        && options.len() <= 32
                        && options.iter().all(|s| text(s, 160))
                        && options.contains(value)
                        && options
                            .iter()
                            .collect::<std::collections::BTreeSet<_>>()
                            .len()
                            == options.len()
                }
            };
            if !valid {
                return Err(refusal());
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Change {
    pub id: String,
    pub before: Value,
    pub after: Value,
}

/// Validate the entire authored file and produce only literal splices. Unknown data refuses all.
pub fn prepare(bytes: &[u8], snapshot: &Snapshot) -> StudioResult<(String, Vec<Change>)> {
    snapshot.checked()?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(refusal());
    }
    let original = std::str::from_utf8(bytes).map_err(|_| refusal())?;
    let source: Source = serde_json::from_str(original).map_err(|_| refusal())?;
    if source.0.is_empty() {
        return Err(refusal());
    }
    let mut found = BTreeMap::new();
    for (group_id, group) in &source.0 {
        if !identifier(group_id)
            || group.values.is_empty()
            || group.name.as_ref().is_some_and(|s| !text(s, 60))
        {
            return Err(refusal());
        }
        for (key, entry) in &group.values {
            let id = format!("{group_id}.{key}");
            if !identifier(key) || id.len() > 64 || found.len() >= 64 {
                return Err(refusal());
            }
            found.insert(id, (group_id, key, entry));
        }
    }
    if found.len() != snapshot.values.len() {
        return Err(refusal());
    }
    let mut output = original.to_owned();
    let mut changes = Vec::new();
    for runtime in &snapshot.values {
        let (group, key, entry) = found.get(runtime.id()).ok_or_else(refusal)?;
        let (before, path) = match entry {
            Entry::Boolean(b) if matches!(runtime, LiveValue::Boolean { .. }) => (
                Value::Bool(*b),
                vec![(*group).clone(), "values".into(), (*key).clone()],
            ),
            Entry::Boolean(_) => return Err(refusal()),
            Entry::Meta(m) => {
                if m.name.as_ref().is_some_and(|s| !text(s, 60))
                    || m.unit.as_ref().is_some_and(|s| !text(s, 12))
                    || m.note.as_ref().is_some_and(|s| !text(s, 300))
                    || m.when.as_ref().is_some_and(|s| s != "live")
                {
                    return Err(refusal());
                }
                let valid = match runtime {
                    LiveValue::Boolean { .. } => {
                        m.value.is_boolean()
                            && m.min.is_none()
                            && m.max.is_none()
                            && m.step.is_none()
                            && m.choices.is_none()
                    }
                    LiveValue::Number { min, max, step, .. } => {
                        m.choices.is_none()
                            && [m.min, m.max, m.step]
                                .iter()
                                .flatten()
                                .all(|n| !(*n == 0.0 && n.is_sign_negative()))
                            && m.min == Some(*min)
                            && m.max == Some(*max)
                            && m.step == Some(*step)
                            && m.value
                                .as_f64()
                                .is_some_and(|v| number(v, *min, *max, *step))
                    }
                    LiveValue::Enum { options, .. } => {
                        m.min.is_none()
                            && m.max.is_none()
                            && m.step.is_none()
                            && m.choices.as_ref() == Some(options)
                            && m.value
                                .as_str()
                                .is_some_and(|s| options.iter().any(|o| o == s))
                    }
                };
                if !valid {
                    return Err(refusal());
                }
                (
                    m.value.clone(),
                    vec![
                        (*group).clone(),
                        "values".into(),
                        (*key).clone(),
                        "value".into(),
                    ],
                )
            }
        };
        let after = runtime.value();
        // Preserve the literal spelling, including -0, when the value already matches.
        let same = if let (Some(a), Some(b)) = (before.as_f64(), after.as_f64()) {
            a.to_bits() == b.to_bits()
        } else {
            before == after
        };
        if same {
            continue;
        }
        output = crate::environment::json_edit::edit(
            &output,
            &path,
            &crate::environment::json_edit::JsonOp::Set(after.clone()),
        )
        .map_err(|_| refusal())?;
        changes.push(Change {
            id: runtime.id().into(),
            before,
            after,
        });
    }
    Ok((output, changes))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn snapshot() -> Snapshot {
        serde_json::from_value(serde_json::json!({"schemaRevision":"sample-1","lastSequence":7,
            "sourceValues":{"path":"public/data/values.json","version":"a".repeat(64)},
            "values":[{"id":"motion.speed","label":"Speed","kind":"number","value":2.5,"min":0,"max":10,"step":0.5},
                {"id":"motion.grid","label":"Grid","kind":"boolean","value":false},
                {"id":"motion.color","label":"Color","kind":"enum","value":"blue","options":["green","blue"]}]})).unwrap()
    }
    const SOURCE:&str="{\r\n  \"motion\": {\"name\": \"Motion\", \"values\": {\r\n    \"speed\": { \"value\": 1.0, \"min\": 0, \"max\": 10, \"step\": 0.5, \"note\": \"Keep layout\" },\r\n    \"grid\": true,\r\n    \"color\": {\"value\": \"green\", \"choices\": [\"green\", \"blue\"]}\r\n  }}\r\n}\r\n";
    #[test]
    fn only_three_previewed_literals_change_with_unrelated_crlf_bytes_preserved() {
        let (saved, changes) = prepare(SOURCE.as_bytes(), &snapshot()).unwrap();
        assert_eq!(
            saved,
            SOURCE
                .replace("\"value\": 1.0", "\"value\": 2.5")
                .replace("\"grid\": true", "\"grid\": false")
                .replace("\"value\": \"green\"", "\"value\": \"blue\"")
        );
        assert_eq!(changes.len(), 3);
        assert_eq!(changes[0].id, "motion.speed");
        assert_eq!(changes[0].before, serde_json::json!(1.0));
        assert_eq!(changes[0].after, serde_json::json!(2.5));
        assert!(prepare(saved.as_bytes(), &snapshot()).unwrap().1.is_empty());
    }
    #[test]
    fn unknown_duplicate_unsupported_or_non_live_source_refuses_the_whole_save() {
        for source in [
            SOURCE.replace("\"name\": \"Motion\",", "\"unknown\": true,"),
            SOURCE.replace("\"grid\": true", "\"grid\": true, \"grid\": false"),
            SOURCE.replace("\"min\": 0", "\"min\": 0, \"min\": 1"),
            SOURCE.replace("\"value\": 1.0", "\"value\": 1.0, \"value\": 2.0"),
            SOURCE.replace("\"note\": \"Keep layout\"", "\"when\": \"restart\""),
            SOURCE.replace("\"note\": \"Keep layout\"", "\"note\": null"),
            SOURCE.replace("\"value\": 1.0", "\"value\": 1.1"),
            SOURCE.replace("[\"green\", \"blue\"]", "[\"blue\", \"green\"]"),
            SOURCE.replace("\"grid\": true", "\"grid\": 1"),
            SOURCE.replace("\"max\": 10", "\"max\": 11"),
            "{\"motion\":{\"grid\":true}}".into(),
            "{\"motion\":{\"values\":{\"grid\":true}},\"motion\":{\"values\":{\"grid\":false}}}"
                .into(),
            "null".into(),
        ] {
            assert!(
                prepare(source.as_bytes(), &snapshot()).is_err(),
                "accepted {source}"
            );
        }
        assert!(prepare(&[255], &snapshot()).is_err());
        assert!(prepare(&vec![b' '; MAX_BYTES as usize + 1], &snapshot()).is_err());
    }
    #[test]
    fn complete_typed_schema_and_original_identifiers_are_required() {
        let base = snapshot();
        for action in 0..6 {
            let mut s = base.clone();
            match action {
                0 => {
                    s.values.pop();
                }
                1 => s.values.push(s.values[0].clone()),
                2 => {
                    s.values[0] = LiveValue::Boolean {
                        id: "motion.speed".into(),
                        label: "Speed".into(),
                        value: true,
                    }
                }
                3 => {
                    if let LiveValue::Number { value, .. } = &mut s.values[0] {
                        *value = 2.6
                    }
                }
                4 => {
                    if let LiveValue::Number { id, .. } = &mut s.values[0] {
                        *id = "Motion.speed".into()
                    }
                }
                _ => s.source_values.path = "../values.json".into(),
            }
            assert!(prepare(SOURCE.as_bytes(), &s).is_err());
        }
    }
    #[test]
    fn unchanged_numeric_literal_keeps_spelling_and_negative_zero_refuses_persistence() {
        let mut s = snapshot();
        if let LiveValue::Number { value, .. } = &mut s.values[0] {
            *value = 1.0;
        }
        let (saved, _) = prepare(SOURCE.as_bytes(), &s).unwrap();
        assert!(saved.contains("\"value\": 1.0"));
        if let LiveValue::Number { value, .. } = &mut s.values[0] {
            *value = -0.0;
        }
        assert!(prepare(SOURCE.as_bytes(), &s).is_err());
        if let LiveValue::Number { value, .. } = &mut s.values[0] {
            *value = 0.0;
        }
        assert!(prepare(
            SOURCE.replace("\"value\": 1.0", "\"value\": -0").as_bytes(),
            &s
        )
        .is_err());
    }
}
