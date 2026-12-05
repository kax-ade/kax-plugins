use super::{
    client::{escaped, identifier, Client},
    fail,
    vault::Vault,
    Result,
};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Kept {
    session: String,
    email: String,
    account: String,
}
struct Pending {
    flow: String,
    email: String,
    epoch: u64,
}
#[derive(Default)]
struct State {
    loaded: bool,
    kept: Option<Kept>,
    jwt: Option<(String, u64)>,
    pending: Option<Pending>,
}
#[derive(Clone)]
pub(super) struct Account {
    pub id: String,
    pub email: String,
    pub revision: String,
    pub jwt: String,
    pub epoch: u64,
    pub membership: Option<String>,
    pub credits: Option<u64>,
    pub expiring: Value,
}
impl Account {
    pub fn public(&self, keep_private: bool) -> bool {
        self.membership
            .as_deref()
            .is_some_and(|plan| plan.eq_ignore_ascii_case("basic") || !keep_private)
    }
    pub fn view(&self) -> Value {
        json!({"ready":self.credits != Some(0),"connected":true,"accountId":self.id,"email":self.email,"accountRevision":self.revision,"membership":self.membership,"credits":self.credits,"expiring":self.expiring,"creditPriceKnown":false,"readAt":super::now()})
    }
}
pub(super) struct Auth {
    pub client: Client,
    vault: Arc<dyn Vault>,
    state: tokio::sync::Mutex<State>,
    epoch: AtomicU64,
}
impl Auth {
    pub fn new(client: Client, vault: Arc<dyn Vault>) -> Self {
        Self {
            client,
            vault,
            state: tokio::sync::Mutex::new(State::default()),
            epoch: AtomicU64::new(0),
        }
    }
    pub fn invalidate(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
    }
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }
    pub fn current(&self, epoch: u64) -> Result<()> {
        if self.epoch.load(Ordering::SeqCst) == epoch {
            Ok(())
        } else {
            Err(fail(
                "TRIPO_ACCOUNT_CHANGED",
                "The Tripo account or connection changed. Review again.",
            ))
        }
    }
    async fn save(&self, kept: Option<&Kept>) -> Result<()> {
        let bytes = kept.map(|v| serde_json::to_vec(v).unwrap());
        let vault = self.vault.clone();
        tokio::task::spawn_blocking(move || vault.write(bytes.as_deref()))
            .await
            .map_err(|_| {
                fail(
                    "TRIPO_VAULT",
                    "Keychain did not complete the account operation.",
                )
            })?
    }
    pub async fn start(&self, email: &str) -> Result<Value> {
        if email.len() > 254
            || email.len() < 3
            || !email.contains('@')
            || email.chars().any(char::is_whitespace)
            || email.chars().any(char::is_control)
        {
            return Err(fail(
                "INVALID_PARAMS",
                "Enter a valid email address for your Tripo account.",
            ));
        }
        let epoch = self.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        let mut state = self.state.lock().await;
        state.pending = None;
        let flow = self
            .client
            .auth("GET", "/self-service/login/api", None, None)
            .await?;
        let flow = identifier(&flow["id"])
            .ok_or_else(|| {
                fail(
                    "TRIPO_RESPONSE",
                    "Tripo did not provide an email-code login flow.",
                )
            })?
            .to_owned();
        self.current(epoch)?;
        let answer = self
            .client
            .auth(
                "POST",
                &format!("/self-service/login?flow={}", escaped(&flow)),
                Some(json!({"method":"code","identifier":email})),
                None,
            )
            .await?;
        self.current(epoch)?;
        if answer["state"] != "sent_email" {
            return Err(fail(
                "TRIPO_RESPONSE",
                "Tripo did not confirm sending an email code.",
            ));
        }
        state.pending = Some(Pending {
            flow,
            email: email.into(),
            epoch,
        });
        Ok(json!({"sent":true,"email":email}))
    }
    pub async fn finish(&self, code: &str) -> Result<Value> {
        if code.len() != 6 || !code.bytes().all(|c| c.is_ascii_digit()) {
            return Err(fail(
                "INVALID_PARAMS",
                "Enter the six-digit code Tripo emailed you.",
            ));
        }
        let mut state = self.state.lock().await;
        let pending = state
            .pending
            .as_ref()
            .ok_or_else(|| fail("TRIPO_CODE_EXPIRED", "Request a new email code first."))?;
        let epoch = pending.epoch;
        self.current(epoch)?;
        let email = pending.email.clone();
        let answer = self
            .client
            .auth(
                "POST",
                &format!("/self-service/login?flow={}", escaped(&pending.flow)),
                Some(json!({"method":"code","identifier":email,"code":code})),
                None,
            )
            .await?;
        self.current(epoch)?;
        let session = answer["session_token"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 16384)
            .ok_or_else(|| fail("TRIPO_RESPONSE", "Tripo did not provide a usable session."))?
            .to_owned();
        let who = self
            .client
            .auth(
                "GET",
                "/sessions/whoami?tokenize_as=default_jwt",
                None,
                Some(&session),
            )
            .await?;
        self.current(epoch)?;
        let account = identifier(&who["identity"]["id"])
            .ok_or_else(|| {
                fail(
                    "TRIPO_RESPONSE",
                    "Tripo did not identify the signed-in account.",
                )
            })?
            .to_owned();
        let jwt = jwt(&who)?;
        let kept = Kept {
            session,
            email,
            account: account.clone(),
        };
        self.save(Some(&kept)).await?;
        // Logout/disable can begin while Keychain is saving. Remove that stale session again.
        if let Err(error) = self.current(epoch) {
            self.save(None).await?;
            return Err(error);
        }
        state.kept = Some(kept);
        state.loaded = true;
        state.pending = None;
        state.jwt = Some(jwt);
        Ok(json!({"connected":true,"accountId":account}))
    }
    pub async fn logout(&self) -> Result<Value> {
        self.invalidate();
        let session = {
            let mut state = self.state.lock().await;
            if !state.loaded {
                let vault = self.vault.clone();
                let bytes = tokio::task::spawn_blocking(move || vault.read())
                    .await
                    .map_err(|_| {
                        fail(
                            "TRIPO_VAULT",
                            "Keychain did not complete the account operation.",
                        )
                    })??;
                state.kept = bytes.and_then(|b| serde_json::from_slice::<Kept>(&b).ok());
            }
            state.pending = None;
            state.jwt = None;
            state.loaded = true;
            let session = state.kept.take().map(|k| k.session);
            self.save(None).await?;
            session
        };
        if let Some(session) = session {
            let _ = self
                .client
                .auth(
                    "DELETE",
                    "/self-service/logout/api",
                    Some(json!({"session_token":session})),
                    None,
                )
                .await;
        }
        Ok(json!({"connected":false}))
    }
    async fn credential(&self) -> Result<(Kept, String, u64)> {
        let epoch = self.epoch.load(Ordering::SeqCst);
        let mut state = self.state.lock().await;
        self.current(epoch)?;
        if !state.loaded {
            let vault = self.vault.clone();
            let bytes = tokio::task::spawn_blocking(move || vault.read())
                .await
                .map_err(|_| {
                    fail(
                        "TRIPO_VAULT",
                        "Keychain did not complete the account operation.",
                    )
                })??;
            self.current(epoch)?;
            state.kept = bytes
                .map(|bytes| serde_json::from_slice::<Kept>(&bytes))
                .transpose()
                .map_err(|_| {
                    fail(
                        "TRIPO_VAULT",
                        "The stored Tripo session is invalid. Sign out before connecting again.",
                    )
                })?;
            if state.kept.as_ref().is_some_and(|k| {
                k.session.is_empty()
                    || k.session.len() > 16384
                    || k.email.len() > 254
                    || identifier(&json!(k.account)).is_none()
            }) {
                return Err(fail(
                    "TRIPO_VAULT",
                    "The stored Tripo session is invalid. Sign out before connecting again.",
                ));
            }
            state.loaded = true;
        }
        let kept = state.kept.clone().ok_or_else(|| {
            fail(
                "TRIPO_LOGIN_REQUIRED",
                "Connect your own Tripo Studio account first.",
            )
        })?;
        if state
            .jwt
            .as_ref()
            .is_none_or(|(_, expiry)| *expiry <= super::now() / 1000 + 300)
        {
            let who = match self
                .client
                .auth(
                    "GET",
                    "/sessions/whoami?tokenize_as=default_jwt",
                    None,
                    Some(&kept.session),
                )
                .await
            {
                Err(e) if e.code == "TRIPO_EXPIRED" => {
                    self.current(epoch)?;
                    state.kept = None;
                    state.jwt = None;
                    self.save(None).await?;
                    self.invalidate();
                    return Err(e);
                }
                other => other?,
            };
            self.current(epoch)?;
            if identifier(&who["identity"]["id"]) != Some(kept.account.as_str()) {
                return Err(fail(
                    "TRIPO_ACCOUNT_CHANGED",
                    "Tripo returned a different account. Sign out and reconnect.",
                ));
            }
            state.jwt = Some(jwt(&who)?);
        }
        self.current(epoch)?;
        Ok((kept, state.jwt.as_ref().unwrap().0.clone(), epoch))
    }
    pub async fn account(&self) -> Result<Account> {
        let mut account = self.identity().await?;
        let profile = self
            .client
            .api(&account.jwt, "GET", "/user/profile/payment", None)
            .await?;
        self.current(account.epoch)?;
        let plan = profile["subscription"]["type"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| profile["member"]["type"].as_str())
            .map(|s| s.trim().chars().take(40).collect());
        let number = |v: &Value| {
            v.as_f64()
                .filter(|v| v.is_finite() && *v >= 0. && *v <= u64::MAX as f64)
                .map(|v| v.floor() as u64)
        };
        account.membership = plan;
        account.credits = number(&profile["wallet"]["total_credit"]);
        account.expiring = json!({"credits":number(&profile["wallet"]["expiring_credit"]),"date":profile["wallet"]["expiring_date"].as_str().map(|s|s.chars().take(40).collect::<String>())});
        Ok(account)
    }
    pub async fn identity(&self) -> Result<Account> {
        let (kept, jwt, epoch) = self.credential().await?;
        Ok(Account {
            revision: super::digest(
                format!("{}:{}:{epoch}", kept.account, kept.session).as_bytes(),
            ),
            id: kept.account,
            email: kept.email,
            jwt,
            epoch,
            membership: None,
            credits: None,
            expiring: Value::Null,
        })
    }
}
fn jwt(who: &Value) -> Result<(String, u64)> {
    let invalid = || {
        fail(
            "TRIPO_RESPONSE",
            "Tripo did not provide a current account token.",
        )
    };
    let token = who["tokenized"]
        .as_str()
        .filter(|s| s.len() <= 16384)
        .ok_or_else(invalid)?;
    let data = token.split('.').nth(1).ok_or_else(invalid)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(data)
        .map_err(|_| invalid())?;
    let claims: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let expiry = claims["exp"]
        .as_u64()
        .filter(|v| *v > super::now() / 1000 + 5)
        .ok_or_else(invalid)?;
    Ok((token.into(), expiry))
}
