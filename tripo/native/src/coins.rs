//! Native free-first enforcement. Agent-supplied reason strings confer no spending authority.
use super::*;
pub(super) const QUOTE: &str = "cadre-plugin-bridge.tripo.coin.review";
pub(super) const CONFIRM: &str = "cadre-plugin-bridge.tripo.coin.confirm";
pub(super) fn is_host(method: &str) -> bool {
    matches!(method, QUOTE | CONFIRM)
}
pub(super) fn is_gated_operation(p: &Value) -> bool {
    match p["operation"].as_str() {
        Some("tripo.text") => true,
        Some("tripo.image") => {
            p.get("inputPath").and_then(Value::as_str).is_some()
                && p.get("inputAssetId").is_none()
                && p.get("inputId").is_none()
        }
        Some("tripo.multiview") => {
            p.get("references")
                .and_then(Value::as_array)
                .is_some_and(|refs| {
                    refs.len() == 4
                        && ["front", "back", "left", "right"].iter().all(|side| {
                            refs.iter().any(|r| {
                                r["view"].as_str() == Some(*side)
                                    && r.get("inputPath").and_then(Value::as_str).is_some()
                                    && r.get("inputAssetId").is_none()
                                    && r.get("inputId").is_none()
                            })
                        })
                })
        }
        _ => false,
    }
}
fn request(p: &Value, server: &str, account: &str) -> Result<Value> {
    let (id, body, cost) = crate::gear_zero_operations::input(p)?;
    let funding=p["expectedFunding"].as_object().ok_or_else(||fail("TRIPO_FUNDING_REQUIRED","Review the concrete finite, message or automatic financial source for this coin exception."))?;
    if funding.len() != 1
        || !funding.iter().all(|(key, value)| match key.as_str() {
            "originalFinite" => value == true,
            "automaticId" | "messageId" => value
                .as_str()
                .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()),
            _ => false,
        })
    {
        return Err(fail(
            "TRIPO_FUNDING_REQUIRED",
            "Review one valid exact financial source for this coin exception.",
        ));
    }

    if !is_gated_operation(p) {
        return Err(fail(
            "INVALID_PARAMS",
            "This exception only applies to direct-Tripo-eligible model generation (tripo.text, local tripo.image, or 4-view local tripo.multiview).",
        ));
    }
    Ok(json!([
        id,
        body,
        cost,
        server,
        account,
        p.get("expectedToolboxCustody"),
        p.get("expectedFunding"),
        p.get("inputPath"),
        p.get("expectedInputSha256")
    ]))
}
pub(crate) struct CoinGate {
    router: Router,
    generation: u64,
    epoch: u64,
    receipt: Option<journal::CoinReceipt>,
}
impl CoinGate {
    pub(crate) fn check(&self, ctx: &dyn ReplyContext) -> Result<()> {
        self.check_without_manager(ctx)?;
        if let Some(r) = &self.receipt {
            self.router.0.authorizer.check_session_root(
                &r.scope.session,
                &requester_of(ctx),
                &r.scope.root,
            )?;
        }
        Ok(())
    }

    pub(crate) fn check_without_manager(&self, ctx: &dyn ReplyContext) -> Result<()> {
        if self.router.generation() != self.generation || self.router.0.auth.epoch() != self.epoch {
            return Err(fail(
                "TRIPO_COIN_REVIEW_CHANGED",
                "Tripo account or readiness changed before coin dispatch. Review the route again.",
            ));
        }
        if let Some(r) = &self.receipt {
            if r.expires_at <= now()
                || r.generation != self.generation
                || (ctx.agent_session().is_none() && r.connection != ctx.connection_id())
                || self.router.0.coin_active.lock().unwrap().get(&r.id) != Some(&r.connection)
            {
                return Err(fail(
                    "TRIPO_COIN_REVIEW_EXPIRED",
                    "The original owner coin-route exception expired or its connection closed.",
                ));
            }
            r.scope.check()?;
        }
        Ok(())
    }
}
impl Router {
    pub(crate) async fn coin_gate(
        &self,
        call: &PluginCall,
        ctx: &dyn ReplyContext,
        p: &Value,
        server: &str,
        zero_account: &str,
    ) -> Result<CoinGate> {
        let generation = self.generation();
        let epoch = self.0.auth.epoch();
        let mut gate = CoinGate {
            router: self.clone(),
            generation,
            epoch,
            receipt: None,
        };
        if !self.0.enabled.load(Ordering::SeqCst) || !is_gated_operation(p) {
            return Ok(gate);
        }
        let account = match self.0.auth.account().await {
            Ok(a) if a.credits == Some(0) => {
                self.0.auth.current(a.epoch)?;
                return Ok(gate);
            }
            Ok(a) => a,
            Err(e)
                if matches!(
                    e.code.as_str(),
                    "TRIPO_LOGIN_REQUIRED" | "TRIPO_EXPIRED" | "TRIPO_PLATFORM"
                ) =>
            {
                gate.epoch = self.0.auth.epoch();
                return Ok(gate);
            }
            // Unknown credits are not evidence that the own-account route is unavailable.
            Err(_) => self.0.auth.identity().await?,
        };
        gate.epoch = account.epoch;
        if self.generation() != generation {
            return Err(fail(
                "TRIPO_COIN_REVIEW_CHANGED",
                "Tripo changed during route review.",
            ));
        }
        let token=p["tripoException"].as_str().ok_or_else(||fail("TRIPO_FIRST","A connected Tripo account is ready or its balance is unknown. Use its own credits first, or have the owner review an explicit coin-route exception."))?;
        let receipt = self.0.jobs.journal.exception(token)?;
        let scope = self.scope(call, ctx).await?;
        if receipt.scope != scope
            || receipt.tripo_account != account.id
            || receipt.revision != account.revision
            || receipt.zero_account != zero_account
            || receipt.server != server
            || receipt.request != request(p, server, zero_account)?
        {
            return Err(fail(
                "TRIPO_COIN_REVIEW_CHANGED",
                "The reviewed coin request, account or physical scope changed.",
            ));
        }
        gate.receipt = Some(receipt);
        gate.check(ctx)?;
        Ok(gate)
    }
    pub(super) async fn coin_answer(
        &self,
        call: &PluginCall,
        ctx: &dyn ReplyContext,
        generation: u64,
        p: &Value,
    ) -> Result<Value> {
        let scope = self.scope(call, ctx).await?;
        let account = self.0.auth.identity().await?;
        self.check_scope(call, ctx, generation, &scope, &account, None)?;
        if call.method == CONFIRM {
            let receipt = self
                .0
                .coin_reviews
                .lock()
                .unwrap()
                .remove(text(p, "token")?)
                .ok_or_else(|| {
                    fail(
                        "TRIPO_COIN_REVIEW_EXPIRED",
                        "Review this exact coin-route exception again.",
                    )
                })?;
            if receipt.scope != scope
                || receipt.connection != ctx.connection_id()
                || receipt.tripo_account != account.id
                || receipt.revision != account.revision
                || receipt.generation != generation
                || receipt.expires_at <= now()
            {
                return Err(fail(
                    "TRIPO_COIN_REVIEW_CHANGED",
                    "The exception's account, native scope or connection changed.",
                ));
            }
            self.0.jobs.journal.confirm_exception(receipt.clone())?;
            self.0
                .coin_active
                .lock()
                .unwrap()
                .insert(receipt.id.clone(), receipt.connection.clone());
            return Ok(
                json!({"tripoException":receipt.id,"reason":receipt.reason,"detail":receipt.detail}),
            );
        }
        let raw = p
            .get("request")
            .ok_or_else(|| fail("INVALID_PARAMS", "Review a complete coin request."))?;
        let server = text(raw, "environment")?;
        let zero = text(raw, "expectedAccountId")?;
        if server.len() > 256 || zero.len() > 256 {
            return Err(fail(
                "INVALID_PARAMS",
                "Invalid Gear Zero account or server.",
            ));
        }
        let reason = text(p, "reason")?;
        let detail = text(p, "detail")?;
        if !["person_asked", "tripo_failed"].contains(&reason) || detail.len() > 512 {
            return Err(fail(
                "INVALID_PARAMS",
                "Record a bounded explicit route reason.",
            ));
        }
        let failed = if reason == "tripo_failed" {
            let job = self
                .0
                .jobs
                .journal
                .get(&scope, &account.id, text(p, "failedJob")?)?;
            let settings = json!({"face_limit":job.spec.faces,"texture":true,"model_version":client::MODEL,"visibility":if job.spec.public {"public"}else{"private"}});
            let op_matches = match raw["operation"].as_str() {
                Some("tripo.text") => {
                    job.spec.tool == "text-model" && raw["prompt"] == job.spec.prompt
                }
                Some("tripo.image") => {
                    job.spec.tool == "image-model"
                        && raw["prompt"].as_str().unwrap_or("") == job.spec.prompt
                        && job.spec.pictures.len() == 1
                        && raw["inputPath"].as_str() == Some(job.spec.pictures[0].path.as_str())
                        && raw["expectedInputSha256"].as_str()
                            == Some(job.spec.pictures[0].sha256.as_str())
                }
                Some("tripo.multiview") => {
                    job.spec.tool == "multiview-model"
                        && raw["prompt"].as_str().unwrap_or("") == job.spec.prompt
                        && job.spec.pictures.len() == 4
                        && raw["references"].as_array().is_some_and(|refs| {
                            ["front", "back", "left", "right"].iter().enumerate().all(
                                |(idx, side)| {
                                    refs.iter().any(|r| {
                                        r["view"].as_str() == Some(*side)
                                            && r["inputPath"].as_str()
                                                == Some(job.spec.pictures[idx].path.as_str())
                                            && r["expectedInputSha256"].as_str()
                                                == Some(job.spec.pictures[idx].sha256.as_str())
                                    })
                                },
                            )
                        })
                }
                _ => false,
            };
            if job.status != "failed"
                || job.uncertain_charge
                || job.uncertain_export_charge
                || job.sent_at == 0
                || !op_matches
                || raw["parameters"] != settings
            {
                return Err(fail("TRIPO_FAILURE_REQUIRED","Use a matching definite Tripo failure with exact prompt/settings. An uncertain charge or cancelled approval cannot justify fallback."));
            }
            Some(job.id)
        } else {
            None
        };
        let normalized = request(raw, server, zero)?;
        crate::toolbox_custody::check(Path::new(&scope.root), raw)?;
        let token = uuid::Uuid::new_v4().simple().to_string();
        let receipt = journal::CoinReceipt {
            id: uuid::Uuid::new_v4().to_string(),
            scope,
            tripo_account: account.id,
            revision: account.revision,
            zero_account: zero.into(),
            server: server.into(),
            request: normalized,
            reason: reason.into(),
            detail: detail.into(),
            failed_job: failed,
            connection: ctx.connection_id().into(),
            confirmed_at: now(),
            expires_at: now() + 90000,
            generation,
        };
        let mut reviews = self.0.coin_reviews.lock().unwrap();
        reviews.retain(|_, r| r.expires_at > now());
        if reviews.len() >= 64 {
            return Err(fail("TRIPO_BUSY", "Coin-route review is busy."));
        }
        reviews.insert(token.clone(), receipt.clone());
        Ok(
            json!({"token":token,"exceptionId":receipt.id,"tripoAccountId":receipt.tripo_account,"zeroAccountId":receipt.zero_account,"server":receipt.server,"request":raw,"reason":receipt.reason,"detail":receipt.detail,"scope":receipt.scope,"failedJob":receipt.failed_job}),
        )
    }
}
