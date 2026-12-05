//! Source upload planning is distinct from static export reachability.
//! Only expendable, unheld reference files can stay on this machine to fit limits.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
mod review;
pub(super) use review::{confirm, inspect, prepare, snapshot, Review};

pub(super) fn blocker(plan: &Plan) -> Option<serde_json::Value> {
    plan.over.as_ref().map(|over| serde_json::json!({"code":"SOURCE_PLAN_LIMIT","message":format!("Required source exceeds the {} limit ({} allowed). Review source paths and the largest files before uploading.",over.limit,over.allowed)}))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Measured {
    pub path: String,
    pub bytes: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    pub files: usize,
    pub file_bytes: u64,
    pub bytes: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            files: 20_000,
            file_bytes: super::project::MAX_FILE,
            bytes: super::project::MAX_TOTAL,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Over {
    pub limit: String,
    pub allowed: u64,
    pub files: usize,
    pub bytes: u64,
    pub largest: Vec<Measured>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub taken: Vec<Measured>,
    pub held_back: Vec<Measured>,
    pub bytes: u64,
    pub carried: Vec<Measured>,
    pub recipe_bytes: Option<u64>,
    pub over: Option<Over>,
}
/// Cloud-held paths are protected even when a local copy changed. Carried files
/// are cloud bytes not replaced by local source; their actual metadata counts.
#[derive(Default)]
pub struct Room {
    pub held: BTreeSet<String>,
    pub carried: Vec<Measured>,
    /// Only a recipe actually added to the source copy is reserved here. An
    /// existing recipe is already in `measured`; manifest-only settings aren't a file.
    pub recipe_bytes: Option<u64>,
}
fn under(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|tail| tail.starts_with('/'))
}
fn spare_rank(path: &str) -> Option<u8> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let extension = name.rsplit('.').next().unwrap_or_default();
    if !under(path, "references")
        || under(path, "references/key-frames")
        || under(path, "references/screens")
        || path.split('/').any(|part| part.starts_with('.'))
        || matches!(
            extension.to_ascii_lowercase().as_str(),
            "md" | "txt" | "json"
        )
    {
        return None;
    }
    Some(
        if under(path, "references/chat") || under(path, "references/links") {
            0
        } else if under(path, "references/sheets") {
            2
        } else {
            1
        },
    )
}
fn wide_bytes(files: &[Measured]) -> u128 {
    files.iter().map(|f| u128::from(f.bytes)).sum()
}
fn bytes(files: &[Measured]) -> u64 {
    files.iter().fold(0u64, |n, f| n.saturating_add(f.bytes))
}
fn over_of(
    taken: &[Measured],
    carried: &[Measured],
    recipe: Option<u64>,
    limits: Limits,
) -> Option<Over> {
    let count = taken
        .len()
        .saturating_add(carried.len())
        .saturating_add(usize::from(recipe.is_some()));
    let total = bytes(taken)
        .saturating_add(bytes(carried))
        .saturating_add(recipe.unwrap_or(0));
    let mut largest: Vec<_> = taken.iter().chain(carried).cloned().collect();
    if let Some(bytes) = recipe {
        largest.push(Measured {
            path: super::project::CONFIG.into(),
            bytes,
        });
    }
    largest.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.path.cmp(&b.path)));
    let (limit, allowed) = if largest.first().is_some_and(|f| f.bytes > limits.file_bytes) {
        largest.truncate(1);
        ("file", limits.file_bytes)
    } else if total > limits.bytes {
        ("bytes", limits.bytes)
    } else if count > limits.files {
        ("files", limits.files as u64)
    } else {
        return None;
    };
    largest.truncate(5);
    Some(Over {
        limit: limit.into(),
        allowed,
        files: count,
        bytes: total,
        largest,
    })
}
/// Deterministic metadata-only plan. Required source is never silently omitted.
/// Callers validate paths/collisions, then copy only this exact plan with bounded
/// no-follow reads and refuse if any selected metadata or content changes.
pub fn plan(measured: &[Measured], room: &Room, limits: Limits) -> Plan {
    let local: BTreeSet<_> = measured.iter().map(|f| f.path.as_str()).collect();
    let carried: BTreeMap<_, _> = room
        .carried
        .iter()
        .filter(|f| !local.contains(f.path.as_str()))
        .map(|f| (f.path.clone(), f.clone()))
        .collect();
    let carried: Vec<_> = carried.into_values().collect();
    let recipe = room.recipe_bytes.filter(|_| {
        !local.contains(super::project::CONFIG)
            && !carried.iter().any(|f| f.path == super::project::CONFIG)
    });
    let protected: BTreeSet<_> = room
        .held
        .iter()
        .map(|p| p.to_lowercase())
        .chain(room.carried.iter().map(|f| f.path.to_lowercase()))
        .collect();
    let mut candidates: Vec<_> = measured
        .iter()
        .filter_map(|f| {
            if protected.contains(&f.path.to_lowercase()) {
                None
            } else {
                spare_rank(&f.path).map(|rank| (rank, f))
            }
        })
        .collect();
    candidates.sort_by(|(ar, a), (br, b)| {
        ar.cmp(br)
            .then(b.bytes.cmp(&a.bytes))
            .then(a.path.cmp(&b.path))
    });
    let mut omitted: BTreeSet<_> = candidates
        .iter()
        .filter(|(_, f)| f.bytes > limits.file_bytes)
        .map(|(_, f)| f.path.as_str())
        .collect();
    let mut total = wide_bytes(measured) + wide_bytes(&carried) + u128::from(recipe.unwrap_or(0));
    let mut count = measured
        .len()
        .saturating_add(carried.len())
        .saturating_add(usize::from(recipe.is_some()));
    for (_, file) in &candidates {
        if omitted.contains(file.path.as_str()) {
            total = total.saturating_sub(u128::from(file.bytes));
            count = count.saturating_sub(1);
        }
    }
    for (_, file) in candidates {
        if total <= u128::from(limits.bytes) && count <= limits.files {
            break;
        }
        if omitted.insert(file.path.as_str()) {
            total = total.saturating_sub(u128::from(file.bytes));
            count = count.saturating_sub(1);
        }
    }
    let (mut held_back, mut taken): (Vec<_>, Vec<_>) = measured
        .iter()
        .cloned()
        .partition(|f| omitted.contains(f.path.as_str()));
    held_back.sort_by(|a, b| a.path.cmp(&b.path));
    taken.sort_by(|a, b| a.path.cmp(&b.path));
    let over = over_of(&taken, &carried, recipe, limits);
    Plan {
        bytes: bytes(&taken),
        taken,
        held_back,
        carried,
        recipe_bytes: recipe,
        over,
    }
}

#[cfg(test)]
mod tests;
