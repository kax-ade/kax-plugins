//! **One member of a JSON document, changed in place** — the rest of the text untouched.
//!
//! `~/.claude.json` is Claude Code's own file: hundreds of keys in the order Claude wrote them, and
//! Claude rewrites it while sessions run. Parsing it into `serde_json::Value` and writing that back
//! would re-sort every key (this workspace's `serde_json` has no `preserve_order`) and re-indent the
//! file — "only that key changes" would be true of the data and false of the file a person diffs.
//!
//! So an edit is a splice: the scanner finds the byte span of the member at a key path, and the
//! edit replaces, removes or inserts exactly that span (with its separating comma). Everything else
//! is copied byte for byte. [`edit`] then parses the result and refuses it unless it equals the
//! original with that one change applied to the parsed value — the scanner is small, and a scanner
//! bug must surface as a refused edit rather than as a damaged file.

use serde_json::Value;

/// What happens to the member at the path.
#[derive(Clone, Debug, PartialEq)]
pub enum JsonOp {
    /// Delete the member. An absent member is an error: there is nothing to remove.
    Remove,
    /// Set the member to this value, inserting it after the object's last member when absent.
    Set(Value),
}

/// One `"key": value` member of an object, by byte offsets into the source.
#[derive(Debug)]
struct Member {
    key: String,
    key_start: usize,
    value_start: usize,
    value_end: usize,
}

struct Scanner<'a> {
    src: &'a [u8],
}

impl<'a> Scanner<'a> {
    fn ws(&self, mut pos: usize) -> usize {
        while pos < self.src.len() && matches!(self.src[pos], b' ' | b'\t' | b'\n' | b'\r') {
            pos += 1;
        }
        pos
    }

    /// The end of the string starting at `pos` (which is a `"`), one past its closing quote.
    fn string_end(&self, pos: usize) -> Result<usize, String> {
        let mut i = pos + 1;
        while i < self.src.len() {
            match self.src[i] {
                b'\\' => i += 2,
                b'"' => return Ok(i + 1),
                _ => i += 1,
            }
        }
        Err("an unterminated string".to_string())
    }

    /// The end of the value starting at `pos`.
    fn value_end(&self, pos: usize) -> Result<usize, String> {
        match self.src.get(pos) {
            Some(b'"') => self.string_end(pos),
            Some(b'{') => Ok(self.object(pos)?.1),
            Some(b'[') => {
                let mut i = self.ws(pos + 1);
                if self.src.get(i) == Some(&b']') {
                    return Ok(i + 1);
                }
                loop {
                    i = self.ws(self.value_end(i)?);
                    match self.src.get(i) {
                        Some(b',') => i = self.ws(i + 1),
                        Some(b']') => return Ok(i + 1),
                        _ => return Err("an array that does not close".to_string()),
                    }
                }
            }
            Some(_) => {
                let mut i = pos;
                while i < self.src.len()
                    && !matches!(
                        self.src[i],
                        b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r'
                    )
                {
                    i += 1;
                }
                if i == pos {
                    Err("a value expected".to_string())
                } else {
                    Ok(i)
                }
            }
            None => Err("the document ends early".to_string()),
        }
    }

    /// The members of the object starting at `pos` (a `{`), and the offset one past its `}`.
    fn object(&self, pos: usize) -> Result<(Vec<Member>, usize), String> {
        if self.src.get(pos) != Some(&b'{') {
            return Err("an object expected".to_string());
        }
        let mut members = Vec::new();
        let mut i = self.ws(pos + 1);
        if self.src.get(i) == Some(&b'}') {
            return Ok((members, i + 1));
        }
        loop {
            if self.src.get(i) != Some(&b'"') {
                return Err("an object key expected".to_string());
            }
            let key_end = self.string_end(i)?;
            let key: String = serde_json::from_slice(&self.src[i..key_end])
                .map_err(|err| format!("an unreadable key: {err}"))?;
            let colon = self.ws(key_end);
            if self.src.get(colon) != Some(&b':') {
                return Err("a `:` expected".to_string());
            }
            let value_start = self.ws(colon + 1);
            let value_end = self.value_end(value_start)?;
            members.push(Member {
                key,
                key_start: i,
                value_start,
                value_end,
            });
            let next = self.ws(value_end);
            match self.src.get(next) {
                Some(b',') => i = self.ws(next + 1),
                Some(b'}') => return Ok((members, next + 1)),
                _ => return Err("an object that does not close".to_string()),
            }
        }
    }
}

/// The object members at `path[..len-1]`, and where that object starts.
fn locate(src: &str, path: &[String]) -> Result<(usize, Vec<Member>), String> {
    let scanner = Scanner {
        src: src.as_bytes(),
    };
    let mut start = scanner.ws(0);
    for segment in &path[..path.len() - 1] {
        let (members, _) = scanner.object(start)?;
        let member = members
            .into_iter()
            .find(|m| &m.key == segment)
            .ok_or_else(|| format!("`{segment}` is not in the file"))?;
        start = member.value_start;
    }
    Ok((start, scanner.object(start)?.0))
}

/// The value at `path` as its source text, or `None` when the member is absent.
///
/// # Errors
/// When the document cannot be scanned or a parent on the path is missing or not an object.
pub fn raw_at(src: &str, path: &[String]) -> Result<Option<String>, String> {
    let Some(last) = path.last() else {
        return Err("an empty key path".to_string());
    };
    let (_, members) = locate(src, path)?;
    Ok(members
        .iter()
        .find(|m| &m.key == last)
        .map(|m| src[m.value_start..m.value_end].to_string()))
}

/// The value at `path`, parsed, or `None` when absent. Missing parents read as absent too.
#[must_use]
pub fn value_at<'v>(value: &'v Value, path: &[String]) -> Option<&'v Value> {
    path.iter().try_fold(value, |node, key| node.get(key))
}

/// `op` applied to the parsed value: what the spliced text must parse back to.
fn apply_to_value(value: &mut Value, path: &[String], op: &JsonOp) -> Result<(), String> {
    let (last, parents) = path.split_last().ok_or("an empty key path")?;
    let mut node = value;
    for key in parents {
        node = node
            .get_mut(key)
            .ok_or_else(|| format!("`{key}` is not in the file"))?;
    }
    let object = node
        .as_object_mut()
        .ok_or("the key's parent is not an object")?;
    match op {
        JsonOp::Remove => {
            object
                .remove(last)
                .ok_or_else(|| format!("`{last}` is not in the file"))?;
        }
        JsonOp::Set(new) => {
            object.insert(last.clone(), new.clone());
        }
    }
    Ok(())
}

/// The whitespace between the start of a member's line and its key, to indent an inserted sibling.
fn indent_before(src: &str, key_start: usize) -> &str {
    let line_start = src[..key_start].rfind('\n').map_or(0, |i| i + 1);
    let prefix = &src[line_start..key_start];
    if prefix.chars().all(|c| c == ' ' || c == '\t') {
        prefix
    } else {
        ""
    }
}

/// `src` with `op` applied to the member at `path`, every other byte kept.
///
/// # Errors
/// When the document cannot be scanned, a parent is missing, a removed member is absent, or the
/// result does not parse to exactly the original with that one change — the last is the guard
/// against this module, not against the file.
pub fn edit(src: &str, path: &[String], op: &JsonOp) -> Result<String, String> {
    let last = path.last().ok_or("an empty key path")?;
    let (object_start, members) = locate(src, path)?;
    let index = members.iter().position(|m| &m.key == last);
    let out = match (op, index) {
        (JsonOp::Remove, None) => return Err(format!("`{last}` is not in the file")),
        (JsonOp::Remove, Some(i)) => {
            let member = &members[i];
            let (from, to) = if members.len() == 1 {
                // The only member: the object becomes `{}`, keeping what followed the brace.
                let close = src[member.value_end..]
                    .find('}')
                    .map(|off| member.value_end + off)
                    .ok_or("an object that does not close")?;
                (object_start + 1, close)
            } else if i == 0 {
                // The first of several: up to the next member's key, taking the comma with it.
                (member.key_start, members[1].key_start)
            } else {
                // Any later one: from the end of the previous value, taking the comma before it.
                (members[i - 1].value_end, member.value_end)
            };
            format!("{}{}", &src[..from], &src[to..])
        }
        (JsonOp::Set(new), Some(i)) => {
            let member = &members[i];
            let text = serde_json::to_string(new).map_err(|err| err.to_string())?;
            format!(
                "{}{}{}",
                &src[..member.value_start],
                text,
                &src[member.value_end..]
            )
        }
        (JsonOp::Set(new), None) => {
            let key = serde_json::to_string(last).map_err(|err| err.to_string())?;
            let text = serde_json::to_string(new).map_err(|err| err.to_string())?;
            match members.last() {
                Some(previous) => {
                    // Siblings on their own lines get the new one on its own line, at their indent.
                    let separator = if src[object_start..previous.key_start].contains('\n') {
                        format!(",\n{}", indent_before(src, previous.key_start))
                    } else {
                        ", ".to_string()
                    };
                    format!(
                        "{}{separator}{key}: {text}{}",
                        &src[..previous.value_end],
                        &src[previous.value_end..]
                    )
                }
                None => format!(
                    "{}{key}: {text}{}",
                    &src[..=object_start],
                    &src[object_start + 1..]
                ),
            }
        }
    };
    // The guard: the result must be the original, parsed, with exactly this change.
    let mut expected: Value =
        serde_json::from_str(src).map_err(|err| format!("the file is not JSON: {err}"))?;
    apply_to_value(&mut expected, path, op)?;
    let actual: Value = serde_json::from_str(&out)
        .map_err(|err| format!("the edit would leave the file unreadable: {err}"))?;
    if actual != expected {
        return Err("the edit would change more than the one key, so it was not made".to_string());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn p(path: &[&str]) -> Vec<String> {
        path.iter().map(|s| (*s).to_string()).collect()
    }

    const DOC: &str = "{\n  \"numStartups\": 12,\n  \"mcpServers\": {\n    \"unityMCP\": {\n      \"type\": \"http\",\n      \"url\": \"http://127.0.0.1:8080/mcp\"\n    },\n    \"fs\": { \"command\": \"npx\" }\n  },\n  \"zeta\": [1, 2]\n}\n";

    #[test]
    fn removing_a_middle_or_last_member_keeps_every_other_byte() {
        let out = edit(DOC, &p(&["mcpServers", "fs"]), &JsonOp::Remove).unwrap();
        assert_eq!(
            out,
            DOC.replace(",\n    \"fs\": { \"command\": \"npx\" }", "")
        );
        let out = edit(DOC, &p(&["zeta"]), &JsonOp::Remove).unwrap();
        assert_eq!(out, DOC.replace(",\n  \"zeta\": [1, 2]", ""));
    }

    #[test]
    fn removing_the_first_member_takes_its_trailing_comma() {
        let out = edit(DOC, &p(&["mcpServers", "unityMCP"]), &JsonOp::Remove).unwrap();
        assert!(
            out.contains("\"mcpServers\": {\n    \"fs\": { \"command\": \"npx\" }\n  }"),
            "{out}"
        );
        assert!(out.starts_with("{\n  \"numStartups\": 12,"));
    }

    #[test]
    fn removing_the_only_member_leaves_an_empty_object() {
        let src = "{\"a\": {\"only\": true}, \"b\": 1}";
        let out = edit(src, &p(&["a", "only"]), &JsonOp::Remove).unwrap();
        assert_eq!(out, "{\"a\": {}, \"b\": 1}");
    }

    #[test]
    fn setting_an_existing_member_replaces_only_its_value() {
        let out = edit(DOC, &p(&["numStartups"]), &JsonOp::Set(json!(13))).unwrap();
        assert_eq!(
            out,
            DOC.replace("\"numStartups\": 12", "\"numStartups\": 13")
        );
    }

    #[test]
    fn inserting_a_member_matches_its_siblings_layout() {
        let out = edit(
            DOC,
            &p(&["disabledMcpServers"]),
            &JsonOp::Set(json!(["unityMCP"])),
        )
        .unwrap();
        assert_eq!(
            out,
            DOC.replace(
                "\"zeta\": [1, 2]\n}",
                "\"zeta\": [1, 2],\n  \"disabledMcpServers\": [\"unityMCP\"]\n}"
            )
        );
        let inline = edit("{\"a\": 1}", &p(&["b"]), &JsonOp::Set(json!(true))).unwrap();
        assert_eq!(inline, "{\"a\": 1, \"b\": true}");
        let empty = edit("{\"o\": {}}", &p(&["o", "k"]), &JsonOp::Set(json!("v"))).unwrap();
        assert_eq!(empty, "{\"o\": {\"k\": \"v\"}}");
    }

    #[test]
    fn keys_with_escapes_and_strings_with_braces_are_scanned_correctly() {
        let src = r#"{"we\"ird}": "va}l,ue", "x": {"y": "]"}}"#;
        assert_eq!(
            raw_at(src, &p(&["we\"ird}"])).unwrap().as_deref(),
            Some(r#""va}l,ue""#)
        );
        let out = edit(src, &p(&["we\"ird}"]), &JsonOp::Remove).unwrap();
        assert_eq!(out, r#"{"x": {"y": "]"}}"#);
    }

    #[test]
    fn a_missing_member_or_parent_is_refused() {
        assert!(edit(DOC, &p(&["nope"]), &JsonOp::Remove).is_err());
        assert!(edit(DOC, &p(&["nope", "x"]), &JsonOp::Set(json!(1))).is_err());
        assert!(edit("not json", &p(&["a"]), &JsonOp::Remove).is_err());
    }
}
