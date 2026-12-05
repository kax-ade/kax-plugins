//! A reference belongs to one frozen operation, not to the editable project.
use super::*;
use workflow::phase;

const PATH: &str = "promo/screenshot.png";
pub(super) const SOURCE_CONFLICT: &str = "云端有新修改。请先取消本轮任务，再拉取更新并重新上传。";

// These errors occur AFTER the server's operation-ID lookup. Other errors
// (especially permissions and operation_reused) do not prove an import is absent.
pub(super) fn registration_absent(code: &str) -> bool {
    matches!(code, "source_changed" | "game_busy" | "too_many_imports")
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenshotState {
    pub status: String,
    pub error: Option<String>,
    pub sha256: Option<String>,
}

pub(super) fn validate_png(bytes: &[u8]) -> Result<()> {
    let invalid = || {
        fail(
            "SCREENSHOT_INVALID",
            "截图必须是可完整解码的 1280 × 720 PNG，且不超过 8 MiB。请重新截图。",
        )
    };
    if bytes.len() > 8 * 1024 * 1024 {
        return Err(invalid());
    }
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_limits(png::Limits {
        bytes: 16 * 1024 * 1024,
    });
    let mut reader = decoder.read_info().map_err(|_| invalid())?;
    if (reader.info().width, reader.info().height) != (1280, 720) {
        return Err(invalid());
    }
    // png 0.18 returns `None` when the size would overflow; for a validated 1280 × 720 frame it
    // cannot, but a refusal is still the right answer if it ever did.
    let mut output = vec![0; reader.output_buffer_size().ok_or_else(invalid)?];
    reader.next_frame(&mut output).map_err(|_| invalid())?;
    reader.finish().map_err(|_| invalid())?;
    Ok(())
}

pub(super) fn fingerprint(manifest: &Value) -> Result<String> {
    let mut frozen = manifest.clone();
    frozen
        .as_object_mut()
        .ok_or_else(|| fail("MANIFEST", "上传清单损坏。"))?
        .remove("operationId");
    frozen.as_object_mut().unwrap().remove("replaceSource");
    frozen["files"]
        .as_array_mut()
        .ok_or_else(|| fail("MANIFEST", "上传清单损坏。"))?
        .retain(|f| f["kind"] != "reference");
    Ok(project::digest(&serde_json::to_vec(&frozen).unwrap()))
}

pub(super) fn validate_receipt(state: &State, op: &Path, manifest: &Value) -> Result<()> {
    if manifest["mode"] == "source" {
        return Ok(());
    } // Immutable legacy source task.
    let invalid = || {
        fail(
            "SCREENSHOT_REQUIRED",
            "本轮实机截图缺失、损坏或与冻结构建不符，上传已阻止。请重新截图或重试上传。",
        )
    };
    let files = manifest["files"].as_array().ok_or_else(invalid)?;
    let references: Vec<_> = files.iter().filter(|f| f["kind"] == "reference").collect();
    if references.len() != 1 || references[0]["path"] != PATH {
        return Err(invalid());
    }
    let receipt: Value = load(&op.join("screenshot.json")).map_err(|_| invalid())?;
    let bytes = std::fs::read(op.join("reference").join(PATH)).map_err(|_| invalid())?;
    validate_png(&bytes)?;
    let hash = project::digest(&bytes);
    if receipt["operationId"] != json!(state.operation)
        || receipt["fingerprint"] != fingerprint(manifest)?
        || receipt["sha256"] != hash
        || references[0]["sha256"] != hash
        || references[0]["size"] != bytes.len()
    {
        return Err(invalid());
    }
    Ok(())
}

fn validate_frozen(state: &State, op: &Path, manifest: &Value) -> Result<()> {
    workflow::require_playable_upload(state, manifest, op)?;
    ignore::validate_upload(
        &op.join("merged"),
        &state.build,
        &state.source_paths,
        manifest,
        state.scope.as_ref(),
    )
}

pub(super) fn original_request(op: &Path, manifest: &Value) -> Result<Value> {
    if op.join("registered.json").exists() {
        return load(&op.join("registered.json"));
    }
    let mut original = manifest.clone();
    original
        .as_object_mut()
        .ok_or_else(|| fail("MANIFEST", "上传清单损坏。"))?
        .remove("replaceSource");
    Ok(original)
}

fn keep_submitted_screenshot(
    dir: &Path,
    state: &mut State,
    op: &Path,
    original: Value,
) -> Result<Value> {
    // A rejected replacement never changes the bytes/receipt of the submitted
    // manifest. Discard only the proposed journal and resume that original job.
    state.screenshot = if validate_receipt(state, op, &original).is_ok() {
        let receipt: Value = load(&op.join("screenshot.json"))?;
        Some(ScreenshotState {
            status: "ready".into(),
            error: None,
            sha256: receipt["sha256"].as_str().map(str::to_owned),
        })
    } else {
        None
    };
    save(&dir.join("state.json"), state)?;
    std::fs::remove_file(op.join("replace-import.json")).map_err(project::io)?;
    Ok(original)
}

impl Router {
    pub(super) async fn recapture(&self, dir: &Path, state: &mut State) -> Result<()> {
        let op = operation_dir(dir, state)?;
        let manifest: Value = load(&op.join("manifest.json")).map_err(|_| {
            fail(
                "SCREENSHOT_TASK",
                "尚未完成冻结构建，请重试上传以完成构建。",
            )
        })?;
        if manifest["mode"] == "source" {
            return Err(fail(
                "SCREENSHOT_TASK",
                "旧纯源码任务无需截图，请按原清单重试上传。",
            ));
        }
        self.ensure_screenshot(dir, state, &op, manifest, true)
            .await?;
        if state
            .server_status
            .as_deref()
            .is_some_and(|s| !matches!(s, "uploading" | "failed" | "cancelled"))
        {
            return phase(
                dir,
                state,
                "finalizing",
                "原任务已进入提交，仅查询原任务结果；请重试上传完成对账。",
            );
        }
        phase(
            dir,
            state,
            "screenshot-ready",
            "实机截图已就绪。点击“重试上传”继续上传同一冻结版本；本地新修改留待下次上传。",
        )
    }

    // Record the exact create request before sending it. Retrying this request
    // reconciles a lost create response through the server's operation ID.
    pub(super) async fn registration_request(
        &self,
        state: &State,
        original: &Value,
    ) -> Result<Value> {
        let game = text(
            state
                .binding
                .as_ref()
                .ok_or_else(|| fail("BINDING", "缺少云端项目。"))?,
            "gameId",
        )?;
        self.api(
            &state.server,
            "POST",
            &format!("/games/{game}/imports"),
            Some(original.clone()),
            true,
        )
        .await
    }

    pub(super) async fn reconcile_registration(
        &self,
        dir: &Path,
        state: &mut State,
        original: &Value,
        first_attempt: bool,
    ) -> Result<()> {
        let answer = match self.registration_request(state, original).await {
            Ok(answer) => answer,
            Err(mut error) => {
                // A first request's definite rejection cannot hide a prior
                // successful attempt. Uncertain transport/response failures and
                // an explicit operation-ID collision always retain the journal.
                let fresh_rejection = first_attempt
                    && !matches!(
                        error.code.as_str(),
                        "NETWORK" | "SERVER_RESPONSE" | "GEAR_ZERO_ERROR" | "operation_reused"
                    );
                if registration_absent(&error.code) || fresh_rejection {
                    let registered = operation_dir(dir, state)?.join("registered.json");
                    if registered.exists() {
                        std::fs::remove_file(registered).map_err(project::io)?;
                    }
                }
                if error.code == "source_changed" {
                    state.upload_conflict = true;
                    error.message = SOURCE_CONFLICT.into();
                }
                save(&dir.join("state.json"), state)?;
                return Err(error);
            }
        };
        state.server_job = Some(text(&answer, "id")?.into());
        save(&dir.join("state.json"), state)
    }

    async fn replace_screenshot_import(
        &self,
        dir: &Path,
        state: &mut State,
        op: &Path,
        mut replacement: Value,
    ) -> Result<Value> {
        if state.server_job.is_none() && replacement["originalAbsent"] != true {
            if let Err(error) = self
                .reconcile_registration(dir, state, &replacement["original"], false)
                .await
            {
                if !registration_absent(&error.code) {
                    return Err(error);
                }
                replacement["originalAbsent"] = json!(true);
                save(&op.join("replace-import.json"), &replacement)?;
                if state.upload_conflict {
                    return Err(error);
                }
            }
        }
        if let Some(job) = state.server_job.clone() {
            let current = self
                .api(&state.server, "GET", &format!("/imports/{job}"), None, true)
                .await?;
            let status = text(&current, "status")?;
            state.server_status = Some(status.into());
            if !matches!(status, "uploading" | "failed" | "cancelled") {
                // A submitted import only reconciles, even after a lost reply.
                return keep_submitted_screenshot(dir, state, op, replacement["original"].clone());
            }
            if status != "cancelled" {
                if let Err(error) = self
                    .api(
                        &state.server,
                        "DELETE",
                        &format!("/imports/{job}"),
                        None,
                        true,
                    )
                    .await
                {
                    if error.code == "import_committing" {
                        state.server_status = Some("committing".into());
                        return keep_submitted_screenshot(
                            dir,
                            state,
                            op,
                            replacement["original"].clone(),
                        );
                    }
                    return Err(error);
                }
            }
        }
        // The journal makes cancellation + manifest replacement restartable.
        let manifest = replacement["manifest"].clone();
        if replacement["captured"] == true {
            let bytes = std::fs::read(op.join("reference-next").join(PATH)).map_err(project::io)?;
            validate_png(&bytes)?;
            if replacement["receipt"]["sha256"] != project::digest(&bytes) {
                return Err(fail(
                    "SCREENSHOT_INVALID",
                    "待替换截图已变化，请恢复原截图或取消任务。",
                ));
            }
            std::fs::create_dir_all(op.join("reference/promo")).map_err(project::io)?;
            std::fs::write(op.join("reference").join(PATH), bytes).map_err(project::io)?;
        }
        save(&op.join("manifest.json"), &manifest)?;
        save(&op.join("screenshot.json"), &replacement["receipt"])?;
        save(&op.join("screenshot-required.json"), &true)?;
        state.server_job = None;
        state.server_status = None;
        state.upload_progress = None;
        state.upload_updated_at = None;
        state.progress = None;
        state.error = None;
        state.screenshot = Some(ScreenshotState {
            status: "ready".into(),
            error: None,
            sha256: replacement["receipt"]["sha256"].as_str().map(str::to_owned),
        });
        save(&dir.join("state.json"), state)?;
        // Keep a marker until all local writes above are durable. On a restart
        // with no job, the old original request still locates the cancelled job.
        if op.join("registered.json").exists() {
            std::fs::remove_file(op.join("registered.json")).map_err(project::io)?;
        }
        std::fs::remove_file(op.join("replace-import.json")).map_err(project::io)?;
        Ok(manifest)
    }

    pub(super) async fn ensure_screenshot(
        &self,
        dir: &Path,
        state: &mut State,
        op: &Path,
        mut manifest: Value,
        force: bool,
    ) -> Result<Value> {
        if state.upload_conflict {
            return Err(fail("SOURCE_CHANGED", SOURCE_CONFLICT));
        }
        if manifest["mode"] == "source" {
            return Ok(manifest);
        }
        if op.join("replace-import.json").exists() {
            manifest = self
                .replace_screenshot_import(dir, state, op, load(&op.join("replace-import.json"))?)
                .await?;
        }
        let registered = op.join("registered.json");
        if state.server_job.is_none() && registered.exists() {
            if let Err(error) = self
                .reconcile_registration(dir, state, &load(&registered)?, false)
                .await
            {
                if !registration_absent(&error.code) || state.upload_conflict {
                    return Err(error);
                }
                // Proven absence permits this same Retake to capture immediately.
            }
        }
        if let Some(job) = &state.server_job {
            let current = self
                .api(&state.server, "GET", &format!("/imports/{job}"), None, true)
                .await?;
            let status = text(&current, "status")?;
            state.server_status = Some(status.into());
            save(&dir.join("state.json"), state)?;
            if !matches!(status, "uploading" | "failed" | "cancelled") {
                return Ok(manifest);
            }
        }
        validate_frozen(state, op, &manifest)?;
        if !force && validate_receipt(state, op, &manifest).is_ok() {
            if matches!(state.server_status.as_deref(), Some("failed" | "cancelled")) {
                let original = original_request(op, &manifest)?;
                let receipt: Value = load(&op.join("screenshot.json"))?;
                manifest["operationId"] = json!(uuid::Uuid::new_v4().simple().to_string());
                let replacement =
                    json!({"original":original,"manifest":manifest,"receipt":receipt});
                save(&op.join("replace-import.json"), &replacement)?;
                return self
                    .replace_screenshot_import(dir, state, op, replacement)
                    .await;
            }
            return Ok(manifest);
        }
        // Keep the last accepted image until replacement is confirmed. The
        // capture worker and retry journal use a separate candidate directory.
        state.screenshot = Some(ScreenshotState {
            status: "capturing".into(),
            error: None,
            sha256: None,
        });
        phase(
            dir,
            state,
            "capturing",
            "运行冻结试玩并截取 1280 × 720 实机画面（最多 120 秒）",
        )?;
        let result = async {
            #[cfg(test)]
            if let Some(result) = self.0.capture_result.lock().unwrap().clone() {
                return result.map_err(|e| fail("SCREENSHOT_FAILED", &e));
            }
            workflow::capture(
                self.0.plugin_id,
                &self.0.state_dir,
                op,
                state.build.kind == "godot",
                false,
            )
            .await
        }
        .await
        .and_then(|bytes| {
            validate_png(&bytes)?;
            validate_frozen(state, op, &manifest)?;
            Ok(bytes)
        });
        let bytes = match result {
            Ok(bytes) => bytes,
            Err(error) => {
                state.screenshot = Some(ScreenshotState {
                    status: "failed".into(),
                    error: Some(error.message.clone()),
                    sha256: None,
                });
                save(&dir.join("state.json"), state)?;
                return Err(error);
            }
        };
        let hash = project::digest(&bytes);
        let receipt = json!({"operationId":state.operation,"fingerprint":fingerprint(&manifest)?,"sha256":hash});
        let original = original_request(op, &manifest)?;
        let files = manifest["files"].as_array_mut().unwrap();
        files.retain(|f| f["kind"] != "reference");
        files.push(json!({"kind":"reference","path":PATH,"sha256":hash,"size":bytes.len()}));
        std::fs::create_dir_all(op.join("reference-next/promo")).map_err(project::io)?;
        std::fs::write(op.join("reference-next").join(PATH), &bytes).map_err(project::io)?;
        // Legacy manifests may have a lost create response and no registration
        // journal. Resolve their original ID only after the new capture succeeds.
        if state.server_job.is_some()
            || registered.exists()
            || (state.binding.is_some() && !op.join("screenshot-required.json").exists())
        {
            manifest["operationId"] = json!(uuid::Uuid::new_v4().simple().to_string());
            let replacement =
                json!({"original":original,"manifest":manifest,"receipt":receipt,"captured":true});
            save(&op.join("replace-import.json"), &replacement)?;
            manifest = self
                .replace_screenshot_import(dir, state, op, replacement)
                .await?;
            if state
                .server_status
                .as_deref()
                .is_some_and(|status| !matches!(status, "uploading" | "failed" | "cancelled"))
            {
                return Ok(manifest);
            }
        } else {
            std::fs::create_dir_all(op.join("reference/promo")).map_err(project::io)?;
            std::fs::write(op.join("reference").join(PATH), &bytes).map_err(project::io)?;
            save(&op.join("manifest.json"), &manifest)?;
            save(&op.join("screenshot.json"), &receipt)?;
        }
        save(&op.join("screenshot-required.json"), &true)?;
        state.error = None;
        state.screenshot = Some(ScreenshotState {
            status: "ready".into(),
            error: None,
            sha256: Some(hash),
        });
        save(&dir.join("state.json"), state)?;
        Ok(manifest)
    }
}
