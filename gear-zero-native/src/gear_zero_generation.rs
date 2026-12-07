//! The owner's finite generation allowance and provider-backed image/model/video/audio generation.
//! All paid admission and refund facts live in `gear_zero_allowance`, never frame storage.
use super::*;
use crate::{gear_zero_allowance as allowance, gear_zero_wallet as wallet};

pub(super) const GRANT_QUOTE: &str = "cadre-plugin-bridge.gearZero.allowance.quote";
pub(super) const GRANT_CONFIRM: &str = "cadre-plugin-bridge.gearZero.allowance.confirm";
use crate::gear_zero_operations as operations;
struct Grant {
    owner: String,
    credential: String,
    view: u64,
    scope: allowance::Scope,
    revision: u64,
    limit: u64,
    spent: u64,
    held: u64,
    expires: Instant,
}
pub(super) struct Generations {
    pub journal: Arc<allowance::Journal>,
    grants: Mutex<HashMap<String, Grant>>,
}
impl Generations {
    pub fn new(state: &Path) -> Self {
        Self {
            journal: Arc::new(allowance::Journal::new(state)),
            grants: Mutex::new(HashMap::new()),
        }
    }
    pub fn forget_owner(&self, owner: &str) {
        self.grants.lock().unwrap().retain(|_, q| q.owner != owner);
    }
    pub fn forget_connection(&self, prefix: &str) {
        self.grants
            .lock()
            .unwrap()
            .retain(|_, q| !q.owner.starts_with(prefix));
    }
    pub fn clear(&self) {
        self.grants.lock().unwrap().clear();
    }
}
struct GenerationScope {
    purse: allowance::Scope,
    cwd: String,
    invoking_session: Option<String>,
    input: Option<crate::gear_zero_input::Funding>,
    standing: Option<crate::gear_zero_input::Standing>,
    automatic: Option<allowance::Automatic>,
    history_offset: usize,
    #[cfg(any(unix, windows))]
    funding: Option<crate::build_execution::funding::Funding>,
}
impl std::ops::Deref for GenerationScope {
    type Target = allowance::Scope;
    fn deref(&self) -> &Self::Target {
        &self.purse
    }
}
impl GenerationScope {
    fn check_funding(&self, admit: bool) -> Result<()> {
        #[cfg(any(unix, windows))]
        if let Some(funding) = &self.funding {
            funding
                .check(admit)
                .map_err(|e| fail("BUILD_ALLOWANCE_UNAVAILABLE", &e))?;
        }
        #[cfg(not(any(unix, windows)))]
        let _ = admit;
        Ok(())
    }
    fn descriptor(&self) -> Value {
        #[cfg(any(unix, windows))]
        if let Some(funding) = &self.funding {
            let id = funding.identity();
            return json!({"id":id.run,"owner":id.owner,"machineId":id.machine,"project":cadre_fs::paths::strip_verbatim(&self.purse.root),"title":funding.title()});
        }
        Value::Null
    }
}
pub(super) struct GenerationCall<'a> {
    pub call: &'a PluginCall,
    pub ctx: &'a dyn ReplyContext,
    pub generation: u64,
    pub owner: &'a str,
    pub view: Option<u64>,
    pub server: &'a str,
    pub credential: &'a str,
    pub input: crate::gear_zero_input::Selection,
    pub automatic: Vec<allowance::Automatic>,
}
impl GenerationCall<'_> {
    fn check(&self, router: &Router, scope: &GenerationScope) -> Result<()> {
        self.check_without_manager(router, scope)?;
        if let Some(session) = &scope.invoking_session {
            router
                .0
                .authorizer
                .check_session_root(session, &requester_of(self.ctx), &scope.cwd)?;
        }
        Ok(())
    }
    // Manager callbacks take manager -> input fence. A ledger callback under that
    // fence must only repeat checks which cannot acquire the manager lock.
    // The preceding full check and the native epoch fence cover session changes.
    fn check_without_manager(&self, router: &Router, scope: &GenerationScope) -> Result<()> {
        if let Some(view) = self.view {
            router.check(self.generation, self.owner, view)?;
        } else if !router.0.enabled.load(Ordering::SeqCst) || router.generation() != self.generation
        {
            return Err(fail("PLUGIN_DISABLED", "The plugin is disabled."));
        }
        if !self.ctx.invocation_active() {
            return Err(fail(
                "SESSION_ENDED",
                "The agent registration ended. No new generation can be admitted.",
            ));
        }
        if self.call.method != "generation.revoke" {
            router.same_credential(self.server, self.credential)?;
        }
        if scope.invoking_session.is_none() {
            if router.0.authorizer.role_of(&requester_of(self.ctx)) != Some(Role::Owner) {
                return Err(fail(
                    "OWNER_UI_REQUIRED",
                    "Build allowances require this machine's owner.",
                ));
            }
            let actual = Path::new(&scope.cwd)
                .canonicalize()
                .map_err(|_| fail("WORKSPACE_CHANGED", "The build project is unavailable."))?;
            if actual != Path::new(&scope.cwd) {
                return Err(fail("WORKSPACE_CHANGED", "The build project changed."));
            }
        }
        scope.check_funding(matches!(
            self.call.method.as_str(),
            "generation.submit" | GRANT_QUOTE | GRANT_CONFIRM
        ))
    }
}
fn is_tripo_coin_gated(operation: &str, params: &Value) -> bool {
    match operation {
        "tripo.text" => true,
        "tripo.image" => {
            params.get("inputPath").and_then(Value::as_str).is_some()
                && params.get("inputAssetId").is_none()
                && params.get("inputId").is_none()
        }
        "tripo.multiview" => params
            .get("references")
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
            }),
        _ => false,
    }
}
pub(super) fn uncertain() -> StudioError {
    fail("GENERATION_UNCERTAIN", "This request was admitted and may have charged. Its reservation is retained. Cadre will not submit it again; read a known job or check Gear Zero before starting different work.")
}
fn job_fields<'a>(
    value: &'a Value,
    request: &allowance::Request,
) -> Result<(&'a str, u64, &'a str, Option<&'a str>)> {
    let job = value["jobId"]
        .as_str()
        .filter(|id| allowance::resource_id(id, "genjob_"))
        .ok_or_else(uncertain)?;
    let cost = wallet::coins(&value["coinCost"])
        .filter(|cost| *cost == request.cost)
        .ok_or_else(uncertain)?;
    let status = value["status"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 64)
        .ok_or_else(uncertain)?;
    if value
        .get("requestId")
        .is_some_and(|id| id.as_str() != Some(request.request_id.as_str()))
    {
        return Err(uncertain());
    }
    let valid_asset = |id: &&str| allowance::resource_id(id, "genasset_");
    let asset = value["assetId"].as_str().filter(valid_asset).or_else(|| {
        value["assets"]
            .as_array()
            .filter(|assets| assets.len() <= 16)
            .and_then(|assets| {
                assets
                    .iter()
                    .find_map(|asset| asset["assetId"].as_str().filter(valid_asset))
            })
    });
    Ok((job, cost, status, asset))
}
impl Router {
    async fn generation_scope(
        &self,
        invocation: &GenerationCall<'_>,
        account: &str,
        params: &Value,
    ) -> Result<GenerationScope> {
        let session = invocation
            .call
            .context
            .session_id
            .as_deref()
            .filter(|s| !s.is_empty() && s.len() <= 256);
        if session.is_none() && params.get("buildId").is_none() {
            return Err(fail(
                "SESSION_REQUIRED",
                "Open a chat or select a native build for this allowance.",
            ));
        }
        let workspace = self
            .0
            .authorizer
            .resolve_context(
                &invocation.call.context,
                &requester_of(invocation.ctx),
                FsAccess::Write,
            )
            .await?;
        let root = Path::new(&workspace.root)
            .canonicalize()
            .map_err(|_| fail("WORKSPACE_CHANGED", "The native workspace is unavailable."))?;
        let cwd = root
            .to_str()
            .filter(|root| root.len() <= 4096)
            .ok_or_else(|| {
                fail(
                    "WORKSPACE_CHANGED",
                    "The workspace cannot be represented safely.",
                )
            })?
            .to_owned();
        let selected = if let Some(value) = params.get("buildId") {
            if invocation.view.is_none() {
                return Err(fail("OWNER_UI_REQUIRED", "An agent's native session selects its build purse; buildId cannot override it."));
            }
            Some(
                value
                    .as_str()
                    .and_then(|id| uuid::Uuid::parse_str(id).ok())
                    .filter(|id| !id.is_nil())
                    .ok_or_else(|| fail("INVALID_PARAMS", "Choose a retained native build."))?,
            )
        } else {
            None
        };
        #[cfg(any(unix, windows))]
        let funding = if let Some(builds) = &self.0.builds {
            if is_relay_connection(invocation.ctx.connection_id()) {
                return Err(fail(
                    "OWNER_UI_REQUIRED",
                    "Native build funding requires a local owner connection.",
                ));
            }
            let resolved = if let Some(native) = invocation.ctx.agent_session() {
                if session != Some(native) || selected.is_some() {
                    return Err(fail(
                        "BUILD_ALLOWANCE_UNAVAILABLE",
                        "Native agent funding requires its own registered session.",
                    ));
                }
                builds.funding_for_agent(&root, native, &invocation.call.context.machine_id)
            } else {
                let owner = invocation
                    .ctx
                    .identity()
                    .map(|identity| identity.user_id.as_str())
                    .ok_or_else(|| {
                        fail("OWNER_UI_REQUIRED", "Reconnect as the local machine owner.")
                    })?;
                builds.funding(
                    &root,
                    session,
                    owner,
                    &invocation.call.context.machine_id,
                    selected,
                )
            };
            resolved.map_err(|e| fail("BUILD_ALLOWANCE_UNAVAILABLE", &e))?
        } else {
            if selected.is_some() {
                return Err(fail(
                    "BUILD_ALLOWANCE_UNAVAILABLE",
                    "Native build funding is unavailable.",
                ));
            }
            None
        };
        #[cfg(not(any(unix, windows)))]
        if selected.is_some() {
            return Err(fail(
                "BUILD_ALLOWANCE_UNAVAILABLE",
                "Native build funding requires macOS, Linux, or Windows.",
            ));
        }
        let mut purse = allowance::Scope {
            server: invocation.server.into(),
            account: account.into(),
            session: session.unwrap_or("").into(),
            root: cwd.clone(),
            build: None,
            message: None,
            automatic: None,
        };
        let has_build = {
            #[cfg(any(unix, windows))]
            {
                funding.is_some()
            }
            #[cfg(not(any(unix, windows)))]
            {
                false
            }
        };
        let mut retained = params
            .get("messageId")
            .map(|value| {
                if has_build
                    || !matches!(
                        invocation.call.method.as_str(),
                        "generation.job" | "generation.revoke" | "generation.allowance"
                    )
                {
                    return Err(fail(
                        "INVALID_PARAMS",
                        "A message identity cannot override this invocation's native purse.",
                    ));
                }
                let id = value
                    .as_str()
                    .and_then(|id| uuid::Uuid::parse_str(id).ok())
                    .ok_or_else(|| fail("INVALID_PARAMS", "Invalid retained message identity."))?;
                let receipt = self
                    .0
                    .inputs
                    .as_ref()
                    .ok_or_else(|| {
                        fail(
                            "MESSAGE_ALLOWANCE_UNAVAILABLE",
                            "Native receipts are unavailable.",
                        )
                    })?
                    .receipt(id)?;
                if receipt.scope.server != purse.server
                    || receipt.scope.account != purse.account
                    || receipt.scope.session != purse.session
                    || receipt.scope.root != purse.root
                    || match (invocation.ctx.agent_session(), invocation.ctx.identity()) {
                        (Some(native), _) => native != receipt.scope.session,
                        (None, Some(who)) => who.user_id != receipt.owner,
                        _ => true,
                    }
                    || receipt.machine != invocation.call.context.machine_id
                {
                    return Err(fail(
                        "REQUEST_CHANGED",
                        "The retained message belongs to another owner or scope.",
                    ));
                }
                Ok(receipt.scope)
            })
            .transpose()?;
        if let Some(id) = params.get("originalRequestId") {
            let id = id
                .as_str()
                .filter(|id| allowance::request_id(id))
                .ok_or_else(|| fail("INVALID_PARAMS", "Invalid original request identity."))?;
            if !matches!(
                invocation.call.method.as_str(),
                "generation.job" | "generation.allowance"
            ) || params.get("automaticId").is_some()
                || params.get("messageId").is_some()
                || params.get("originalFinite").is_some()
            {
                return Err(fail(
                    "INVALID_PARAMS",
                    "An original request identity only reads its retained funding.",
                ));
            }
            let lookup = {
                #[cfg(any(unix, windows))]
                if let Some(funding) = &funding {
                    allowance::Scope {
                        session: format!("build:{}", funding.identity().run),
                        root: funding
                            .project()
                            .to_str()
                            .ok_or_else(|| {
                                fail(
                                    "WORKSPACE_CHANGED",
                                    "The build project path is unsupported.",
                                )
                            })?
                            .into(),
                        build: Some(funding.identity()),
                        ..purse.clone()
                    }
                } else {
                    purse.clone()
                }
                #[cfg(not(any(unix, windows)))]
                purse.clone()
            };
            retained = Some(self.0.generations.journal.original_scope(&lookup, id)?);
        }
        let original_finite = params.get("originalFinite").is_some();
        if original_finite
            && (params["originalFinite"] != true
                || !matches!(
                    invocation.call.method.as_str(),
                    "generation.job" | "generation.allowance"
                )
                || params.get("automaticId").is_some()
                || params.get("messageId").is_some())
        {
            return Err(fail(
                "INVALID_PARAMS",
                "An original finite identity only reads an original request.",
            ));
        }
        if params.get("automaticId").is_some() && params.get("messageId").is_some() {
            return Err(fail(
                "INVALID_PARAMS",
                "Choose one original funding identity.",
            ));
        }
        let original_automatic = params
            .get("automaticId")
            .map(|value| {
                if !matches!(
                    invocation.call.method.as_str(),
                    "generation.job" | "generation.allowance"
                ) {
                    return Err(fail(
                        "INVALID_PARAMS",
                        "An automatic identity only reads an original request.",
                    ));
                }
                let id = value
                    .as_str()
                    .and_then(|s| uuid::Uuid::parse_str(s).ok())
                    .ok_or_else(|| fail("INVALID_PARAMS", "Invalid automatic funding identity."))?;
                let policies = self.0.generations.journal.automatic()?;
                if !policies
                    .iter()
                    .any(|p| p.id == id && p.server == purse.server && p.account == purse.account)
                {
                    return Err(fail(
                        "REQUEST_CHANGED",
                        "The original automatic funding belongs to another account.",
                    ));
                }
                Ok(id)
            })
            .transpose()?;
        let automatic = if !original_finite
            && retained.is_none()
            && original_automatic.is_none()
            && matches!(
                invocation.call.method.as_str(),
                "generation.submit"
                    | "generation.allowance"
                    | "generation.job"
                    | "generation.capabilities"
                    | "generation.operations"
            ) {
            invocation
                .automatic
                .iter()
                .find(|p| {
                    p.enabled
                        && p.server == purse.server
                        && p.account == purse.account
                        && p.authorization == digest(invocation.credential.as_bytes())
                })
                .cloned()
        } else {
            None
        };
        if let Some(policy) = &automatic {
            purse.automatic = Some(policy.id);
        }
        if let Some(id) = original_automatic {
            purse.automatic = Some(id);
        }
        let mut standing = None;
        let input = if let Some(retained) = retained {
            purse = retained;
            None
        } else if !original_finite
            && purse.automatic.is_none()
            && !has_build
            && !matches!(invocation.call.method.as_str(), GRANT_QUOTE | GRANT_CONFIRM)
        {
            match &invocation.input {
                crate::gear_zero_input::Selection::Standing(snapshot) => {
                    if let Some(snapshot) = snapshot { snapshot.guard()?; }
                    standing = snapshot.clone();
                    None
                },
                crate::gear_zero_input::Selection::Message(input) => {
                    let original=input.scope()?;
                    if original.server!=purse.server || original.account!=purse.account || original.session!=purse.session || original.root!=purse.root {
                        return Err(fail("MESSAGE_ALLOWANCE_UNAVAILABLE", "The accepted message belongs to a different account or project. Review the message again."));
                    }
                    purse=original;
                    Some(input.clone())
                },
                crate::gear_zero_input::Selection::Unavailable=>return Err(fail("MESSAGE_ALLOWANCE_UNAVAILABLE", "Message funding is paused or has no accepted message. It cannot use a standing chat allowance.")),
            }
        } else {
            None
        };
        #[cfg(any(unix, windows))]
        let purse = if let Some(funding) = &funding {
            allowance::Scope {
                session: format!("build:{}", funding.identity().run),
                root: funding
                    .project()
                    .to_str()
                    .ok_or_else(|| {
                        fail(
                            "WORKSPACE_CHANGED",
                            "The build project path is unsupported.",
                        )
                    })?
                    .into(),
                build: Some(funding.identity()),
                ..purse
            }
        } else {
            purse
        };
        if purse.session.is_empty() {
            return Err(fail(
                "SESSION_REQUIRED",
                "Open a chat or select a native build for this allowance.",
            ));
        }
        let history_offset = params
            .get("historyOffset")
            .map(|offset| {
                offset
                    .as_u64()
                    .filter(|offset| {
                        *offset <= 512
                            && *offset % 8 == 0
                            && invocation.call.method == "generation.allowance"
                    })
                    .ok_or_else(|| fail("INVALID_PARAMS", "Choose a valid history page."))
            })
            .transpose()?
            .unwrap_or(0) as usize;
        let scope = GenerationScope {
            purse,
            cwd,
            invoking_session: session.map(str::to_owned),
            input,
            standing,
            automatic,
            history_offset,
            #[cfg(any(unix, windows))]
            funding,
        };
        invocation.check(self, &scope)?;
        if let Some(policy) = &scope.automatic {
            self.0
                .generations
                .journal
                .ensure_automatic(&scope, policy)?;
        }
        Ok(scope)
    }
    async fn generation_builds(&self, invocation: &GenerationCall<'_>) -> Result<Value> {
        if invocation.view.is_none() || is_relay_connection(invocation.ctx.connection_id()) {
            return Err(fail(
                "OWNER_UI_REQUIRED",
                "Build allowance selection is an owner interface control.",
            ));
        }
        let workspace = self
            .0
            .authorizer
            .resolve_context(
                &invocation.call.context,
                &requester_of(invocation.ctx),
                FsAccess::Read,
            )
            .await?;
        #[cfg(any(unix, windows))]
        if let Some(builds) = &self.0.builds {
            let owner = invocation
                .ctx
                .identity()
                .map(|identity| identity.user_id.as_str())
                .ok_or_else(|| {
                    fail("OWNER_UI_REQUIRED", "Reconnect as the local machine owner.")
                })?;
            let root = Path::new(&workspace.root)
                .canonicalize()
                .map_err(|_| fail("WORKSPACE_CHANGED", "The native workspace is unavailable."))?;
            let rows = builds
                .funding_builds(&root, owner, &invocation.call.context.machine_id)
                .map_err(|e| fail("BUILD_ALLOWANCE_UNAVAILABLE", &e))?;
            return Ok(json!({"builds":rows}));
        }
        let _ = workspace;
        Ok(json!({"builds":[]}))
    }
    pub(super) async fn generation_account(
        &self,
        server: &str,
        needs_generation: bool,
    ) -> Result<Value> {
        let account = self
            .0
            .client
            .api(server, "GET", "/me?libraryPurchases=1", None, true)
            .await?;
        wallet::require_billing(&account)?;
        if needs_generation
            && (account["capabilities"]["generatedAssets"]
                .as_u64()
                .unwrap_or(0)
                < 1
                || account["capabilities"]["assetGenerations"]
                    .as_u64()
                    .unwrap_or(0)
                    < 1)
        {
            return Err(fail(
                "SERVER_UPDATE_REQUIRED",
                "This Gear Zero environment does not expose asset generation.",
            ));
        }
        if needs_generation && account["canGenerateAssets"] != true {
            return Err(fail(
                "GENERATION_REQUIRED",
                "This account is not permitted to generate assets.",
            ));
        }
        Ok(account)
    }
    async fn generation_price(
        &self,
        server: &str,
        operation: &str,
        parameters: &Value,
    ) -> Result<(Value, u64)> {
        let capabilities = self
            .0
            .client
            .api(server, "GET", "/asset-generations/capabilities", None, true)
            .await?;
        operations::advertised(&capabilities, operation, parameters)?;
        let wallet = wallet::read(&self.0.client, server).await?;
        let price = operations::price(&wallet, operation)?;
        Ok((wallet, price))
    }
    fn allowance_answer(&self, scope: &GenerationScope, credential: &str) -> Result<Value> {
        let mut view = self.0.generations.journal.view(scope)?;
        view.requests = view
            .requests
            .split_off(view.requests.len().saturating_sub(8));
        let (history, total) = self
            .0
            .generations
            .journal
            .history(scope, scope.history_offset)?;
        let next =
            (scope.history_offset + history.len() < total).then_some(scope.history_offset + 8);
        let authorization = digest(credential.as_bytes());
        let current = view.authorization.as_deref() == Some(authorization.as_str())
            && scope.purse.automatic.is_none_or(|id| {
                self.0
                    .generations
                    .journal
                    .automatic()
                    .is_ok_and(|policies| {
                        policies
                            .iter()
                            .any(|p| p.id == id && p.enabled && p.authorization == authorization)
                    })
            });
        Ok(
            json!({"sessionId":scope.session,"build":scope.descriptor(),"messageId":scope.message,"automaticId":scope.purse.automatic,"accountId":scope.account,"server":scope.server,"authorizationCurrent":current,"allowance":view,"history":history,"historyOffset":scope.history_offset,"historyTotal":total,"historyNext":next}),
        )
    }
    pub(super) async fn generation_answer(
        &self,
        invocation: GenerationCall<'_>,
        params: &Value,
    ) -> Result<Value> {
        let method = invocation.call.method.as_str();
        if method == "generation.revoke" {
            // Revocation can disable a retained account purse even while logged out; it never
            // waits for a provider request or increases the allowance.
            let account = string(params, "accountId")?;
            if account.len() > 256 {
                return Err(fail("INVALID_PARAMS", "Invalid account."));
            }
            let scope = self.generation_scope(&invocation, account, params).await?;
            if let Some(id) = scope.message {
                self.0
                    .inputs
                    .as_ref()
                    .ok_or_else(|| {
                        fail(
                            "MESSAGE_ALLOWANCE_UNAVAILABLE",
                            "Native receipts are unavailable.",
                        )
                    })?
                    .revoke(id, || self.0.generations.journal.revoke(&scope).map(|_| ()))?;
            } else {
                self.0.generations.journal.revoke(&scope)?;
            }
            let mut allowance = self.0.generations.journal.view(&scope)?;
            allowance.requests.clear();
            return Ok(json!({"revoked":true,"allowance":allowance}));
        }
        let _auth = self.0.auth_lock.lock().await;
        let account = self
            .generation_account(
                invocation.server,
                !matches!(
                    method,
                    "generation.allowance"
                        | "generation.job"
                        | "generation.builds"
                        | "generation.propose"
                ),
            )
            .await?;
        let account_id = wallet::require_billing(&account)?;
        if method == "generation.builds" {
            return self.generation_builds(&invocation).await;
        }
        if method == "generation.propose" {
            let inputs = self.0.inputs.as_ref().ok_or_else(|| {
                fail(
                    "MESSAGE_ALLOWANCE_UNAVAILABLE",
                    "Native human receipts are unavailable.",
                )
            })?;
            let session = invocation
                .call
                .context
                .session_id
                .as_deref()
                .ok_or_else(|| {
                    fail(
                        "SESSION_REQUIRED",
                        "A spoken proposal needs the current native chat.",
                    )
                })?;
            let words = string(params, "words")?;
            let funding = inputs.review(session, words)?;
            match &invocation.input {
                crate::gear_zero_input::Selection::Message(original)
                    if original.id() == funding.id() =>
                {
                    original.check()?
                }
                _ => {
                    return Err(fail(
                        "MESSAGE_ALLOWANCE_UNAVAILABLE",
                        "The accepted message changed after this proposal invocation began.",
                    ))
                }
            }
            let limit = params
                .get("coins")
                .map(|value| {
                    value
                        .as_f64()
                        .filter(|n| n.is_finite() && *n >= 1.0)
                        .map(|n| n.round().min(200.0) as u64)
                        .ok_or_else(|| {
                            fail("INVALID_PARAMS", "Propose a positive finite coin amount.")
                        })
                })
                .transpose()?
                .unwrap_or(50);
            let proposal_call = GenerationCall {
                input: crate::gear_zero_input::Selection::Message(funding.clone()),
                ..invocation
            };
            let scope = self
                .generation_scope(&proposal_call, account_id, params)
                .await?;
            if scope.build.is_some() {
                return Err(fail(
                    "BUILD_ALLOWANCE_REQUIRED",
                    "Build workers cannot propose a message allowance.",
                ));
            }
            inputs.propose(funding.id(), words, limit)?;
            return Ok(
                json!({"proposed":true,"authorized":false,"receiptId":funding.id(),"words":words,"limit":limit,"next":"The owner must review this exact-text proposal in the chat's Gear Zero coins control. No spending grant was made."}),
            );
        }
        let scope = self
            .generation_scope(&invocation, account_id, params)
            .await?;
        match method {
            "generation.allowance" => self.allowance_answer(&scope, invocation.credential),
            "generation.operations" => {
                let capabilities = self
                    .0
                    .client
                    .api(
                        invocation.server,
                        "GET",
                        "/asset-generations/capabilities",
                        None,
                        true,
                    )
                    .await?;
                let wallet = wallet::read(&self.0.client, invocation.server).await?;
                let listed = capabilities["operations"]
                    .as_array()
                    .filter(|a| a.len() <= 256)
                    .ok_or_else(|| fail("SERVER_RESPONSE", "Invalid generation capabilities."))?;
                let operations:Vec<Value>=listed.iter().filter_map(|entry| {
                    let operation=entry["operation"].as_str()?;
                    if !operations::OPERATIONS.contains(&operation)||entry["available"]!=true {return None;}
                    let cost=operations::price(&wallet,operation).ok()?;
                    Some(json!({"operation":operation,"cost":cost,"parameters":entry["parameters"]}))
                }).collect();
                invocation.check(self, &scope)?;
                let response = json!({"operations":operations,"coins":wallet["coins"],"policyRevision":wallet["policyRevision"],"accountId":account_id,"sessionId":scope.session,"server":scope.server});
                if serde_json::to_vec(&response).map_or(true, |bytes| bytes.len() > 56000) {
                    return Err(fail(
                        "SERVER_RESPONSE",
                        "Generation capability descriptors exceed the Toolbox response limit.",
                    ));
                }
                Ok(response)
            }
            "generation.capabilities" => {
                let operation = operations::operation(params)?;
                let (wallet, price) = self
                    .generation_price(invocation.server, operation, &json!({}))
                    .await?;
                invocation.check(self, &scope)?;
                Ok(
                    json!({"operation":operation,"cost":price,"coins":wallet["coins"],"policyRevision":wallet["policyRevision"],"accountId":account_id,"sessionId":scope.session,"server":scope.server}),
                )
            }
            GRANT_QUOTE => {
                let view = invocation.view.ok_or_else(|| {
                    fail(
                        "OWNER_UI_REQUIRED",
                        "Use the chat allowance confirmation in the desktop UI.",
                    )
                })?;
                let limit = wallet::coins(&params["limit"])
                    .filter(|limit| *limit <= allowance::MAX_ALLOWANCE)
                    .ok_or_else(|| {
                        fail(
                            "INVALID_PARAMS",
                            "Choose a finite generation allowance from 0 to 200 coins.",
                        )
                    })?;
                let allowance = self.0.generations.journal.view(&scope)?;
                let wallet = wallet::read(&self.0.client, invocation.server).await?;
                invocation.check(self, &scope)?;
                let token = uuid::Uuid::new_v4().simple().to_string();
                let mut grants = self.0.generations.grants.lock().unwrap();
                grants.retain(|_, q| q.expires > Instant::now() && q.owner != invocation.owner);
                if grants.len() >= 64 {
                    return Err(fail("BUSY", "Allowance review is busy. Please retry."));
                }
                grants.insert(
                    token.clone(),
                    Grant {
                        owner: invocation.owner.into(),
                        credential: invocation.credential.into(),
                        view,
                        scope: scope.purse.clone(),
                        revision: allowance.revision,
                        limit,
                        spent: allowance.spent,
                        held: allowance.held,
                        expires: Instant::now() + Duration::from_secs(90),
                    },
                );
                Ok(
                    json!({"token":token,"limit":limit,"spent":allowance.spent,"held":allowance.held,"remaining":limit.saturating_sub(allowance.spent+allowance.held),"coins":wallet["coins"],"revision":allowance.revision,"server":scope.server,"accountId":account_id,"accountName":account["name"],"sessionId":scope.session,"build":scope.descriptor(),"expiresIn":90}),
                )
            }
            GRANT_CONFIRM => {
                let view = invocation.view.ok_or_else(|| {
                    fail(
                        "OWNER_UI_REQUIRED",
                        "Use the desktop allowance confirmation.",
                    )
                })?;
                let grant = self.0.generations.grants.lock().unwrap().remove(string(params, "token")?).filter(|q| q.owner == invocation.owner && q.credential == invocation.credential && q.view == view && q.scope == scope.purse && q.expires > Instant::now())
                    .ok_or_else(|| fail("QUOTE_EXPIRED", "The allowance review expired or its chat/account changed. Review it again."))?;
                wallet::read(&self.0.client, invocation.server).await?;
                self.generation_scope(&invocation, account_id, params)
                    .await?;
                if grant.expires <= Instant::now() {
                    return Err(fail(
                        "QUOTE_EXPIRED",
                        "The allowance review expired. Review it again.",
                    ));
                }
                invocation.check(self, &scope)?;
                #[cfg(any(unix, windows))]
                let _build_lease = if let Some(funding) = &scope.funding {
                    Some(
                        funding
                            .lease()
                            .await
                            .map_err(|e| fail("BUILD_ALLOWANCE_UNAVAILABLE", &e))?,
                    )
                } else {
                    None
                };
                #[cfg(any(unix, windows))]
                let _dispatch_guard = scope
                    .funding
                    .as_ref()
                    .map(|funding| funding.dispatch_guard());
                let set_limit = || {
                    self.0.generations.journal.set_limit(
                    &scope, grant.revision, grant.limit,
                    &digest(invocation.credential.as_bytes()),
                    |current| {
                        if grant.expires <= Instant::now() {
                            return Err(fail("QUOTE_EXPIRED", "The allowance review expired. Review it again."));
                        }
                        if current.spent != grant.spent || current.held != grant.held {
                            return Err(fail("ALLOWANCE_CHANGED", "Spending or pending holds changed during the review. Review the allowance again."));
                        }
                        invocation.check_without_manager(self, &scope)
                    },
                ).map(|_|())
                };
                if scope.build.is_none() {
                    if let Some(inputs) = &self.0.inputs {
                        inputs.standing(&scope.session, set_limit)?;
                    } else {
                        set_limit()?;
                    }
                } else {
                    set_limit()?;
                }
                self.allowance_answer(&scope, invocation.credential)
            }
            "generation.submit" => {
                if let Some(input) = &scope.input {
                    input.check()?;
                }
                if params
                    .get("expectedAccountId")
                    .is_some_and(|expected| expected.as_str() != Some(account_id))
                {
                    return Err(fail(
                        "ACCOUNT_CHANGED",
                        "The reviewed Gear Zero account changed. Review again.",
                    ));
                }
                if let Some(expected) = params.get("expectedFunding") {
                    let current = if let Some(id) = scope.purse.automatic {
                        json!({"automaticId":id})
                    } else if let Some(id) = scope.purse.message {
                        json!({"messageId":id})
                    } else {
                        json!({"originalFinite":true})
                    };
                    if expected != &current {
                        return Err(fail(
                            "ALLOWANCE_CHANGED",
                            "The reviewed generation funding changed. Review again.",
                        ));
                    }
                }
                crate::toolbox_custody::check(Path::new(&scope.cwd), params)?;
                let (id, mut body, expected_cost) = operations::input(params)?;
                let operation = body["operation"].as_str().unwrap().to_owned();
                let local = operations::local_input(Path::new(&scope.cwd), params, &operation)?;
                let references = operations::local_references(Path::new(&scope.cwd), params)?;
                let tripo_gated = is_tripo_coin_gated(&operation, params);
                let mut fingerprint_body = body.clone();
                if tripo_gated && params.get("tripoException").is_some() {
                    fingerprint_body["tripoException"] = params["tripoException"].clone();
                }
                if let Some(local) = &local {
                    fingerprint_body["localInput"] =
                        json!({"path":local.path,"sha256":local.sha256});
                }
                let fingerprint =
                    digest(&serde_json::to_vec(&json!([fingerprint_body, expected_cost])).unwrap());
                if let Some(prior) = self.0.generations.journal.prior(&scope, id, &fingerprint)? {
                    return Ok(
                        json!({"request":prior,"replayed":false,"retained":true,"state":self.allowance_answer(&scope, invocation.credential)?}),
                    );
                }
                let view = self.0.generations.journal.view(&scope)?;
                if view.authorization.as_deref()
                    != Some(digest(invocation.credential.as_bytes()).as_str())
                {
                    return Err(fail("ALLOWANCE_REQUIRED", "Review a finite allowance for this budget and current account login before generating."));
                }
                if tripo_gated {
                    if let Some(bus) = self.0.tripo_bus.as_ref() {
                        if let Err((code, message, _)) = crate::check_tripo_coin_gate(
                            bus,
                            params,
                            invocation.server,
                            account_id,
                            &invocation.call.context,
                        )
                        .await
                        {
                            return Err(fail(&code, &message));
                        }
                    }
                }
                let (wallet, price) = self
                    .generation_price(invocation.server, &operation, &body["parameters"])
                    .await?;
                if price != expected_cost {
                    return Err(fail(
                        "PRICE_CHANGED",
                        "The generation price changed. Read the current quote before submitting.",
                    ));
                }
                if wallet["coins"].as_u64().unwrap() < price {
                    return Err(fail(
                        "NOT_ENOUGH_COINS",
                        "The Gear Zero balance does not cover this generation.",
                    ));
                }
                self.generation_scope(&invocation, account_id, params)
                    .await?;
                #[cfg(any(unix, windows))]
                let reserve_lease = if let Some(funding) = &scope.funding {
                    Some(
                        funding
                            .lease()
                            .await
                            .map_err(|e| fail("BUILD_ALLOWANCE_UNAVAILABLE", &e))?,
                    )
                } else {
                    None
                };
                let pending = {
                    let _standing_guard = scope
                        .standing
                        .as_ref()
                        .map(|standing| standing.guard())
                        .transpose()?;
                    let _input_guard = scope
                        .input
                        .as_ref()
                        .map(|input| input.guard())
                        .transpose()?;
                    self.0.generations.journal.reserve_automatic(
                        &scope,
                        allowance::Request {
                            purse: scope.key(),
                            request_id: id.into(),
                            fingerprint,
                            revision: view.revision,
                            cost: price,
                            policy: wallet["policyRevision"].as_u64().unwrap(),
                            phase: allowance::Phase::Reserved,
                            prepared_at: crate::timestamps::format_utc_rfc3339(
                                time::UtcDateTime::now(),
                            ),
                            job_id: None,
                            status: "reserved".into(),
                            asset_id: None,
                        },
                        wallet["coins"].as_u64().unwrap(),
                        scope.automatic.as_ref(),
                    )?
                };
                #[cfg(any(unix, windows))]
                drop(reserve_lease);
                let mut uploads = Vec::new();
                if let Some(local) = local {
                    uploads.push((None, local));
                }
                uploads.extend(
                    references
                        .into_iter()
                        .map(|(index, file)| (Some(index), file)),
                );
                for (reference_index, local) in uploads {
                    // An input upload cannot charge for generation. Only a still-Reserved
                    // entry may be cancelled if upload fails; a paid POST never follows it.
                    if let Err(error) = invocation
                        .check(self, &scope)
                        .and_then(|()| scope.input.as_ref().map_or(Ok(()), |input| input.check()))
                        .and_then(|()| crate::toolbox_custody::check(Path::new(&scope.cwd), params))
                    {
                        let _ = self
                            .0
                            .generations
                            .journal
                            .cancel_before_dispatch(&scope, id);
                        return Err(error);
                    }
                    let uploaded = self
                        .0
                        .client
                        .bytes(
                            invocation.server,
                            "POST",
                            &format!("/asset-generations/inputs?format={}", local.format),
                            Some(local.bytes),
                            false,
                            true,
                        )
                        .await;
                    let uploaded = uploaded
                        .and_then(|bytes| {
                            serde_json::from_slice::<Value>(&bytes).map_err(|_| {
                                fail("SERVER_RESPONSE", "Invalid input upload answer.")
                            })
                        })
                        .and_then(|value| {
                            value["inputId"]
                                .as_str()
                                .filter(|id| allowance::resource_id(id, "geninput_"))
                                .map(str::to_owned)
                                .ok_or_else(|| {
                                    fail("SERVER_RESPONSE", "Invalid input upload identity.")
                                })
                        });
                    match uploaded {
                        Ok(id) => {
                            if let Some(index) = reference_index {
                                body["references"][index] =
                                    json!({"view":body["references"][index]["view"],"inputId":id});
                            } else {
                                body["inputId"] = json!(id);
                            }
                        }
                        Err(error) => {
                            let _ = self
                                .0
                                .generations
                                .journal
                                .cancel_before_dispatch(&scope, id);
                            return Err(error);
                        }
                    }
                }
                #[cfg(any(unix, windows))]
                let _build_lease = if let Some(funding) = &scope.funding {
                    match funding.lease().await {
                        Ok(lease) => Some(lease),
                        Err(error) => {
                            let _ = self
                                .0
                                .generations
                                .journal
                                .cancel_before_dispatch(&scope, id);
                            return Err(fail("BUILD_ALLOWANCE_UNAVAILABLE", &error));
                        }
                    }
                } else {
                    None
                };
                #[cfg(any(unix, windows))]
                let dispatch_guard = scope
                    .funding
                    .as_ref()
                    .map(|funding| funding.dispatch_guard());
                let dispatch = (|| {
                    invocation.check(self, &scope)?;
                    let standing_guard = scope
                        .standing
                        .as_ref()
                        .map(|standing| standing.guard())
                        .transpose()?;
                    let input_guard = scope
                        .input
                        .as_ref()
                        .map(|input| input.guard())
                        .transpose()?;
                    self.0.generations.journal.dispatch_automatic(
                        &scope,
                        id,
                        scope.automatic.as_ref(),
                        || {
                            if let Some(guard) = &standing_guard {
                                guard.check()?;
                            }
                            if let Some(guard) = &input_guard {
                                guard.check()?;
                            }
                            invocation.check_without_manager(self, &scope)?;
                            crate::toolbox_custody::check(Path::new(&scope.cwd), params)
                        },
                    )
                })();
                #[cfg(any(unix, windows))]
                drop(dispatch_guard);
                if let Err(error) = dispatch {
                    // Only a still-Reserved entry may be released; a flush error may already
                    // have persisted Dispatched and must conservatively keep its hold.
                    let _ = self
                        .0
                        .generations
                        .journal
                        .cancel_before_dispatch(&scope, id);
                    return Err(error);
                }
                body["requestId"] = json!(id);
                body["expectedCoinCost"] = json!(price);
                let value = self
                    .0
                    .client
                    .api(
                        invocation.server,
                        "POST",
                        "/asset-generations",
                        Some(body),
                        true,
                    )
                    .await
                    .map_err(|_| uncertain())?;
                let (job, cost, status, asset) = job_fields(&value, &pending)?;
                let request = self.0.generations.journal.settle(
                    &scope,
                    id,
                    allowance::Settlement {
                        job,
                        cost,
                        status,
                        asset,
                        refunded: false,
                    },
                )?;
                invocation.check(self, &scope)?;
                Ok(
                    json!({"request":request,"job":operations::job_summary(&value),"retained":false,"state":self.allowance_answer(&scope, invocation.credential)?}),
                )
            }
            "generation.job" => {
                let id = string(params, "requestId")?;
                let view = self.0.generations.journal.view(&scope)?;
                let request = view
                    .requests
                    .iter()
                    .find(|r| r.request_id == id)
                    .ok_or_else(|| {
                        fail(
                            "REQUEST_UNKNOWN",
                            "That request is not retained for this budget/account. No job was read.",
                        )
                    })?;
                let Some(job) = request.job_id.as_deref() else {
                    return Ok(
                        json!({"request":request,"unresolved":true,"state":self.allowance_answer(&scope, invocation.credential)?}),
                    );
                };
                let value = self
                    .0
                    .client
                    .api(
                        invocation.server,
                        "GET",
                        &format!("/asset-generations/{job}"),
                        None,
                        true,
                    )
                    .await?;
                invocation.check(self, &scope)?;
                let (returned_job, cost, status, asset) = job_fields(&value, request)?;
                if returned_job != job {
                    return Err(uncertain());
                }
                let request = self.0.generations.journal.settle(
                    &scope,
                    id,
                    allowance::Settlement {
                        job: returned_job,
                        cost,
                        status,
                        asset,
                        refunded: value["coinsRefunded"] == true,
                    },
                )?;
                Ok(
                    json!({"request":request,"job":operations::job_summary(&value),"state":self.allowance_answer(&scope, invocation.credential)?}),
                )
            }
            _ => Err(fail("UNKNOWN_METHOD", "Unknown generation operation.")),
        }
    }
}
