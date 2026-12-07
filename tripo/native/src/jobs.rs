use super::{
    auth::Account,
    client::{definite, escaped, identifier, Download, MODEL},
    fail,
    journal::{Job, Journal},
    Result,
};
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) struct Jobs {
    pub journal: Journal,
    pub download: Arc<dyn Download>,
    pub running: tokio::sync::Mutex<()>,
}
impl Jobs {
    async fn operation(
        &self,
        auth: &super::auth::Auth,
        account: &Account,
        job: &Job,
        check: &impl Fn() -> Result<()>,
    ) -> Result<(&'static str, Value)> {
        let spec = &job.spec;
        let visibility = if spec.public { "public" } else { "private" };
        match spec.tool.as_str() {
            "text-model" => Ok((
                "/operation/text_to_model",
                json!({"model_version":MODEL,"texture":true,"visibility":visibility,"face_limit":spec.faces,"prompt":spec.prompt}),
            )),
            "image-model" | "multiview-model" => {
                let mut images = Vec::with_capacity(spec.pictures.len());
                for picture in &spec.pictures {
                    let root = std::path::Path::new(&job.scope.root);
                    let path = root.join(&picture.path);
                    let canonical = std::fs::canonicalize(&path).map_err(|_| {
                        fail(
                            "TRIPO_IMAGE",
                            "A reviewed Tripo picture is no longer readable.",
                        )
                    })?;
                    if !canonical.starts_with(root) || !canonical.is_file() {
                        return Err(fail(
                            "TRIPO_IMAGE",
                            "A reviewed Tripo picture left the workspace.",
                        ));
                    }
                    let bytes = std::fs::read(&canonical).map_err(|_| {
                        fail(
                            "TRIPO_IMAGE",
                            "A reviewed Tripo picture is no longer readable.",
                        )
                    })?;
                    if bytes.len() as u64 != picture.bytes
                        || super::digest(&bytes) != picture.sha256
                    {
                        return Err(fail(
                            "TRIPO_SOURCE_CHANGED",
                            "A reviewed Tripo picture changed. Review the operation again.",
                        ));
                    }
                    check()?;
                    images.push(
                        auth.client
                            .picture(&account.jwt, bytes, &picture.format)
                            .await?,
                    );
                    check()?;
                }
                let path = if spec.tool == "image-model" {
                    "/operation/image_to_model"
                } else {
                    "/operation/multiview_to_model"
                };
                let mut body = json!({"model_version":MODEL,"texture":true,"visibility":visibility,"face_limit":spec.faces,"image":if spec.tool == "image-model" { images.first().cloned().unwrap_or(Value::Null) } else { Value::Array(images) }});
                if spec.tool == "image-model" && !spec.prompt.is_empty() {
                    body["prompt"] = json!(spec.prompt);
                }
                Ok((path, body))
            }
            "rig" => {
                let project = spec.source_project.as_deref().ok_or_else(invalid)?;
                if !self
                    .journal
                    .list(&job.scope, &account.id)?
                    .iter()
                    .any(|item| item.project.as_deref() == Some(project))
                {
                    return Err(fail("TRIPO_SOURCE", "The selected project was not produced by this Tripo plugin on this workspace."));
                }
                if !auth
                    .client
                    .newest(&account.jwt)
                    .await?
                    .iter()
                    .any(|item| item["project"].as_str() == Some(project))
                {
                    return Err(fail(
                        "TRIPO_SOURCE",
                        "The selected project is not retained on the connected Tripo account.",
                    ));
                }
                let checked = auth
                    .client
                    .api(
                        &account.jwt,
                        "POST",
                        "/operation/pre_rig_check",
                        Some(json!({"project_id":project,"model_version":"v2.5-20260210"})),
                    )
                    .await?;
                check()?;
                if checked["riggable"] != true {
                    return Err(fail(
                        "TRIPO_NOT_RIGGABLE",
                        "Tripo's free rig check refused this model; no paid rig was sent.",
                    ));
                }
                let rig = spec
                    .rig
                    .as_deref()
                    .or_else(|| checked["rig_type"].as_str())
                    .unwrap_or("biped");
                if !super::valid_rig(rig) {
                    return Err(fail(
                        "TRIPO_RESPONSE",
                        "Tripo returned an unsupported rig type; no paid rig was sent.",
                    ));
                }
                Ok((
                    "/operation/rigging_model",
                    json!({"project_id":project,"model_version":if rig == "biped" {"v3.0-20260909"} else {"v2.5-20260210"},"rig_type":rig}),
                ))
            }
            "animate" => {
                let project = spec.source_project.as_deref().ok_or_else(invalid)?;
                let rig = spec.rig.as_deref().ok_or_else(invalid)?;
                if spec.animations.is_empty()
                    || !spec
                        .animations
                        .iter()
                        .all(|animation| super::valid_animation(animation, rig))
                {
                    return Err(fail(
                        "INVALID_PARAMS",
                        "The retained Tripo animation selection is invalid.",
                    ));
                }
                if !self
                    .journal
                    .list(&job.scope, &account.id)?
                    .iter()
                    .any(|item| item.project.as_deref() == Some(project))
                {
                    return Err(fail("TRIPO_SOURCE", "The selected project was not produced by this Tripo plugin on this workspace."));
                }
                if !auth
                    .client
                    .newest(&account.jwt)
                    .await?
                    .iter()
                    .any(|item| item["project"].as_str() == Some(project))
                {
                    return Err(fail(
                        "TRIPO_SOURCE",
                        "The selected project is not retained on the connected Tripo account.",
                    ));
                }
                Ok((
                    "/operation/retarget_model",
                    json!({"project_id":project,"model_version":"v2.5-20260210","rig_type":rig,"animations":spec.animations}),
                ))
            }
            "simplify" | "retexture" => {
                let project = spec.source_project.as_deref().ok_or_else(invalid)?;
                if !self
                    .journal
                    .list(&job.scope, &account.id)?
                    .iter()
                    .any(|item| item.project.as_deref() == Some(project))
                {
                    return Err(fail(
                        "TRIPO_SOURCE",
                        "The selected project was not produced by this Tripo plugin on this workspace.",
                    ));
                }
                if !auth
                    .client
                    .newest(&account.jwt)
                    .await?
                    .iter()
                    .any(|item| item["project"].as_str() == Some(project))
                {
                    return Err(fail(
                        "TRIPO_SOURCE",
                        "The selected project is not retained on the connected Tripo account.",
                    ));
                }
                check()?;
                if spec.tool == "simplify" {
                    Ok((
                        "/operation/remesh",
                        json!({"project_id":project,"model_version":MODEL,"quad":false,"bake":true,"face_limit":spec.faces,"part_name_list":[]}),
                    ))
                } else {
                    Ok((
                        "/operation/texture_model",
                        json!({"project_id":project,"model_version":MODEL,"texture_quality":"standard","texture_alignment":"standard"}),
                    ))
                }
            }
            _ => Err(fail("INVALID_PARAMS", "Unknown Tripo operation.")),
        }
    }
    pub async fn submit(
        &self,
        auth: &super::auth::Auth,
        account: &Account,
        mut job: Job,
        check: impl Fn() -> Result<()>,
    ) -> Result<Value> {
        let _lock = self.running.lock().await;
        let _operation = self.journal.operation()?;
        let stored = self.journal.get(&job.scope, &job.account, &job.id)?;
        if stored.status != "approved" {
            return Ok(stored.view());
        }
        // A failed history read is safe: retain no candidates, never guess at ownership later.
        let history = auth.client.newest(&account.jwt).await.unwrap_or_default();
        // Waiting on the local queue or history must not preserve stale membership/credits.
        let fresh = auth.account().await?;
        if fresh.id != account.id || fresh.revision != account.revision {
            return Err(fail(
                "TRIPO_ACCOUNT_CHANGED",
                "The reviewed account changed before sending.",
            ));
        }
        admit(&fresh, &job.spec)?;
        let account = &fresh;
        auth.current(account.epoch)?;
        check()?;
        job.spec.public &= account.public(job.spec.keep_private);
        job.before = history
            .iter()
            .filter_map(|v| v["operator"].as_str().map(str::to_owned))
            .collect();
        // Prepare and upload source assets before the durable paid-send intent. Provider uploads
        // and the free rig check are retryable/non-billing; only the operation POST below enters
        // the ambiguous-charge state.
        let (operation_path, operation_body) = self.operation(auth, account, &job, &check).await?;
        let current = auth.account().await?;
        if current.id != account.id || current.revision != account.revision {
            return Err(fail(
                "TRIPO_ACCOUNT_CHANGED",
                "The reviewed account changed before sending.",
            ));
        }
        job.status = "sending".into();
        job.sent_at = super::now();
        job.uncertain_charge = true;
        // No await or cancellable operation separates the last authority check from durable intent.
        self.journal.update(&job)?;
        auth.current(account.epoch)?;
        check()?;
        let result = auth
            .client
            .api(&current.jwt, "POST", operation_path, Some(operation_body))
            .await;
        // Record provider identities even if the owner disconnects after send; replies/cache access
        // remain fenced by the router, and a paid result must never disappear with its UI.
        match result {
            Ok(value) => {
                if let Some(operator) = identifier(&value["operator_id"]) {
                    job.operator = Some(operator.into());
                    job.project = identifier(&value["project_id"])
                        .map(str::to_owned)
                        .or_else(|| job.spec.source_project.clone());
                    if job.project.is_some() {
                        job.status = "working".into();
                        job.uncertain_charge = false;
                    } else {
                        job.status = "uncertain".into();
                        job.error = Some(
                            "Tripo returned no usable project identity. Do not generate again."
                                .into(),
                        );
                    }
                } else {
                    job.status = "uncertain".into();
                    job.error = Some(
                        "Tripo returned no usable task identity. Do not generate again.".into(),
                    );
                }
            }
            Err(error) => {
                if definite(&error) {
                    job.status = "failed".into();
                    job.uncertain_charge = false;
                } else {
                    job.status = "uncertain".into();
                }
                job.error = Some(error.message);
            }
        }
        if job.status == "working" && job.project.is_none() {
            job.project = job.spec.source_project.clone();
        }
        self.journal.update(&job)?;
        auth.current(account.epoch)?;
        check()?;
        Ok(job.view())
    }
    pub async fn refresh(
        &self,
        auth: &super::auth::Auth,
        account: &Account,
        mut job: Job,
        original: bool,
        check: impl Fn() -> Result<()>,
    ) -> Result<Value> {
        let _lock = self.running.lock().await;
        let _operation = self.journal.operation()?;
        job = self.journal.get(&job.scope, &job.account, &job.id)?;
        auth.current(account.epoch)?;
        check()?;
        if job.status == "sending" {
            job.status = "uncertain".into();
            job.uncertain_charge = true;
            self.journal.update(&job)?;
        }
        if matches!(
            job.status.as_str(),
            "completed" | "approved" | "failed" | "uncertain"
        ) {
            return Ok(job.view());
        }
        if job.status == "working" {
            let operator = job.operator.as_deref().ok_or_else(invalid)?;
            let value = auth
                .client
                .api(
                    &account.jwt,
                    "GET",
                    &format!("/progress/{}", escaped(operator)),
                    None,
                )
                .await?;
            auth.current(account.epoch)?;
            check()?;
            job.progress = value["progress"]
                .as_f64()
                .filter(|n| n.is_finite())
                .map(|n| n.clamp(0., 100.) as u64)
                .unwrap_or(0);
            match value["status"].as_str() {
                Some("success") => {
                    job.status = "export_ready".into();
                    job.progress = 100;
                }
                Some("failed" | "expired" | "banned" | "cancelled") => {
                    job.status = "failed".into();
                    job.error = Some("Tripo ended this model task without a usable output.".into());
                }
                _ => (),
            }
            self.journal.update(&job)?;
            if job.status != "export_ready" {
                return Ok(job.view());
            }
        }
        let mut url = None;
        if original
            && matches!(
                job.status.as_str(),
                "export_ready" | "exporting" | "export_uncertain" | "retrieving"
            )
        {
            // This request is download-only. It never replays an ambiguous export.
            job.original = true;
            job.status = "retrieving".into();
            self.journal.update(&job)?;
        }
        if job.status == "export_ready" && !job.export_attempted {
            auth.current(account.epoch)?;
            check()?;
            job.export_attempted = true;
            job.uncertain_export_charge = true;
            job.status = "exporting".into();
            self.journal.update(&job)?;
            let result=auth.client.api(&account.jwt,"POST","/operation/export",Some(json!({"model_version":MODEL,"project_id":job.project,"format":"GLB","name":"result.glb"}))).await;
            match result {
                Ok(value)
                    if value["cache_hit"] == true && value["model_url"].as_str().is_some() =>
                {
                    url = value["model_url"].as_str().map(str::to_owned);
                    job.uncertain_export_charge = false;
                    job.status = "retrieving".into();
                }
                Ok(value) => {
                    if let Some(operator) = identifier(&value["operator_id"]) {
                        job.export_operator = Some(operator.into());
                        job.uncertain_export_charge = false;
                    } else {
                        job.status = "export_uncertain".into();
                        job.error=Some("Export result was unreadable. Retrieve the original model without repeating export.".into());
                    }
                }
                Err(error) if error.code == "TRIPO_MEMBERSHIP" => {
                    job.uncertain_export_charge = false;
                    job.original = true;
                    job.status = "retrieving".into();
                }
                Err(error) => {
                    job.uncertain_export_charge = !definite(&error);
                    job.status = "export_uncertain".into();
                    job.error = Some(error.message);
                }
            }
            self.journal.update(&job)?;
            auth.current(account.epoch)?;
            check()?;
        }
        if job.status == "exporting" {
            if let Some(operator) = &job.export_operator {
                let value = auth
                    .client
                    .api(
                        &account.jwt,
                        "GET",
                        &format!("/progress/{}", escaped(operator)),
                        None,
                    )
                    .await?;
                auth.current(account.epoch)?;
                check()?;
                match value["status"].as_str() {
                    Some("success") => job.status = "retrieving".into(),
                    Some("failed" | "expired" | "banned" | "cancelled") => {
                        job.status = "export_uncertain".into();
                        job.error = Some(
                            "Tripo export ended. The original model remains retrievable.".into(),
                        );
                    }
                    _ => (),
                }
            } else {
                job.status = "export_uncertain".into();
                job.error=Some("Export was interrupted after its intent was saved. Retrieve the original model without repeating export.".into());
            }
            self.journal.update(&job)?;
        }
        if job.status == "retrieving" {
            if url.is_none() && !job.original && job.export_operator.is_none() {
                job.status = "export_uncertain".into();
                job.error=Some("The cache-hit export download was interrupted without an export task identity. Explicitly choose the original model; Cadre will not silently substitute it or repeat export.".into());
                self.journal.update(&job)?;
                return Ok(job.view());
            }
            if url.is_none() {
                let operator = if job.original {
                    job.operator.as_deref()
                } else {
                    job.export_operator.as_deref().or(job.operator.as_deref())
                }
                .ok_or_else(invalid)?;
                let value = auth
                    .client
                    .api(
                        &account.jwt,
                        "POST",
                        "/operation/download_with_name",
                        Some(json!({"operator_id":operator,"file_name":"result.glb"})),
                    )
                    .await?;
                url = value["model_url"].as_str().map(str::to_owned);
            }
            auth.current(account.epoch)?;
            check()?;
            let url = url.ok_or_else(invalid)?;
            // Download enforces its fixed CDN policy at every redirect, never taking a frame URL.
            let bytes = self.download.model(&url).await?;
            auth.current(account.epoch)?;
            check()?;
            glb(&bytes)?;
            self.journal.cache(&job, &bytes)?;
            job.result_bytes = Some(bytes.len() as u64);
            job.sha256 = Some(super::digest(&bytes));
            job.status = "completed".into();
            job.error = None;
            self.journal.update(&job)?;
        }
        Ok(job.view())
    }
}
fn invalid() -> super::Error {
    fail("TRIPO_RESPONSE", "Tripo did not return a usable model identity. Its original generation receipt is retained.")
}
pub(super) fn glb(bytes: &[u8]) -> Result<()> {
    let invalid = || {
        fail("TRIPO_MODEL_INVALID", "Tripo returned an incomplete model or external sidecars. The original task is retained for retrieval in Tripo Studio.")
    };
    let word = |i: usize| {
        bytes
            .get(i..i + 4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    };
    if word(0) != Some(0x46546c67)
        || word(4) != Some(2)
        || word(8) != Some(bytes.len() as u32)
        || word(16) != Some(0x4e4f534a)
    {
        return Err(invalid());
    }
    let length = word(12).filter(|v| *v % 4 == 0).ok_or_else(invalid)? as usize;
    let json = bytes.get(20..20 + length).ok_or_else(invalid)?;
    let doc: Value = serde_json::from_slice(json).map_err(|_| invalid())?;
    if doc["asset"]["version"] != "2.0" || !doc.is_object() {
        return Err(invalid());
    }
    // Keep the download self-contained, including URIs nested in extension payloads.
    fn external(value: &Value) -> bool {
        match value {
            Value::Object(fields) => fields.iter().any(|(key, value)| {
                let key = key.to_ascii_lowercase();
                ((key.ends_with("uri") || key.ends_with("url")) && !value.is_null())
                    || external(value)
            }),
            Value::Array(items) => items.iter().any(external),
            _ => false,
        }
    }
    if external(&doc) {
        return Err(invalid());
    }
    let at = 20 + length;
    if at < bytes.len() {
        if word(at + 4) != Some(0x004e4942)
            || word(at).is_none_or(|size| size % 4 != 0 || at + 8 + size as usize != bytes.len())
        {
            return Err(invalid());
        }
        if doc["buffers"].as_array().is_none_or(|v| {
            v.len() != 1
                || v[0]["byteLength"].as_u64().is_none_or(|n| {
                    n > word(at).unwrap() as u64 || n.saturating_add(3) < word(at).unwrap() as u64
                })
        }) {
            return Err(invalid());
        }
    } else if doc["buffers"].as_array().is_some_and(|v| !v.is_empty()) {
        return Err(invalid());
    }
    Ok(())
}

/// An explicit private review cannot become a public Basic-plan request, even when the API
/// might ignore visibility=private. Known zero balance is never a fresh admission.
pub(super) fn admit(account: &Account, spec: &super::journal::Spec) -> Result<()> {
    if account.credits == Some(0) {
        return Err(fail(
            "TRIPO_CREDITS",
            "The account currently has no Tripo credits. Nothing was sent.",
        ));
    }
    if !spec.public && account.public(spec.keep_private) {
        return Err(fail("TRIPO_PRIVACY_CHANGED","This account now requires public output. Cancel the unsent approval and review its public visibility again."));
    }
    Ok(())
}
