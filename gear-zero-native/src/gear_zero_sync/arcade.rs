//! Explicit public effects, independent of private upload and Help delivery.
use super::*;
use std::time::{Duration, Instant};

pub(super) struct Pending {
    token: String,
    pub(super) expires: Instant,
    generation: u64,
    server: String,
    credential: String,
    binding: Value,
    account: String,
    snapshot: Value,
    action: String,
    allow_remix: Option<bool>,
}

impl Router {
    fn arcade_current(&self, server: &str, generation: u64, credential: &str) -> Result<()> {
        self.check_generation(generation)?;
        if self
            .secret(server, "token")
            .as_deref()
            .map(|v| project::digest(v.as_bytes()))
            .as_deref()
            != Some(credential)
        {
            return Err(fail(
                "ACCOUNT_CHANGED",
                "Credentials changed. Review the game again.",
            ));
        }
        Ok(())
    }

    async fn arcade_snapshot(
        &self,
        state: &State,
        generation: u64,
        credential: &str,
    ) -> Result<Value> {
        self.arcade_current(&state.server, generation, credential)?;
        let account = self.api(&state.server, "GET", "/me", None, true).await?;
        let id = text(&account, "id")?;
        if id.chars().count() > 200 || id.chars().any(char::is_control) {
            return Err(fail(
                "SERVER_RESPONSE",
                "The account identity cannot be shown safely.",
            ));
        }
        if state.account_id.as_deref() != Some(id) {
            return Err(fail(
                "ACCOUNT_CHANGED",
                "The project belongs to another account. Review its binding in Sync.",
            ));
        }
        let binding = state
            .binding
            .as_ref()
            .ok_or_else(|| fail("UPLOAD_FIRST", "Upload this project in Sync first."))?;
        if binding["helpRequestId"].is_string() {
            return Err(fail(
                "HELP_PRIVATE_ONLY",
                "Help delivery cannot publish or change remix permissions.",
            ));
        }
        let game = text(binding, "gameId")?;
        download::identifier(game)?;
        let cloud = self
            .api(
                &state.server,
                "GET",
                &format!("/games/{game}?coverPreview=true"),
                None,
                true,
            )
            .await?;
        self.arcade_current(&state.server, generation, credential)?;
        if cloud["gameId"] != game || cloud["role"] != "owner" || cloud["busy"] != false {
            return Err(fail("ARCADE_OWNER", "Refresh the game: it must match this binding, be idle, and belong to this account."));
        }
        let title = text(&cloud, "title")?;
        if title.chars().count() > 200 || title.chars().any(char::is_control) {
            return Err(fail(
                "SERVER_RESPONSE",
                "The game title cannot be shown safely. Review it on Gear Zero.",
            ));
        }
        Ok(
            json!({"server":state.server,"accountId":id,"gameId":game,"title":title,
            "uploadedVersion":cloud["publication"]["uploadedVersion"],"publishedVersion":cloud["publication"]["publishedVersion"],
            "allowRemix":cloud["allowRemix"],"remixSettingsAvailable":cloud["remixSettingsAvailable"] == true,
            "publicationAvailable":account["capabilities"]["publicationChoices"] == 1,
            "remixAvailable":account["capabilities"]["remixPermission"].as_u64().is_some_and(|v| v >= 1)}),
        )
    }

    pub(super) async fn arcade_call(
        &self,
        root: &Path,
        dir: &Path,
        server: &str,
        method: &str,
        params: &Value,
        generation: u64,
    ) -> Result<Value> {
        let lock = self.lock(dir);
        let _project = lock.lock().await;
        let _auth = self.0.auth_lock.lock().await;
        // Consume before fallible project/account checks: every matched refusal needs fresh review.
        let pending = if method == "arcade.commit" {
            let token = text(params, "token")?;
            let mut all = self.0.arcade.lock().unwrap();
            if all.get(dir).is_none_or(|p| p.token != token) {
                return Err(fail("ARCADE_REVIEW", "Review this Arcade change again."));
            }
            Some(all.remove(dir).unwrap())
        } else {
            None
        };
        let state = self.state(root, dir, server)?;
        self.authorize_project(&state, method)?;
        if self.active(dir)
            || state.frozen_upload
            || state.server_job.is_some()
            || state.recovery_required
            || !matches!(state.phase.as_str(), "idle" | "ready" | "cancelled")
        {
            return Err(fail(
                "TASK_ACTIVE",
                "Finish or cancel the current Sync task before reviewing Arcade changes.",
            ));
        }
        let credential = self
            .secret(server, "token")
            .map(|s| project::digest(s.as_bytes()))
            .ok_or_else(|| {
                fail(
                    "AUTH_REQUIRED",
                    "Connect your Gear Zero account in Sync first.",
                )
            })?;
        if let Some(p) = &pending {
            if Instant::now() >= p.expires
                || p.generation != generation
                || p.server != server
                || p.credential != credential
                || state.binding.as_ref() != Some(&p.binding)
                || state.account_id.as_deref() != Some(p.account.as_str())
            {
                return Err(fail(
                    "ARCADE_REVIEW",
                    "The project, account or review changed. Review again.",
                ));
            }
        }
        let snapshot = self
            .arcade_snapshot(&state, generation, &credential)
            .await?;
        if method == "arcade.inspect" {
            return Ok(snapshot);
        }
        let (action, allow_remix) = if let Some(p) = &pending {
            if p.snapshot != snapshot {
                return Err(fail(
                    "ARCADE_REVIEW",
                    "The game, version or permissions changed. Review again.",
                ));
            }
            (p.action.as_str(), p.allow_remix)
        } else {
            (text(params, "action")?, params["allowRemix"].as_bool())
        };
        let game = text(&snapshot, "gameId")?;
        let version = snapshot["uploadedVersion"]["id"].as_str();
        match action {
            "publish" if snapshot["publicationAvailable"] == true => {
                download::identifier(version.ok_or_else(|| {
                    fail(
                        "UPLOAD_FIRST",
                        "Upload a private playable version in Sync first.",
                    )
                })?)?;
                if snapshot["uploadedVersion"]["id"] == snapshot["publishedVersion"]["id"] {
                    return Err(fail(
                        "ALREADY_PUBLISHED",
                        "This uploaded version is already public.",
                    ));
                }
            }
            "remix"
                if snapshot["remixAvailable"] == true
                    && snapshot["remixSettingsAvailable"] == true
                    && snapshot["allowRemix"].is_boolean()
                    && allow_remix.is_some() =>
            {
                if snapshot["allowRemix"].as_bool() == allow_remix {
                    return Err(fail(
                        "ARCADE_UNCHANGED",
                        "Remix permission already has that value.",
                    ));
                }
            }
            _ => {
                return Err(fail(
                    "ARCADE_UNAVAILABLE",
                    "This change is not supported for the current account/game.",
                ))
            }
        }
        if method == "arcade.prepare" {
            let token = uuid::Uuid::new_v4().to_string();
            let pending = Pending {
                token: token.clone(),
                expires: Instant::now() + Duration::from_secs(120),
                generation,
                server: server.into(),
                credential,
                binding: state.binding.clone().unwrap(),
                account: text(&snapshot, "accountId")?.into(),
                snapshot: snapshot.clone(),
                action: action.into(),
                allow_remix,
            };
            let mut all = self.0.arcade.lock().unwrap();
            all.retain(|_, p| Instant::now() < p.expires);
            if all.len() >= 64 {
                all.clear();
            }
            all.insert(dir.to_owned(), pending);
            return Ok(
                json!({"token":token,"expiresInSeconds":120,"snapshot":snapshot,"action":action,"allowRemix":allow_remix}),
            );
        }
        if pending
            .as_ref()
            .is_some_and(|p| Instant::now() >= p.expires)
        {
            return Err(fail("ARCADE_REVIEW", "The review expired. Review again."));
        }
        let current = self.state(root, dir, server)?;
        if current.binding != state.binding
            || current.account_id != state.account_id
            || self.active(dir)
            || current.frozen_upload
            || current.server_job.is_some()
            || current.recovery_required
            || !matches!(current.phase.as_str(), "idle" | "ready" | "cancelled")
        {
            return Err(fail(
                "ARCADE_REVIEW",
                "The local project changed. Review again.",
            ));
        }
        self.arcade_current(server, generation, &credential)?;
        let (verb, path, body) = if action == "publish" {
            (
                "POST",
                format!("/games/{game}/publish"),
                json!({"versionId":version,"notifyPlayers":false,"operationId":pending.as_ref().unwrap().token}),
            )
        } else {
            (
                "PUT",
                format!("/games/{game}/remix-permission"),
                json!({"allowRemix":allow_remix.unwrap()}),
            )
        };
        self.api(server, verb, &path, Some(body), true).await.map_err(|_| fail("ARCADE_UNCERTAIN", "The server did not confirm this change. Refresh Arcade to check its current state before reviewing again."))?;
        Ok(json!({"committed":true,"action":action}))
    }
}
