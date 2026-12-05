//! Settings-only owner opt-in. These reserved names are absent from frame and model vocabulary.
use super::*;
use crate::gear_zero_wallet as wallet;
pub(super) const STATUS: &str = "cadre-plugin-bridge.gearZero.automatic.status";
pub(super) const QUOTE: &str = "cadre-plugin-bridge.gearZero.automatic.quote";
pub(super) const CONFIRM: &str = "cadre-plugin-bridge.gearZero.automatic.confirm";
pub(super) const DISABLE: &str = "cadre-plugin-bridge.gearZero.automatic.disable";
pub(super) fn is_host(method: &str) -> bool {
    matches!(method, STATUS | QUOTE | CONFIRM | DISABLE)
}
pub(super) struct Review {
    pub(super) owner: String,
    server: String,
    account: String,
    authorization: String,
    revision: u64,
    generation: u64,
    expires: Instant,
}
impl Router {
    pub(super) async fn automatic_answer(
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
            || self.0.authorizer.role_of(&requester_of(ctx.as_ref())) != Some(Role::Owner)
            || ctx.identity().is_none()
        {
            return Err(fail(
                "OWNER_UI_REQUIRED",
                "Automatic spending requires this machine’s local owner Settings.",
            ));
        }
        if !cfg!(any(target_os = "macos", windows)) {
            return if call.method == STATUS {
                Ok(json!({"supported":false,"server":"","decisions":[]}))
            } else {
                Err(fail(
                    "LOCAL_MAC_REQUIRED",
                    "Automatic spending requires the local macOS or Windows desktop.",
                ))
            };
        }
        let check = || {
            if !ctx.invocation_active() {
                return Err(fail("CONNECTION_CLOSED", "The Settings connection closed."));
            }
            if self.0.enabled.load(Ordering::SeqCst) && self.generation() == generation {
                Ok(())
            } else {
                Err(fail("PLUGIN_DISABLED", "Gear Zero Assets is disabled."))
            }
        };
        check()?;
        let params = call
            .params
            .as_ref()
            .ok_or_else(|| fail("INVALID_PARAMS", "Missing Settings parameters."))?;
        let server = self.0.client.server_for(params)?;
        let owner = format!(
            "{}:{}",
            ctx.connection_id(),
            serde_json::to_string(&call.context).unwrap()
        );
        let policies = self.0.generations.journal.automatic()?;
        if call.method == DISABLE {
            let id = params["id"]
                .as_str()
                .and_then(|s| uuid::Uuid::parse_str(s).ok())
                .ok_or_else(|| {
                    fail(
                        "INVALID_PARAMS",
                        "Choose a retained automatic spending decision.",
                    )
                })?;
            let policy = policies
                .iter()
                .find(|p| p.id == id && p.server == server)
                .ok_or_else(|| {
                    fail(
                        "REQUEST_CHANGED",
                        "That Settings decision belongs to another environment.",
                    )
                })?;
            check()?;
            self.0.generations.journal.set_automatic(
                &server,
                &policy.account,
                &policy.authorization,
                policy.revision,
                false,
            )?;
            self.0
                .auto_reviews
                .lock()
                .unwrap()
                .retain(|_, r| r.server != server || r.account != policy.account);
            return Ok(json!({"disabled":true}));
        }
        let credential = self.0.client.secret(&server, "token");
        if call.method == STATUS {
            let authorization = credential.as_ref().map(|s| digest(s.as_bytes()));
            return Ok(
                json!({"supported":true,"server":server,"decisions":policies.iter().filter(|p|p.server == server).map(|p|json!({"id":p.id,"accountId":p.account,"enabled":p.enabled && authorization.as_deref() == Some(p.authorization.as_str()),"retainedEnabled":p.enabled,"revision":p.revision})).collect::<Vec<_>>()}),
            );
        }
        let credential = credential.ok_or_else(|| {
            fail(
                "LOGIN_REQUIRED",
                "Connect Gear Zero in Asset Library first.",
            )
        })?;
        let authorization = digest(credential.as_bytes());
        if call.method == CONFIRM {
            let token = string(params, "token")?;
            let review = self
                .0
                .auto_reviews
                .lock()
                .unwrap()
                .remove(token)
                .ok_or_else(|| {
                    fail(
                        "QUOTE_EXPIRED",
                        "Review automatic spending again in Settings.",
                    )
                })?;
            if review.owner != owner
                || review.server != server
                || review.authorization != authorization
                || review.generation != generation
                || review.expires <= Instant::now()
            {
                return Err(fail(
                    "QUOTE_EXPIRED",
                    "The Settings review expired or changed.",
                ));
            }
            self.same_credential(&server, &credential)?;
            check()?;
            let policy = self.0.generations.journal.set_automatic(
                &server,
                &review.account,
                &authorization,
                review.revision,
                true,
            )?;
            return Ok(
                json!({"enabled":true,"id":policy.id,"accountId":policy.account,"server":server}),
            );
        }
        let _auth = self.0.auth_lock.lock().await;
        let account = self.generation_account(&server, true).await?;
        let account_id = wallet::require_billing(&account)?;
        let balance = wallet::wallet(
            &self
                .0
                .client
                .api(&server, "GET", "/wallet", None, true)
                .await?,
        )?;
        self.same_credential(&server, &credential)?;
        check()?;
        let revision = self
            .0
            .generations
            .journal
            .automatic()?
            .iter()
            .find(|p| p.server == server && p.account == account_id)
            .map_or(0, |p| p.revision);
        let token = uuid::Uuid::new_v4().simple().to_string();
        let mut reviews = self.0.auto_reviews.lock().unwrap();
        reviews.retain(|_, r| r.expires > Instant::now() && r.owner != owner);
        if reviews.len() >= 32 {
            return Err(fail("BUSY", "Too many Settings reviews are open."));
        }
        reviews.insert(
            token.clone(),
            Review {
                owner,
                server: server.clone(),
                account: account_id.into(),
                authorization,
                revision,
                generation,
                expires: Instant::now() + Duration::from_secs(90),
            },
        );
        Ok(
            json!({"token":token,"accountId":account_id,"accountName":account["name"],"server":server,"coins":balance["coins"],"expiresIn":90}),
        )
    }
}
