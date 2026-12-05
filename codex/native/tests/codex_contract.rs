//! The Codex schema conformance gate: does `CONTRACT` still agree with `codex app-server`'s own
//! description of its protocol?
//!
//! `cadre_provider_codex::codex_app_server::contract` carries the design and the six parameters Spec A
//! required to be settled. This file is the machinery, and the two tests are deliberately unequal:
//!
//! - [`the_contract_still_matches_the_recorded_schema`] runs everywhere, needs **no `codex`**, and
//!   is the CI gate. It re-evaluates `CONTRACT` against the checked-in snapshot.
//! - [`the_installed_codex_still_matches_the_snapshot`] is `#[ignore]`d, runs the real generator,
//!   and is **the only thing here that can notice the vendor moving**.
//!
//! Refresh the snapshot with a `codex` on `PATH` (or `CADRE_CODEX_PATH` set):
//!
//! ```text
//! CADRE_CODEX_SCHEMA_BLESS=1 cargo test -p cadre-adapter --test codex_contract -- --ignored
//! ```
//!
//! It writes `tests/fixtures/codex-schema/snapshot.json`, whose diff is exactly the modelled
//! subset's change and is therefore reviewable. Bump `contract::RECORDED_AGAINST` in the same
//! commit; [`the_snapshot_and_the_contract_name_the_same_build`] fails if you do not.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use cadre_provider_codex::codex_app_server::contract::{
    At, Claim, Finding, FindingCode, MethodSpec, Provenance, Role, Shape, Use, CONTRACT,
    GENERATOR_COMMAND, KNOWN_DIVERGENCES, RECORDED_AGAINST,
};
use serde_json::{json, Map, Value};

// ---------------------------------------------------------------------------------------------
// The snapshot: a projection of the generated schema onto exactly the claims `CONTRACT` makes.
// ---------------------------------------------------------------------------------------------
//
// **Why a projection rather than the schema itself.** The generator emits ~1.5 MiB across 39 files
// and 176 methods; fully resolving just the 18 methods CADRE models still comes to 269 KiB, most of
// it sub-schemas nothing here reads. Checking that in would make the reviewable artifact — the diff
// on a refresh — unreadable, which is the failure mode that gets a gate ignored.
//
// The projection has one consequence, and it is a **feature**: a claim added to `CONTRACT` that the
// snapshot was not generated for is reported as `SnapshotStale` rather than silently passing. You
// cannot assert a new thing about the vendor's schema without having looked at a real vendor
// schema. That is `wire.rs`'s `Provenance::Recorded` rule — "a frame cannot be *claimed* as
// verified without a recording that shows it" — applied to a schema instead of to bytes.

fn snapshot_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/codex-schema/snapshot.json")
}

/// `role|method` — the identity of a method in the snapshot.
fn method_key(role: Role, method: &str) -> String {
    format!("{}|{}", role.as_str(), method)
}

/// `role|method|at` — the identity of one of a method's two objects.
fn object_key(role: Role, method: &str, at: At) -> String {
    format!("{}|{}|{}", role.as_str(), method, at.as_str())
}

/// `role|method|at|path` — the identity of one claim's target.
fn path_key(role: Role, method: &str, claim: &Claim) -> String {
    format!(
        "{}|{}|{}|{}",
        role.as_str(),
        method,
        claim.at.as_str(),
        claim.path
    )
}

// ---------------------------------------------------------------------------------------------
// The evaluator. Pure: snapshot in, findings out.
// ---------------------------------------------------------------------------------------------

fn evaluate(contract: &[MethodSpec], snapshot: &Value) -> Vec<Finding> {
    let mut findings = Vec::new();
    let unions = snapshot["unionMethods"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let objects = snapshot["objects"].as_object().cloned().unwrap_or_default();
    let paths = snapshot["paths"].as_object().cloned().unwrap_or_default();

    let mut claimed: BTreeSet<String> = BTreeSet::new();
    for spec in contract {
        claimed.insert(method_key(spec.role, spec.method));
    }

    for spec in contract {
        let in_declared_role = union_has(&unions, spec.role, spec.method);
        if !in_declared_role {
            // A method that moved between unions changed direction, which mis-routes every frame of
            // it — worth telling apart from one that vanished.
            let elsewhere = [
                Role::ClientRequest,
                Role::ClientNotification,
                Role::ServerRequest,
                Role::ServerNotification,
            ]
            .into_iter()
            .find(|role| *role != spec.role && union_has(&unions, *role, spec.method));
            match elsewhere {
                Some(role) => findings.push(Finding::new(
                    spec.method,
                    FindingCode::RoleMismatch,
                    role.as_str(),
                    format!(
                        "CONTRACT declares it a {}; the schema puts it in {}",
                        spec.role.as_str(),
                        role.as_str()
                    ),
                )),
                None => findings.push(Finding::new(
                    spec.method,
                    FindingCode::MethodAbsent,
                    "",
                    format!("no {} declares it", spec.role.union_file()),
                )),
            }
            // Its claims are not evaluated: a claim about a method that does not exist is not an
            // independent fact, and reporting five of them would bury the one that matters.
            continue;
        }

        for claim in spec.claims {
            findings.extend(evaluate_claim(spec, claim, &paths));
        }
        for at in [At::Params, At::Result] {
            if spec.role.authors(at) {
                findings.extend(evaluate_authored(spec, at, &objects));
            }
        }
    }

    // Additive, and the only non-breaking code there is: everything the schema has and CONTRACT
    // does not claim.
    for (role_name, methods) in &unions {
        for method in methods
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if !claimed.contains(&format!("{role_name}|{method}")) {
                findings.push(Finding::new(
                    method,
                    FindingCode::UnmodelledMethod,
                    role_name.clone(),
                    "in the schema, not modelled by CADRE",
                ));
            }
        }
    }

    findings.sort();
    findings
}

fn union_has(unions: &Map<String, Value>, role: Role, method: &str) -> bool {
    unions
        .get(role.as_str())
        .and_then(Value::as_array)
        .is_some_and(|list| list.iter().any(|m| m.as_str() == Some(method)))
}

fn evaluate_claim(spec: &MethodSpec, claim: &Claim, paths: &Map<String, Value>) -> Vec<Finding> {
    let key = path_key(spec.role, spec.method, claim);
    let subject = format!("{}.{}", claim.at.as_str(), claim.path);
    let Some(entry) = paths.get(&key) else {
        return vec![Finding::new(
            spec.method,
            FindingCode::SnapshotStale,
            subject,
            format!(
                "{} claims it, and the snapshot was generated before that claim existed — \
                 regenerate with `{GENERATOR_COMMAND}`",
                claim.site
            ),
        )];
    };
    if entry["present"] != json!(true) {
        return vec![Finding::new(
            spec.method,
            FindingCode::PathAbsent,
            subject,
            format!("{} depends on it; the schema has no such field", claim.site),
        )];
    }

    let mut findings = Vec::new();
    let types: Vec<&str> = entry["types"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if let Some(needed) = claim.shape.json_type() {
        // **The rule is different in each direction**, and collapsing the two is a false green.
        //
        // A field CADRE *reads* must be *only* the type it reads: a widening from `string` to
        // `string | object` is breaking, because `as_str()` on the new object silently yields
        // `None` and the transcript loses the value without an error. So every type the schema
        // allows must be one this code copes with. `null` is exempt — it is how this generator
        // spells "optional", every read site here already treats absent and null alike, and firing
        // on it would make the gate noise.
        //
        // A field CADRE *writes* only needs the type it writes to be *among* those allowed: a
        // widened field still accepts the narrow value we send.
        //
        // An empty type set means the schema names no `type` at that node. Not evidence either
        // way, so it is not reported.
        let mismatch = match claim.use_ {
            Use::Reads => !types.is_empty() && types.iter().any(|t| *t != needed && *t != "null"),
            Use::Writes => !types.is_empty() && !types.contains(&needed),
        };
        if mismatch {
            findings.push(Finding::new(
                spec.method,
                FindingCode::TypeMismatch,
                subject.clone(),
                format!(
                    "{} {} it as {needed}; the schema allows {}",
                    claim.site,
                    if claim.use_ == Use::Reads {
                        "reads"
                    } else {
                        "writes"
                    },
                    types.join("/")
                ),
            ));
        }
    }

    if claim.use_ == Use::Writes && !claim.literals.is_empty() {
        let accepted: Vec<&str> = entry["stringValues"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        for literal in claim.literals {
            if !accepted.contains(literal) {
                findings.push(Finding::new(
                    spec.method,
                    FindingCode::ValueRejected,
                    format!("{subject}={literal}"),
                    format!(
                        "{} writes it as a bare string; the schema accepts {} there",
                        claim.site,
                        if accepted.is_empty() {
                            "no bare string".to_string()
                        } else {
                            accepted.join(", ")
                        }
                    ),
                ));
            }
        }
    }
    findings
}

/// Every required property of an object CADRE authors must be written by some claim.
///
/// This is the check that catches a *missing* field, which no per-claim check can: nothing in
/// `CONTRACT` mentions `permissions`, and that silence is precisely the defect.
fn evaluate_authored(spec: &MethodSpec, at: At, objects: &Map<String, Value>) -> Vec<Finding> {
    let key = object_key(spec.role, spec.method, at);
    let Some(entry) = objects.get(&key) else {
        return vec![Finding::new(
            spec.method,
            FindingCode::SnapshotStale,
            at.as_str(),
            format!(
                "the snapshot carries no {} object — regenerate with `{GENERATOR_COMMAND}`",
                at.as_str()
            ),
        )];
    };
    if entry["present"] != json!(true) {
        // No object at all — `initialized` has no params, and that is not a defect.
        return Vec::new();
    }
    // An object that is a union has no single `required` set to check against, and intersecting the
    // branches would answer "nothing is required" — a false green. Say so instead.
    if entry["alternatives"].as_u64().unwrap_or(1) > 1 {
        return vec![Finding::new(
            spec.method,
            FindingCode::Unverifiable,
            at.as_str(),
            format!(
                "the schema makes this object a union of {} alternatives, so `required` has no \
                 single answer; CONTRACT must name which variant CADRE writes",
                entry["alternatives"]
            ),
        )];
    }
    let written: BTreeSet<&str> = spec
        .claims
        .iter()
        .filter(|c| c.at == at && c.use_ == Use::Writes)
        .map(|c| c.path)
        .collect();
    entry["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|field| !written.contains(field))
        .map(|field| {
            Finding::new(
                spec.method,
                FindingCode::RequiredUnwritten,
                format!("{}.{field}", at.as_str()),
                "the schema requires it and CONTRACT declares no claim writing it",
            )
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// The extractor: a generated schema directory in, a snapshot out. Only the live test runs it.
// ---------------------------------------------------------------------------------------------

/// Normalisation, stated once so the gate's comparison unit is not folklore:
///
/// 1. `$ref` is **resolved**, never compared. A shared `definitions` entry therefore matters only
///    where a modelled method reaches it — a change to `NetworkPolicyAmendment` is not CADRE's
///    problem unless CADRE reads it.
/// 2. `oneOf` / `anyOf` are **alternatives**; `allOf` is a **conjunction**; and constraints written
///    beside a combinator are merged into every alternative rather than dropped. Getting this wrong
///    is a false green rather than noise, so [`Alternative`] does it structurally: a node becomes a
///    list of merged shapes, one per way a value could satisfy it. The generated schema has 263
///    `allOf` occurrences — including in `ClientRequest.json` and
///    `PermissionsRequestApprovalResponse.json` — so this is a reachable case, not a hypothetical.
/// 3. A path is **present if any alternative carries it**, and its type set is the union over those
///    that do. That is the honest reading of code which switches on `item.type` before touching
///    `item.command`; the strictness lives in `evaluate_claim`, which requires a *read* path's whole
///    type set to be readable rather than merely to include the readable case.
/// 4. `description`, `title`, `format`, `default` and `$schema` are **dropped**. They are prose and
///    presentation; a gate that fires on a reworded doc comment is a gate that gets ignored.
/// 5. `required` for an authored object comes from its **single** alternative. An object that is a
///    union has no single answer — `{x}` or `{y}` intersects to nothing while a payload writing
///    neither satisfies no branch — so the alternative count travels in the snapshot and
///    `evaluate_authored` reports [`FindingCode::Unverifiable`] rather than guessing. No authored
///    object is a union at the recorded build; this exists so that a vendor making one is loud.
/// 6. Everything is emitted through `BTreeMap`/`BTreeSet`, so the snapshot is byte-stable and two
///    refreshes of the same build produce no diff.
fn extract(dir: &Path, contract: &[MethodSpec]) -> Result<Value, String> {
    let mut union_methods = BTreeMap::new();
    let mut union_docs: BTreeMap<&str, (Value, Value)> = BTreeMap::new();
    for role in [
        Role::ClientRequest,
        Role::ClientNotification,
        Role::ServerRequest,
        Role::ServerNotification,
    ] {
        let doc = read_json(&dir.join(role.union_file()))?;
        let defs = doc.get("definitions").cloned().unwrap_or(json!({}));
        let branches = doc["oneOf"]
            .as_array()
            .ok_or_else(|| format!("{} has no oneOf", role.union_file()))?;
        let mut methods = Vec::new();
        for branch in branches {
            match method_name_of(branch, &defs) {
                Some(name) => methods.push(name),
                // Loud rather than skipped: a branch whose method literal this cannot read would
                // silently shrink the union, and a shrunk union turns a modelled method into a
                // `MethodAbsent` finding that looks exactly like the vendor removing it.
                None => {
                    return Err(format!(
                        "{}: a oneOf branch carries no readable method literal",
                        role.union_file()
                    ))
                }
            }
        }
        union_methods.insert(role.as_str().to_string(), methods);
        union_docs.insert(role.as_str(), (doc, defs));
    }

    let mut objects = BTreeMap::new();
    let mut paths = BTreeMap::new();
    for spec in contract {
        let (doc, defs) = &union_docs[spec.role.as_str()];
        let Some(entry) = doc["oneOf"].as_array().and_then(|list| {
            list.iter()
                .find(|v| method_name_of(v, defs).as_deref() == Some(spec.method))
        }) else {
            continue; // absent: `evaluate` reports the method, and its claims are not evaluated.
        };
        let params_node = entry["properties"].get("params");
        let params = params_node.map(|node| (node.clone(), defs.clone()));
        let result = params_node
            .and_then(params_reference)
            .and_then(|r| response_schema(dir, r.rsplit('/').next().unwrap_or_default()));

        for (at, schema) in [(At::Params, params), (At::Result, result)] {
            match schema {
                None => {
                    objects.insert(
                        object_key(spec.role, spec.method, at),
                        json!({ "present": false }),
                    );
                }
                Some((node, defs)) => {
                    let mut walk = Walk::new(&defs);
                    let mut alternatives = walk.alternatives(&node);
                    // CADRE writes params/results as objects. A nullable object has
                    // one authored shape; null carries no object requirements.
                    if spec.role.authors(at)
                        && alternatives.iter().any(|a| {
                            a.types
                                .as_ref()
                                .is_some_and(|types| types.contains("object"))
                        })
                    {
                        alternatives.retain(|a| {
                            !a.types
                                .as_ref()
                                .is_some_and(|types| types.len() == 1 && types.contains("null"))
                        });
                    }
                    let required: Vec<String> = alternatives
                        .first()
                        .map(|a| a.required.iter().cloned().collect())
                        .unwrap_or_default();
                    objects.insert(
                        object_key(spec.role, spec.method, at),
                        json!({
                            "present": true,
                            "alternatives": alternatives.len(),
                            "required": required,
                        }),
                    );
                    for claim in spec.claims.iter().filter(|c| c.at == at) {
                        paths.insert(
                            path_key(spec.role, spec.method, claim),
                            walk.resolve_path(&node, claim.path),
                        );
                    }
                    if walk.truncated {
                        return Err(format!(
                            "{} {} exceeded the alternative budget — the projection would be \
                             partial, and a partial projection is a false green",
                            spec.method,
                            at.as_str()
                        ));
                    }
                }
            }
        }
    }

    Ok(json!({
        "generator": GENERATOR_COMMAND,
        "recordedAgainst": RECORDED_AGAINST,
        "unionMethods": union_methods,
        "objects": objects,
        "paths": paths,
    }))
}

/// The method literal a union branch declares.
///
/// Goes through [`Walk::alternatives`] rather than indexing `properties.method.enum[0]` directly, so
/// a branch written as a `$ref`, as a nested `oneOf`, or with `const` instead of a one-member `enum`
/// is still read. At the recorded build every branch is an inline `enum`; this costs three lines and
/// removes a way for the union to shrink silently.
fn method_name_of(branch: &Value, defs: &Value) -> Option<String> {
    let mut walk = Walk::new(defs);
    for alternative in walk.alternatives(branch) {
        let Some(method) = alternative.properties.get("method").cloned() else {
            continue;
        };
        for literal in walk.alternatives(&method) {
            if let Some(first) = literal.strings.iter().next() {
                return Some(first.clone());
            }
        }
    }
    None
}

/// Nullable params use `anyOf: [$ref, null]` instead of a direct reference. A
/// response name is unambiguous only when the wrappers contain one params type.
fn params_reference(node: &Value) -> Option<&str> {
    if let Some(reference) = node["$ref"].as_str() {
        return Some(reference);
    }
    let branches = node
        .get("anyOf")
        .or_else(|| node.get("oneOf"))?
        .as_array()?;
    let mut non_null = branches.iter().filter(|branch| branch["type"] != "null");
    let reference = params_reference(non_null.next()?)?;
    non_null.next().is_none().then_some(reference)
}

#[test]
fn only_nullable_wrappers_identify_a_single_response_schema() {
    let reference = json!({"$ref":"#/definitions/FooParams"});
    for other in [
        json!({"type":"object"}),
        json!({"type":"string"}),
        json!({"$ref":"#/definitions/BarParams"}),
    ] {
        assert!(params_reference(&json!({"anyOf":[reference,other]})).is_none());
    }
    assert_eq!(
        params_reference(&json!({"anyOf":[reference,{"type":"null"}]})),
        Some("#/definitions/FooParams")
    );
}

#[test]
fn nullable_params_still_project_their_response_fields() {
    let dir = tempfile::tempdir().unwrap();
    for role in [
        Role::ClientRequest,
        Role::ClientNotification,
        Role::ServerRequest,
        Role::ServerNotification,
    ] {
        let schema = if role == Role::ClientRequest {
            json!({"oneOf":[{"properties":{"method":{"const":"account/rateLimits/read"},"params":{"anyOf":[{"$ref":"#/definitions/GetAccountRateLimitsParams"},{"type":"null"}]}}}],"definitions":{"GetAccountRateLimitsParams":{"type":"object","properties":{"capability":{"type":"boolean"}},"required":["capability"]}}})
        } else {
            json!({"oneOf":[]})
        };
        std::fs::write(
            dir.path().join(role.union_file()),
            serde_json::to_vec(&schema).unwrap(),
        )
        .unwrap();
    }
    std::fs::write(
        dir.path().join("GetAccountRateLimitsResponse.json"),
        serde_json::to_vec(&json!({"type":"object","properties":{"rateLimits":{"type":"object"}}}))
            .unwrap(),
    )
    .unwrap();
    let spec = CONTRACT
        .iter()
        .find(|spec| spec.method == "account/rateLimits/read")
        .unwrap();
    let snapshot = extract(dir.path(), std::slice::from_ref(spec)).unwrap();
    assert_eq!(
        snapshot["paths"]["ClientRequest|account/rateLimits/read|result|rateLimits"]["present"],
        true
    );
    assert_eq!(
        snapshot["objects"]["ClientRequest|account/rateLimits/read|params"]["present"],
        true
    );
    assert_eq!(
        snapshot["objects"]["ClientRequest|account/rateLimits/read|params"]["alternatives"],
        1
    );
    assert!(evaluate(std::slice::from_ref(spec), &snapshot)
        .iter()
        .any(|finding| finding.code == FindingCode::RequiredUnwritten
            && finding.subject == "params.capability"));
}

/// The response schema for a params type, by the generator's own naming convention
/// (`<X>Params` -> `<X>Response`) and its own layout (flat, then `v2/`, then `v1/`).
///
/// Derived rather than tabulated: a hand-written method-to-response table would be a third artifact
/// to keep true, and it would go stale silently.
fn response_schema(dir: &Path, params_type: &str) -> Option<(Value, Value)> {
    let name = format!("{}Response.json", params_type.strip_suffix("Params")?);
    for candidate in [
        dir.join(&name),
        dir.join("v2").join(&name),
        dir.join("v1").join(&name),
    ] {
        if candidate.exists() {
            let doc = read_json(&candidate).ok()?;
            let defs = doc.get("definitions").cloned().unwrap_or(json!({}));
            let mut body = doc.clone();
            if let Some(map) = body.as_object_mut() {
                map.remove("definitions");
                map.remove("$schema");
            }
            return Some((body, defs));
        }
    }
    None
}

/// One way a value at some position may satisfy the schema: every `allOf` conjunct and every
/// constraint written beside a combinator already merged in.
#[derive(Clone, Debug, Default)]
struct Alternative {
    /// `None` means the schema asserts no `type` here, which is not the same as asserting none.
    types: Option<BTreeSet<String>>,
    properties: Map<String, Value>,
    required: BTreeSet<String>,
    /// The **bare strings** this alternative accepts: `enum` members and `const`, but only where
    /// nothing says the value is an object. The externally-tagged object variants are deliberately
    /// excluded — telling the two apart is the entire point, and it is what the malformed legacy
    /// `denied` reply turns on.
    strings: BTreeSet<String>,
}

impl Alternative {
    /// Conjunction: what `allOf`, and a combinator's surrounding constraints, mean.
    fn and(&self, other: &Self) -> Self {
        let types = match (&self.types, &other.types) {
            (Some(a), Some(b)) => Some(a.intersection(b).cloned().collect()),
            (Some(a), None) => Some(a.clone()),
            (None, b) => b.clone(),
        };
        let mut properties = self.properties.clone();
        for (key, value) in &other.properties {
            properties
                .entry(key.clone())
                .or_insert_with(|| value.clone());
        }
        let strings = if self.strings.is_empty() {
            other.strings.clone()
        } else if other.strings.is_empty() {
            self.strings.clone()
        } else {
            self.strings.intersection(&other.strings).cloned().collect()
        };
        Self {
            types,
            properties,
            required: self.required.union(&other.required).cloned().collect(),
            strings,
        }
    }
}

/// A schema walk over one `definitions` map.
struct Walk<'a> {
    defs: &'a Value,
    visited: BTreeSet<String>,
    /// Set when the alternative budget was hit. `extract` refuses to emit a snapshot in that case:
    /// a truncated projection would drop constraints and read as agreement.
    truncated: bool,
}

/// The most alternatives one node may expand to. No modelled path is anywhere near it — the widest
/// is `ThreadItem` at 18 — so hitting it means a schema change this walker is not equipped for.
const ALTERNATIVE_BUDGET: usize = 256;

impl<'a> Walk<'a> {
    fn new(defs: &'a Value) -> Self {
        Self {
            defs,
            visited: BTreeSet::new(),
            truncated: false,
        }
    }

    /// Every way a value here could be shaped.
    fn alternatives(&mut self, node: &Value) -> Vec<Alternative> {
        if let Some(reference) = node["$ref"].as_str() {
            let name = reference.rsplit('/').next().unwrap_or_default().to_string();
            if !self.visited.insert(name.clone()) {
                // A recursive definition. Returning "unconstrained" rather than nothing keeps the
                // walk finite; the consequence is that a path *below* the cycle reads as absent,
                // which is a finding rather than a silent pass.
                return vec![Alternative::default()];
            }
            let target = self.defs.get(&name).cloned().unwrap_or(json!({}));
            let out = self.alternatives(&target);
            self.visited.remove(&name);
            return out;
        }

        let mut out = vec![self.own(node)];
        // `allOf` first: a conjunction narrows every alternative that follows.
        if let Some(list) = node["allOf"].as_array().cloned() {
            for member in &list {
                let member_alternatives = self.alternatives(member);
                out = self.cross(&out, &member_alternatives);
            }
        }
        for key in ["oneOf", "anyOf"] {
            if let Some(list) = node[key].as_array().cloned() {
                let mut branches = Vec::new();
                for branch in &list {
                    branches.extend(self.alternatives(branch));
                }
                if !branches.is_empty() {
                    out = self.cross(&out, &branches);
                }
            }
        }
        out
    }

    /// The constraints this node states itself, ignoring its combinators.
    fn own(&self, node: &Value) -> Alternative {
        let types = match &node["type"] {
            Value::String(one) => Some([one.clone()].into_iter().collect()),
            Value::Array(many) => Some(
                many.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect(),
            ),
            _ => None,
        };
        let object_only = types.as_ref().is_some_and(|t: &BTreeSet<String>| {
            !t.contains("string") && !t.iter().any(|one| one == "null")
        });
        let mut strings = BTreeSet::new();
        if !object_only {
            for value in node["enum"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                strings.insert(value.to_string());
            }
            if let Some(constant) = node["const"].as_str() {
                strings.insert(constant.to_string());
            }
        }
        Alternative {
            types,
            properties: node["properties"].as_object().cloned().unwrap_or_default(),
            required: node["required"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
            strings,
        }
    }

    fn cross(&mut self, left: &[Alternative], right: &[Alternative]) -> Vec<Alternative> {
        if left.len().saturating_mul(right.len()) > ALTERNATIVE_BUDGET {
            self.truncated = true;
            return left.to_vec();
        }
        left.iter()
            .flat_map(|a| right.iter().map(move |b| a.and(b)))
            .collect()
    }

    /// Walk a dotted path and describe where it lands.
    fn resolve_path(&mut self, node: &Value, path: &str) -> Value {
        let mut current = self.alternatives(node);
        if !path.is_empty() {
            for segment in path.split('.') {
                let children: Vec<Value> = current
                    .iter()
                    .filter_map(|a| a.properties.get(segment).cloned())
                    .collect();
                if children.is_empty() {
                    return json!({ "present": false });
                }
                let mut next = Vec::new();
                for child in &children {
                    next.extend(self.alternatives(child));
                }
                current = next;
            }
        }

        let mut types = BTreeSet::new();
        let mut strings = BTreeSet::new();
        for alternative in &current {
            if let Some(own) = &alternative.types {
                types.extend(own.iter().cloned());
            }
            strings.extend(alternative.strings.iter().cloned());
        }
        json!({
            "present": true,
            "types": types.into_iter().collect::<Vec<_>>(),
            "stringValues": strings.into_iter().collect::<Vec<_>>(),
        })
    }
}

fn read_json(path: &Path) -> Result<Value, String> {
    // `encoding="utf-8"` in the Python idiom, and the reason is the same: some generated files
    // carry non-ASCII in their descriptions, and a lossy read would corrupt them silently.
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let text = String::from_utf8(bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

// ---------------------------------------------------------------------------------------------
// The gate.
// ---------------------------------------------------------------------------------------------

fn breaking_findings(snapshot: &Value) -> Vec<Finding> {
    evaluate(CONTRACT, snapshot)
        .into_iter()
        .filter(Finding::is_breaking)
        .collect()
}

#[test]
fn the_contract_still_matches_the_recorded_schema() {
    // **This is the CI gate.** No `codex` needed; it re-evaluates CONTRACT against the checked-in
    // projection. It cannot detect the vendor moving — a frozen file never changes — but it does
    // catch the model being edited without evidence, and it catches a fix landing without its
    // KNOWN_DIVERGENCES entry being removed.
    let snapshot = read_json(&snapshot_path()).expect("the checked-in snapshot");
    let found = breaking_findings(&snapshot);
    let excused: BTreeSet<String> = KNOWN_DIVERGENCES.iter().map(|d| d.key()).collect();

    let unexcused: Vec<&Finding> = found
        .iter()
        .filter(|f| !excused.contains(&f.key()))
        .collect();
    assert!(
        unexcused.is_empty(),
        "the codex app-server schema no longer supports what CADRE claims:\n{}",
        unexcused
            .iter()
            .map(|f| format!(
                "  {} [{}] {}: {}",
                f.method,
                f.code.as_str(),
                f.subject,
                f.detail
            ))
            .collect::<Vec<_>>()
            .join("\n")
    );

    // The symmetric half, and the one that stops the list becoming a suppression list: an entry
    // whose defect is gone must be deleted, in the commit that fixes it.
    let present: BTreeSet<String> = found.iter().map(Finding::key).collect();
    let stale: Vec<String> = KNOWN_DIVERGENCES
        .iter()
        .filter(|d| !present.contains(&d.key()))
        .map(|d| d.key())
        .collect();
    assert!(
        stale.is_empty(),
        "KNOWN_DIVERGENCES excuses findings that no longer occur — delete these entries:\n  {}",
        stale.join("\n  ")
    );
}

/// Every namespaced method literal the driver's own source mentions, outside comments and outside
/// its test module.
///
/// A crude scanner, and deliberately so. The dependencies it fences are `params.get("item")` and
/// `method.starts_with("item/")` on untyped `serde_json::Value`, so there is no type a compiler
/// could check; the alternative to reading the source is trusting a human to update two lists in
/// step, which is exactly the failure `CONTRACT` exists to prevent.
///
/// **Stated limit:** it matches `namespace/method` shapes only. The three slash-less methods CADRE
/// speaks — `initialize`, `initialized` and `error` — are indistinguishable from any other short
/// string literal and are covered by being in `CONTRACT` already, not by this scan. Every method
/// codex has added since 0.133 is namespaced, so the shape that matters is the one caught.
fn namespaced_literals_in_the_driver() -> BTreeSet<String> {
    const SOURCES: [(&str, &str); 2] = [
        (
            "normalize.rs",
            include_str!("../src/codex_app_server/normalize.rs"),
        ),
        (
            "adapter.rs",
            include_str!("../src/codex_app_server/adapter.rs"),
        ),
    ];
    let mut found = BTreeSet::new();
    for (_name, source) in SOURCES {
        for line in source.lines() {
            // The crate's own tests invent methods (`some/new/method`) to assert the unknown-method
            // branch, so the scan stops where production code does.
            if line.trim_start().starts_with("#[cfg(test)]") {
                break;
            }
            if line.trim_start().starts_with("//") {
                continue;
            }
            for literal in line.split('"').skip(1).step_by(2) {
                let namespaced = literal.contains('/')
                    && !literal.ends_with('/')
                    && literal
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '/')
                    && literal.starts_with(|c: char| c.is_ascii_lowercase());
                if namespaced {
                    found.insert(literal.to_string());
                }
            }
        }
    }
    found
}

#[test]
fn every_namespaced_method_the_driver_mentions_is_in_the_contract() {
    // The gate's completeness claim, which nothing else makes: a method the adapter starts sending
    // or the normalizer starts handling, without a CONTRACT entry, would be reported as an
    // *additive* `UnmodelledMethod` and the gate would stay green on a dependency nobody checks.
    let declared: BTreeSet<&str> = CONTRACT.iter().map(|s| s.method).collect();
    let missing: Vec<String> = namespaced_literals_in_the_driver()
        .into_iter()
        .filter(|m| !declared.contains(m.as_str()))
        .collect();
    assert!(
        missing.is_empty(),
        "the codex driver speaks methods CONTRACT does not declare, so nothing checks them \
         against the schema:\n  {}",
        missing.join("\n  ")
    );
    // The scanner itself has to be known to work, or an empty result would pass this vacuously.
    let found = namespaced_literals_in_the_driver();
    assert!(
        found.contains("item/completed"),
        "the scanner found nothing useful: {found:?}"
    );
    assert!(
        found.len() >= 8,
        "the scanner found only {}: {found:?}",
        found.len()
    );
}

#[test]
fn the_snapshot_and_the_contract_name_the_same_build() {
    // A snapshot regenerated without bumping RECORDED_AGAINST would make an old measurement look
    // current, which `wire.rs` calls worse than no measurement at all.
    let snapshot = read_json(&snapshot_path()).expect("the checked-in snapshot");
    assert_eq!(snapshot["recordedAgainst"], json!(RECORDED_AGAINST));
}

#[test]
fn an_unmodelled_method_is_additive_and_a_missing_one_is_not() {
    // The distinction the gate lives on, over a snapshot small enough to read. Codex ships 176
    // methods to CADRE's 18: if the first case were fatal the gate would be red the day it was
    // written, and if the second were not it would be a no-op.
    let contract = &CONTRACT[..1]; // `initialize`, a ClientRequest.
    let mut snapshot = json!({
        "unionMethods": { "ClientRequest": ["initialize", "thread/fork", "apps/list"] },
        "objects": {
            "ClientRequest|initialize|params":
                { "present": true, "alternatives": 1, "required": ["clientInfo"] },
        },
        "paths": {
            "ClientRequest|initialize|params|clientInfo": { "present": true, "types": ["object"], "stringValues": [] },
            "ClientRequest|initialize|params|clientInfo.name": { "present": true, "types": ["string"], "stringValues": [] },
            "ClientRequest|initialize|params|clientInfo.version": { "present": true, "types": ["string"], "stringValues": [] },
            "ClientRequest|initialize|params|capabilities": { "present": true, "types": ["object"], "stringValues": [] },
        },
    });
    let findings = evaluate(contract, &snapshot);
    assert_eq!(
        findings.iter().filter(|f| f.is_breaking()).count(),
        0,
        "{findings:#?}"
    );
    assert_eq!(
        findings
            .iter()
            .filter(|f| f.code == FindingCode::UnmodelledMethod)
            .count(),
        2,
        "the two methods CADRE does not model must be counted, not ignored"
    );

    snapshot["unionMethods"]["ClientRequest"] = json!(["thread/fork"]);
    let gone = evaluate(contract, &snapshot);
    assert!(gone
        .iter()
        .any(|f| f.code == FindingCode::MethodAbsent && f.is_breaking()));
}

#[test]
fn a_method_that_changed_direction_is_told_apart_from_one_that_vanished() {
    // Not pedantry: a ServerNotification that became a ServerRequest goes unanswered forever, and
    // "absent" would send the reader looking for a deleted method.
    let contract = &CONTRACT[..1];
    let snapshot = json!({
        "unionMethods": { "ClientRequest": [], "ServerRequest": ["initialize"] },
        "objects": {}, "paths": {},
    });
    let findings = evaluate(contract, &snapshot);
    let moved = findings
        .iter()
        .find(|f| f.code == FindingCode::RoleMismatch)
        .expect("a mismatch");
    assert_eq!(moved.subject, "ServerRequest");
}

/// A one-method contract, so the evaluator's own rules can be tested without pinning a test to
/// whatever `CONTRACT` happens to claim today.
///
/// These two used to borrow the real `execCommandApproval` and `item/permissions/requestApproval`
/// specs, which read well until #221 fixed both defects and the tests failed for describing a
/// world that no longer existed. The rules being checked here are properties of the *evaluator*;
/// binding them to live declarations made a legitimate contract change look like a regression.
fn synthetic(method: &'static str, role: Role, claims: &'static [Claim]) -> MethodSpec {
    MethodSpec {
        method,
        role,
        provenance: Provenance::Recorded,
        claims,
        note: "test fixture",
    }
}

#[test]
fn a_bare_string_reply_the_schema_only_accepts_as_an_object_is_rejected() {
    // The shape of the original §1 defect, in miniature: `approved` is a bare string at 0.147 and
    // `denied` is an object requiring `rejection`. A gate that read the enum names without their
    // types would call this pair fine — which is exactly how the defect shipped.
    const CLAIMS: &[Claim] = &[Claim {
        at: At::Result,
        path: "decision",
        use_: Use::Writes,
        shape: Shape::Text,
        literals: &["approved", "denied"],
        site: "a driver that had not been corrected",
    }];
    let spec = synthetic("execCommandApproval", Role::ServerRequest, CLAIMS);
    let snapshot = json!({
        "unionMethods": { "ServerRequest": ["execCommandApproval"] },
        "objects": {
            "ServerRequest|execCommandApproval|result":
                { "present": true, "alternatives": 1, "required": ["decision"] },
        },
        "paths": {
            "ServerRequest|execCommandApproval|result|decision": {
                "present": true, "types": ["string", "object"],
                "stringValues": ["abort", "approved", "approved_for_session", "timed_out"],
            },
        },
    });
    let findings = evaluate(std::slice::from_ref(&spec), &snapshot);
    let rejected: Vec<&Finding> = findings
        .iter()
        .filter(|f| f.code == FindingCode::ValueRejected)
        .collect();
    assert_eq!(rejected.len(), 1, "{findings:#?}");
    assert_eq!(rejected[0].subject, "result.decision=denied");
}

#[test]
fn a_required_field_of_an_object_we_author_and_never_write_is_a_finding() {
    // The shape of the other §1 defect: `PermissionsRequestApprovalResponse` requires
    // `permissions`, and the pre-#221 driver wrote only a `decision` the schema does not define.
    // No per-claim check can catch a *missing* field, so this is the check that exists for it.
    const CLAIMS: &[Claim] = &[Claim {
        at: At::Result,
        path: "decision",
        use_: Use::Writes,
        shape: Shape::Text,
        literals: &["accept"],
        site: "a driver that dispatched on the `item/` prefix",
    }];
    let spec = synthetic(
        "item/permissions/requestApproval",
        Role::ServerRequest,
        CLAIMS,
    );
    let snapshot = json!({
        "unionMethods": { "ServerRequest": ["item/permissions/requestApproval"] },
        "objects": {
            "ServerRequest|item/permissions/requestApproval|result":
                { "present": true, "alternatives": 1, "required": ["permissions"] },
        },
        "paths": {
            "ServerRequest|item/permissions/requestApproval|result|decision": { "present": false },
        },
    });
    let findings = evaluate(std::slice::from_ref(&spec), &snapshot);
    assert!(findings
        .iter()
        .any(|f| f.code == FindingCode::RequiredUnwritten && f.subject == "result.permissions"));
    assert!(findings
        .iter()
        .any(|f| f.code == FindingCode::PathAbsent && f.subject == "result.decision"));
}

#[test]
fn a_retyped_field_is_a_finding_and_a_nullable_one_is_not() {
    // `exitCode` decides `isError`. A retype from integer would mark every command successful —
    // silently, because `as_i64` on an object is just `None`. The nullable half matters as much:
    // `["integer","null"]` is how this schema spells an optional integer, and firing on it would
    // make the gate noise.
    let spec = &synthetic(
        "item/completed",
        Role::ServerNotification,
        &[Claim {
            at: At::Params,
            path: "item.exitCode",
            use_: Use::Reads,
            shape: Shape::Integer,
            literals: &[],
            site: "test fixture",
        }],
    );
    let base = |exit: Value| {
        json!({
            "unionMethods": { "ServerNotification": ["item/completed"] },
            "objects": {},
            "paths": {
                "ServerNotification|item/completed|params|item.type": { "present": true, "types": ["string"], "stringValues": [] },
                "ServerNotification|item/completed|params|item.text": { "present": true, "types": ["string"], "stringValues": [] },
                "ServerNotification|item/completed|params|item.id": { "present": true, "types": ["string"], "stringValues": [] },
                "ServerNotification|item/completed|params|item.aggregatedOutput": { "present": true, "types": ["string", "null"], "stringValues": [] },
                "ServerNotification|item/completed|params|item.exitCode": exit,
            },
        })
    };
    let nullable =
        base(json!({ "present": true, "types": ["integer", "null"], "stringValues": [] }));
    assert!(
        evaluate(std::slice::from_ref(spec), &nullable)
            .iter()
            .all(|f| !f.is_breaking()),
        "{:#?}",
        evaluate(std::slice::from_ref(spec), &nullable)
    );
    let retyped = base(json!({ "present": true, "types": ["object"], "stringValues": [] }));
    let findings = evaluate(std::slice::from_ref(spec), &retyped);
    assert!(findings
        .iter()
        .any(|f| f.code == FindingCode::TypeMismatch && f.subject == "params.item.exitCode"));
}

#[test]
fn all_of_is_a_conjunction_and_one_of_is_an_alternative() {
    // The schema has 263 `allOf` occurrences, so this is reachable rather than hypothetical.
    // Treating `allOf` as a branch would *intersect* its members' requirements — the exact
    // inversion of what it means — and a newly required field in one conjunct would vanish.
    let defs = json!({});
    let mut walk = Walk::new(&defs);
    let conjunction = json!({
        "allOf": [
            { "type": "object", "properties": { "a": { "type": "string" } }, "required": ["a"] },
            { "type": "object", "properties": { "b": { "type": "string" } }, "required": ["b"] },
        ],
    });
    let alternatives = walk.alternatives(&conjunction);
    assert_eq!(alternatives.len(), 1, "a conjunction is one shape, not two");
    assert_eq!(
        alternatives[0].required.iter().cloned().collect::<Vec<_>>(),
        vec!["a".to_string(), "b".to_string()],
        "both conjuncts' requirements must survive"
    );
    assert_eq!(walk.resolve_path(&conjunction, "b")["present"], json!(true));

    let union = json!({
        "oneOf": [
            { "type": "object", "properties": { "a": { "type": "string" } }, "required": ["a"] },
            { "type": "object", "properties": { "b": { "type": "string" } }, "required": ["b"] },
        ],
    });
    assert_eq!(walk.alternatives(&union).len(), 2, "a union is two shapes");
}

#[test]
fn a_constraint_written_beside_a_combinator_is_not_dropped() {
    // schemars emits `{"allOf": [{"$ref": …}], "default": …}` and, elsewhere, a `required` beside a
    // `oneOf`. A walker that returns only the branches loses the parent's own rules silently.
    let defs = json!({});
    let mut walk = Walk::new(&defs);
    let node = json!({
        "type": "object",
        "required": ["always"],
        "properties": { "always": { "type": "string" } },
        "oneOf": [
            { "properties": { "x": { "type": "string" } } },
            { "properties": { "y": { "type": "string" } } },
        ],
    });
    for alternative in walk.alternatives(&node) {
        assert!(alternative.required.contains("always"), "{alternative:?}");
        assert!(
            alternative.properties.contains_key("always"),
            "{alternative:?}"
        );
    }
    assert_eq!(walk.resolve_path(&node, "always")["present"], json!(true));
}

#[test]
fn a_const_names_a_bare_string_and_an_object_variant_does_not() {
    // The generated schema uses `const` in six places. Reading only `enum` would report a
    // `const`-declared reply value as rejected, which is noise; reading `enum` under an object
    // variant would report the malformed `denied` as fine, which is the defect this gate exists for.
    let defs = json!({});
    let mut walk = Walk::new(&defs);
    let decision = json!({
        "oneOf": [
            { "type": "string", "const": "approved" },
            { "type": "string", "enum": ["timed_out"] },
            // How this generator spells the `denied` variant: an object, no `enum` at all.
            { "type": "object", "required": ["denied"], "properties": { "denied": {} } },
            // How a *different* generator could spell one. `denied` above would pass a walker that
            // simply never looked at object variants, so the guard is exercised by a case that
            // needs it rather than by one that does not.
            { "type": "object", "enum": ["cancel"] },
        ],
    });
    let landed = walk.resolve_path(&decision, "");
    let accepted: Vec<&str> = landed["stringValues"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(accepted, vec!["approved", "timed_out"]);
}

#[test]
fn a_widened_read_is_breaking_and_a_widened_write_is_not() {
    // Asymmetric on purpose. A field we read that becomes `string | object` breaks us — `as_str()`
    // on the object yields `None` and the value is dropped with no error — while a field we write
    // that becomes `string | object` still accepts the string we send.
    let read_spec = &synthetic(
        "item/completed",
        Role::ServerNotification,
        &[Claim {
            at: At::Params,
            path: "item.text",
            use_: Use::Reads,
            shape: Shape::Text,
            literals: &[],
            site: "test fixture",
        }],
    );
    let widened = json!({ "present": true, "types": ["string", "object"], "stringValues": [] });
    let mut paths = Map::new();
    for path in [
        "item.type",
        "item.text",
        "item.id",
        "item.aggregatedOutput",
        "item.exitCode",
    ] {
        paths.insert(
            format!("ServerNotification|item/completed|params|{path}"),
            json!({ "present": true, "types": ["string"], "stringValues": [] }),
        );
    }
    paths.insert(
        "ServerNotification|item/completed|params|item.text".into(),
        widened.clone(),
    );
    let snapshot = json!({
        "unionMethods": { "ServerNotification": ["item/completed"] },
        "objects": {},
        "paths": paths,
    });
    let findings = evaluate(std::slice::from_ref(read_spec), &snapshot);
    assert!(
        findings
            .iter()
            .any(|f| f.code == FindingCode::TypeMismatch && f.subject == "params.item.text"),
        "a widened read must be breaking: {findings:#?}"
    );

    let write_spec = &synthetic(
        "turn/start",
        Role::ClientRequest,
        &[
            Claim {
                at: At::Params,
                path: "threadId",
                use_: Use::Writes,
                shape: Shape::Text,
                literals: &[],
                site: "test fixture",
            },
            Claim {
                at: At::Params,
                path: "input",
                use_: Use::Writes,
                shape: Shape::Array,
                literals: &[],
                site: "test fixture",
            },
        ],
    );
    let snapshot = json!({
        "unionMethods": { "ClientRequest": ["turn/start"] },
        "objects": {
            "ClientRequest|turn/start|params":
                { "present": true, "alternatives": 1, "required": ["input", "threadId"] },
        },
        "paths": {
            "ClientRequest|turn/start|params|threadId": widened,
            "ClientRequest|turn/start|params|input": { "present": true, "types": ["array", "null"], "stringValues": [] },
        },
    });
    assert!(
        evaluate(std::slice::from_ref(write_spec), &snapshot)
            .iter()
            .all(|f| !f.is_breaking()),
        "a widened write still accepts what we send: {:#?}",
        evaluate(std::slice::from_ref(write_spec), &snapshot)
    );
}

#[test]
fn an_authored_object_that_became_a_union_is_reported_rather_than_guessed_at() {
    // If the alternatives require `{x}` or `{y}`, the intersection is empty and every payload looks
    // complete — a false green. No authored object is a union at the recorded build; this exists so
    // that a vendor making one is loud instead of silently unchecked.
    let spec = CONTRACT
        .iter()
        .find(|s| s.method == "execCommandApproval")
        .expect("in CONTRACT");
    let snapshot = json!({
        "unionMethods": { "ServerRequest": ["execCommandApproval"] },
        "objects": {
            "ServerRequest|execCommandApproval|result":
                { "present": true, "alternatives": 2, "required": [] },
        },
        "paths": {
            "ServerRequest|execCommandApproval|result|decision": {
                "present": true, "types": ["string"],
                "stringValues": ["approved", "denied"],
            },
        },
    });
    let findings = evaluate(std::slice::from_ref(spec), &snapshot);
    let unverifiable = findings
        .iter()
        .find(|f| f.code == FindingCode::Unverifiable)
        .expect("{findings:#?}");
    assert!(unverifiable.is_breaking());
    assert_eq!(unverifiable.subject, "result");
}

#[test]
fn a_claim_the_snapshot_has_no_evidence_for_is_stale_rather_than_absent() {
    // The projection's one consequence, made loud. "The vendor disagrees" and "we never looked" are
    // different problems with different fixes, and a projection that conflated them would let a new
    // claim pass unexamined.
    let spec = CONTRACT
        .iter()
        .find(|s| s.method == "item/completed")
        .expect("in CONTRACT");
    let snapshot = json!({
        "unionMethods": { "ServerNotification": ["item/completed"] },
        "objects": {}, "paths": {},
    });
    let findings = evaluate(std::slice::from_ref(spec), &snapshot);
    assert!(
        findings
            .iter()
            .all(|f| f.code == FindingCode::SnapshotStale),
        "{findings:#?}"
    );
    assert!(findings
        .iter()
        .any(|f| f.detail.contains("generate-json-schema")));
}

// ---------------------------------------------------------------------------------------------
// The live half: the only thing here that can notice the vendor moving.
// ---------------------------------------------------------------------------------------------

#[test]
#[ignore = "runs `codex app-server generate-json-schema`; needs a codex install"]
fn the_installed_codex_still_matches_the_snapshot() {
    let executable = std::env::var("CADRE_CODEX_PATH").unwrap_or_else(|_| "codex".to_string());
    let out = tempfile::tempdir().expect("a temp dir");
    let status = cadre_process::command(&executable)
        .args(["app-server", "generate-json-schema", "--out"])
        .arg(out.path())
        .status()
        .unwrap_or_else(|e| panic!("could not run `{executable} app-server …`: {e}"));
    assert!(
        status.success(),
        "`{executable} app-server generate-json-schema` failed: {status}"
    );

    let fresh = extract(out.path(), CONTRACT).expect("the generated schema to be extractable");

    if std::env::var("CADRE_CODEX_SCHEMA_BLESS").is_ok_and(|v| v == "1") {
        let path = snapshot_path();
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("the fixture directory");
        let mut text = serde_json::to_string_pretty(&fresh).expect("serialisable");
        text.push('\n');
        std::fs::write(&path, text).expect("to write the snapshot");
        eprintln!("blessed {}", path.display());
        return;
    }

    // Evaluated against the *live* extract, not the snapshot: this is the assertion the CI gate
    // structurally cannot make.
    let excused: BTreeSet<String> = KNOWN_DIVERGENCES.iter().map(|d| d.key()).collect();
    let unexcused: Vec<String> = breaking_findings(&fresh)
        .iter()
        .filter(|f| !excused.contains(&f.key()))
        .map(|f| {
            format!(
                "  {} [{}] {}: {}",
                f.method,
                f.code.as_str(),
                f.subject,
                f.detail
            )
        })
        .collect();
    assert!(
        unexcused.is_empty(),
        "the installed codex has drifted from CONTRACT:\n{}",
        unexcused.join("\n")
    );

    let recorded = read_json(&snapshot_path()).expect("the checked-in snapshot");
    assert_eq!(
        fresh, recorded,
        "the installed codex's schema differs from the snapshot — re-run with \
         CADRE_CODEX_SCHEMA_BLESS=1 and bump contract::RECORDED_AGAINST"
    );
}
