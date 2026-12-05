//! Reserved native host routes. No frame/model method can forward these names.
use super::*;
use crate::{gear_zero_allowance as allowance, gear_zero_input as input};
use cadre_daemon::input_provenance::InputBinding;
use cadre_protocol::generated::{SessionInput, Viewer};
pub(super) const STATUS: &str = "cadre-plugin-bridge.gearZero.message.status";
pub(super) const QUOTE: &str = "cadre-plugin-bridge.gearZero.message.quote";
pub(super) const CONFIRM: &str = "cadre-plugin-bridge.gearZero.message.confirm";
pub(super) const REVOKE: &str = "cadre-plugin-bridge.gearZero.message.revoke";
pub(super) fn is_host(method: &str) -> bool {
    matches!(method, STATUS | QUOTE | CONFIRM | REVOKE)
}
enum Kind {
    Send(SessionInput),
    Spoken {
        funding: input::Funding,
        words: String,
    },
}
pub(super) struct Review {
    pub(super) owner: String,
    scope: allowance::Scope,
    binding: InputBinding,
    credential: String,
    limit: u64,
    revision: u64,
    spent: u64,
    held: u64,
    expires: Instant,
    kind: Kind,
}
impl Router {
    pub(super) async fn input_answer(
        &self,
        call: &PluginCall,
        ctx: Arc<dyn ReplyContext>,
        generation: u64,
    ) -> Result<Value> {
        if !is_host(&call.method)
            || call.plugin_id != PLUGIN_ID
            || call.contribution_id != "cadre.gear-zero-assets.editor"
            || ctx.agent_session().is_some()
            || is_relay_connection(ctx.connection_id())
            || !cfg!(any(target_os = "macos", windows))
            || self.0.authorizer.role_of(&requester_of(ctx.as_ref())) != Some(Role::Owner)
        {
            return Err(fail(
                "OWNER_UI_REQUIRED",
                "Message reviews require this machine's local owner interface.",
            ));
        }
        let check = || {
            if self.0.enabled.load(Ordering::SeqCst) && self.generation() == generation {
                Ok(())
            } else {
                Err(fail("PLUGIN_DISABLED", "Gear Zero Assets is disabled."))
            }
        };
        check()?;
        let inputs = self.0.inputs.as_ref().ok_or_else(|| {
            fail(
                "MESSAGE_ALLOWANCE_UNAVAILABLE",
                "Native message funding is unavailable.",
            )
        })?;
        let manager = self.0.input_manager.as_ref().ok_or_else(|| {
            fail(
                "MESSAGE_ALLOWANCE_UNAVAILABLE",
                "Native input is unavailable.",
            )
        })?;
        let session = call
            .context
            .session_id
            .as_deref()
            .filter(|s| !s.is_empty() && s.len() <= 256)
            .ok_or_else(|| fail("SESSION_REQUIRED", "Open an SDK chat."))?;
        let workspace = self
            .0
            .authorizer
            .resolve_context(&call.context, &requester_of(ctx.as_ref()), FsAccess::Write)
            .await?;
        let root = Path::new(&workspace.root)
            .canonicalize()
            .map_err(|_| fail("WORKSPACE_CHANGED", "The project is unavailable."))?;
        let root = root
            .to_str()
            .filter(|s| s.len() <= 4096)
            .ok_or_else(|| fail("WORKSPACE_CHANGED", "The project path is unsupported."))?;
        let who = ctx
            .identity()
            .ok_or_else(|| fail("OWNER_UI_REQUIRED", "Reconnect as the local owner."))?;
        #[cfg(any(unix, windows))]
        if let Some(builds) = &self.0.builds {
            if builds
                .funding(
                    Path::new(root),
                    Some(session),
                    &who.user_id,
                    &call.context.machine_id,
                    None,
                )
                .map_err(|e| fail("BUILD_ALLOWANCE_UNAVAILABLE", &e))?
                .is_some()
            {
                return Err(fail(
                    "BUILD_ALLOWANCE_REQUIRED",
                    "Build workers use only their native build purse.",
                ));
            }
        }
        let params = call
            .params
            .as_ref()
            .ok_or_else(|| fail("INVALID_PARAMS", "Missing message parameters."))?;
        let owner = format!(
            "{}:{}",
            ctx.connection_id(),
            serde_json::to_string(&call.context).unwrap()
        );
        if call.method == STATUS {
            let mut state = inputs.state(session);
            let server = self.0.client.server_for(params)?;
            let authorization = self
                .0
                .client
                .secret(&server, "token")
                .map(|token| digest(token.as_bytes()));
            state["automaticEnabled"] =
                json!(self
                    .0
                    .generations
                    .journal
                    .automatic()?
                    .iter()
                    .any(|p| p.server == server
                        && p.enabled
                        && authorization.as_deref() == Some(p.authorization.as_str())));
            if let Some(id) = state["acceptedReceipt"]
                .as_str()
                .and_then(|s| uuid::Uuid::parse_str(s).ok())
            {
                let receipt = inputs.receipt(id)?;
                if receipt.scope.root == root
                    && receipt.owner == who.user_id
                    && receipt.machine == call.context.machine_id
                {
                    state["receipt"] = json!({"id":receipt.id,"text":receipt.text,"status":receipt.status,"limit":receipt.limit,"accountId":receipt.scope.account,"server":receipt.scope.server});
                    let mut allowance = inputs.journal.view(&receipt.scope)?;
                    allowance.requests.clear();
                    state["allowance"] = serde_json::to_value(allowance)
                        .map_err(|_| fail("SERVER_RESPONSE", "Invalid allowance."))?;
                }
            }
            check()?;
            return Ok(state);
        }
        if call.method == REVOKE {
            let id = uuid::Uuid::parse_str(string(params, "receiptId")?)
                .map_err(|_| fail("INVALID_PARAMS", "Choose a retained receipt."))?;
            let r = inputs.receipt(id)?;
            if r.scope.session != session
                || r.scope.root != root
                || r.owner != who.user_id
                || r.machine != call.context.machine_id
            {
                return Err(fail("REQUEST_CHANGED", "The receipt scope changed."));
            }
            inputs.revoke(id, || inputs.journal.revoke(&r.scope).map(|_| ()))?;
            return Ok(json!({"revoked":true}));
        }
        let _auth = self.0.auth_lock.lock().await;
        let server = self.0.client.server_for(params)?;
        let credential = self.0.client.secret(&server, "token").ok_or_else(|| {
            fail(
                "LOGIN_REQUIRED",
                "Connect Gear Zero before using message funding.",
            )
        })?;
        let account = self.generation_account(&server, false).await?;
        let account_id = crate::gear_zero_wallet::require_billing(&account)?;
        let binding = manager
            .native_input_binding(session)
            .ok_or_else(|| fail("SESSION_ENDED", "The native SDK session is unavailable."))?;
        self.0
            .authorizer
            .check_session_root(session, &requester_of(ctx.as_ref()), root)?;
        check()?;
        self.same_credential(&server, &credential)?;
        if call.method == QUOTE {
            let spoken = params.get("words").is_some();
            let limit = match params.get("limit") {
                None if spoken => 50,
                Some(value) => crate::gear_zero_wallet::coins(value)
                    .filter(|n| *n <= 200)
                    .ok_or_else(|| fail("INVALID_PARAMS", "Choose 0 to 200 coins."))?,
                None => 0,
            };
            let (scope, kind, text, words) = if spoken {
                let words = string(params, "words")?;
                let funding = inputs.review(session, words)?;
                let r = inputs.receipt(funding.id())?;
                if r.scope.root != root
                    || r.scope.server != server
                    || r.scope.account != account_id
                    || r.owner != who.user_id
                    || r.machine != call.context.machine_id
                {
                    return Err(fail(
                        "REQUEST_CHANGED",
                        "The accepted words belong to another account or project.",
                    ));
                }
                (
                    r.scope,
                    Kind::Spoken {
                        funding,
                        words: words.into(),
                    },
                    r.text,
                    Some(words.to_owned()),
                )
            } else {
                let text = params["text"]
                    .as_str()
                    .filter(|text| !text.is_empty())
                    .ok_or_else(|| fail("INVALID_PARAMS", "Choose exact SDK text."))?;
                if text.len() > 32768 {
                    return Err(fail(
                        "INVALID_PARAMS",
                        "Reviewed text is limited to 32 KiB.",
                    ));
                }
                let id = uuid::Uuid::new_v4();
                let scope = allowance::Scope {
                    server: server.clone(),
                    account: account_id.into(),
                    session: session.into(),
                    root: root.into(),
                    build: None,
                    message: Some(id),
                    automatic: None,
                };
                let command = SessionInput {
                    r#type: SessionInput::TYPE.into(),
                    session_id: session.into(),
                    user_id: who.user_id.clone(),
                    text: text.into(),
                    client_msg_id: uuid::Uuid::new_v4().to_string(),
                    mentions: Vec::new(),
                    plugin_origin: None,
                    queue_when_busy: true,
                    steer: params["steer"] == true,
                    effort: params
                        .get("effort")
                        .map(|value| serde_json::from_value(value.clone()))
                        .transpose()
                        .map_err(|_| fail("INVALID_PARAMS", "Invalid effort."))?,
                    reply_language: params
                        .get("replyLanguage")
                        .and_then(Value::as_str)
                        .filter(|s| s.len() <= 256)
                        .map(str::to_owned),
                };
                (scope, Kind::Send(command), text.to_owned(), None)
            };
            let view = inputs.journal.view(&scope)?;
            let wallet = crate::gear_zero_wallet::read(&self.0.client, &server).await?;
            check()?;
            self.same_credential(&server, &credential)?;
            if manager.native_input_binding(session).as_ref() != Some(&binding) {
                return Err(fail(
                    "SESSION_ENDED",
                    "The native session changed during review.",
                ));
            }
            let token = uuid::Uuid::new_v4().simple().to_string();
            let mut reviews = self.0.input_reviews.lock().unwrap();
            reviews.retain(|_, r| r.expires > Instant::now() && r.owner != owner);
            if reviews.len() >= 64 {
                return Err(fail("BUSY", "Too many pending message reviews."));
            }
            reviews.insert(
                token.clone(),
                Review {
                    owner,
                    scope,
                    binding,
                    credential,
                    limit,
                    revision: view.revision,
                    spent: view.spent,
                    held: view.held,
                    expires: Instant::now() + Duration::from_secs(300),
                    kind,
                },
            );
            return Ok(
                json!({"token":token,"sessionId":session,"project":cadre_fs::paths::strip_verbatim(root),"machineId":call.context.machine_id,"text":text,"words":words,"limit":limit,"spent":view.spent,"held":view.held,"remaining":limit.saturating_sub(view.spent+view.held),"coins":wallet["coins"],"accountId":account_id,"accountName":account["name"],"server":server,"kind":if spoken{"spoken"}else{"send"}}),
            );
        }
        let review = self
            .0
            .input_reviews
            .lock()
            .unwrap()
            .remove(string(params, "token")?)
            .filter(|r| {
                r.owner == owner
                    && r.scope.session == session
                    && r.scope.root == root
                    && r.scope.server == server
                    && r.scope.account == account_id
                    && r.credential == credential
                    && r.binding == binding
                    && r.expires > Instant::now()
            })
            .ok_or_else(|| {
                fail(
                    "QUOTE_EXPIRED",
                    "The message review expired or its account/session changed. Review again.",
                )
            })?;
        crate::gear_zero_wallet::read(&self.0.client, &server).await?;
        check()?;
        self.same_credential(&server, &credential)?;
        if manager.native_input_binding(session).as_ref() != Some(&binding)
            || review.expires <= Instant::now()
        {
            return Err(fail("QUOTE_EXPIRED", "The native message review expired."));
        }
        self.0
            .authorizer
            .check_session_root(session, &requester_of(ctx.as_ref()), root)?;
        match review.kind {
            Kind::Spoken { funding, words } => {
                let current = inputs.review(session, &words)?;
                if current.id() != funding.id() {
                    return Err(fail("REQUEST_CHANGED", "A newer message was accepted."));
                }
                inputs.approve(&funding, || {
                    inputs
                        .journal
                        .set_limit(
                            &review.scope,
                            review.revision,
                            review.limit,
                            &digest(credential.as_bytes()),
                            |view| {
                                check()?;
                                self.same_credential(&server, &credential)?;
                                if view.spent != review.spent || view.held != review.held {
                                    return Err(fail(
                                        "ALLOWANCE_CHANGED",
                                        "Spending changed during review.",
                                    ));
                                }
                                Ok(())
                            },
                        )
                        .map(|_| ())
                })?;
                let mut allowance = inputs.journal.view(&review.scope)?;
                allowance.requests.clear();
                Ok(json!({"granted":true,"receiptId":funding.id(),"allowance":allowance}))
            }
            Kind::Send(command) => {
                let id = review.scope.message.unwrap();
                inputs.pending(
                    input::Receipt {
                        id,
                        runtime: uuid::Uuid::nil(),
                        plugin_generation: generation,
                        epoch: binding.epoch,
                        scope: review.scope,
                        owner: who.user_id.clone(),
                        machine: call.context.machine_id.clone(),
                        text: command.text.clone(),
                        sha256: String::new(),
                        authorization: digest(credential.as_bytes()),
                        limit: review.limit,
                        created: 0,
                        status: input::Status::Pending,
                        revoked: false,
                    },
                    &binding,
                )?;
                let seal = manager
                    .prepare_reviewed_input(session, &command.text, id)
                    .map_err(|e| fail("INPUT_CHANGED", &e))?;
                if seal.binding() != &binding {
                    return Err(fail(
                        "INPUT_CHANGED",
                        "The native session changed before submission.",
                    ));
                }
                let native = cadre_daemon::ReplyContext {
                    connection_id: ctx.connection_id().into(),
                    identity: Some(Viewer {
                        user_id: who.user_id.clone(),
                        name: who.name.clone(),
                        avatar: None,
                    }),
                    binding_id: None,
                    local: true,
                    reply: Arc::new(move |event| ctx.reply(event)),
                };
                drop(_auth);
                manager
                    .reviewed_input(command, &native, seal)
                    .await
                    .map_err(|e| fail("INPUT_CHANGED", &e))?;
                Ok(
                    json!({"submitted":true,"receiptId":id,"delivery":inputs.state(session),"notice":"Submitted or queued is not adapter acceptance. Message funding stays paused until durable native acceptance."}),
                )
            }
        }
    }
}
