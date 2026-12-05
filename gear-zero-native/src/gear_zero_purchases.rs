//! Purchase orchestration for the local owner library router.
use super::*;
use crate::gear_zero_wallet as wallet;

struct Quote {
    owner: String,
    server: String,
    credential: String,
    view: u64,
    account: String,
    asset: String,
    fingerprint: String,
    cost: u64,
    expires: Instant,
}
pub(super) struct PurchaseScope<'a> {
    pub server: &'a str,
    pub credential: &'a str,
    pub owner: &'a str,
    pub view: u64,
    pub generation: u64,
}
#[derive(Default)]
pub(super) struct Purchases {
    quotes: Mutex<HashMap<String, Quote>>,
    gate: tokio::sync::Mutex<()>,
}
impl Purchases {
    pub(super) fn forget_owner(&self, owner: &str) {
        self.quotes
            .lock()
            .unwrap()
            .retain(|_, quote| quote.owner != owner);
    }
    pub(super) fn forget_connection(&self, prefix: &str) {
        self.quotes
            .lock()
            .unwrap()
            .retain(|_, quote| !quote.owner.starts_with(prefix));
    }
    pub(super) fn clear(&self) {
        self.quotes.lock().unwrap().clear();
    }
}
fn fingerprint(meta: &Value) -> String {
    digest(
        serde_json::to_string(&json!([
            meta["assetId"],
            meta["sha256"],
            meta["downloadCoinCost"],
            meta["reuseEnabled"]
        ]))
        .unwrap()
        .as_bytes(),
    )
}
fn price(meta: &Value) -> Result<u64> {
    if meta["reuseEnabled"] != true {
        return Err(fail("REUSE_PAUSED", "Asset reuse is paused."));
    }
    wallet::coins(&meta["downloadCoinCost"]).ok_or_else(|| {
        fail(
            "PRICE_UNAVAILABLE",
            "Gear Zero did not provide a valid download price.",
        )
    })
}
impl Router {
    pub(super) async fn coins_answer(
        &self,
        server: &str,
        account: &Value,
        method: &str,
    ) -> Result<Value> {
        wallet::require_billing(account)?;
        match method {
            "wallet.read" => wallet::read(&self.0.client, server).await,
            "wallet.ledger" => wallet::ledger(
                &self
                    .0
                    .client
                    .api(server, "GET", "/wallet/ledger", None, true)
                    .await?,
            ),
            _ => Err(fail("UNKNOWN_METHOD", "Unknown wallet operation.")),
        }
    }
    pub(super) async fn purchase_quote(
        &self,
        scope: PurchaseScope<'_>,
        params: &Value,
    ) -> Result<Value> {
        let PurchaseScope {
            server,
            credential,
            owner,
            view,
            generation,
        } = scope;
        let account = self.access(server, false).await?;
        let account_id = wallet::require_billing(&account)?;
        let id = asset_id(params)?;
        let meta = self.detail(server, id).await?;
        let cost = price(&meta)?;
        if cost > 0 {
            wallet::check_unsubmitted(
                &self.0.client.state_dir,
                &wallet::scope(server, account_id, id),
            )?;
        }
        let balance = wallet::read(&self.0.client, server).await?;
        if balance["coins"].as_u64().unwrap() < cost {
            return Err(fail(
                "NOT_ENOUGH_COINS",
                "Your Gear Zero balance does not cover this purchase.",
            ));
        }
        self.check(generation, owner, view)?;
        self.same_credential(server, credential)?;
        let token = uuid::Uuid::new_v4().simple().to_string();
        let mut quotes = self.0.purchases.quotes.lock().unwrap();
        quotes.retain(|_, quote| quote.expires > Instant::now() && quote.owner != owner);
        if quotes.len() >= 64 {
            return Err(fail("BUSY", "Purchase review is busy. Please retry."));
        }
        quotes.insert(
            token.clone(),
            Quote {
                owner: owner.into(),
                server: server.into(),
                credential: credential.into(),
                view,
                account: account_id.into(),
                asset: id.into(),
                fingerprint: fingerprint(&meta),
                cost,
                expires: Instant::now() + Duration::from_secs(90),
            },
        );
        Ok(
            json!({"token":token,"assetId":id,"cost":cost,"coins":balance["coins"],"server":server,"accountId":account_id,"accountName":account["name"],"expiresIn":90}),
        )
    }
    pub(super) async fn purchase_confirm(
        &self,
        scope: PurchaseScope<'_>,
        params: &Value,
    ) -> Result<Value> {
        let PurchaseScope {
            server,
            credential,
            owner,
            view,
            generation,
        } = scope;
        let token = string(params, "token")?;
        let quote = self
            .0
            .purchases
            .quotes
            .lock()
            .unwrap()
            .remove(token)
            .filter(|q| {
                q.owner == owner
                    && q.server == server
                    && q.credential == credential
                    && q.view == view
                    && q.expires > Instant::now()
            })
            .ok_or_else(|| {
                fail(
                    "QUOTE_EXPIRED",
                    "Purchase review expired. Review the current price again.",
                )
            })?;
        // Serialize submissions and prevent a shared account change across the paid request.
        let _purchase = self
            .0
            .purchases
            .gate
            .try_lock()
            .map_err(|_| fail("BUSY", "Another purchase is being checked. Please retry."))?;
        let _auth = self.0.auth_lock.lock().await;
        self.check(generation, owner, view)?;
        self.same_credential(server, credential)?;
        let account = self.access(server, false).await?;
        if wallet::require_billing(&account)? != quote.account {
            return Err(fail(
                "ACCOUNT_CHANGED",
                "The account changed. Review this purchase again.",
            ));
        }
        let meta = self.detail(server, &quote.asset).await?;
        let cost = price(&meta)?;
        if cost == 0 {
            self.check(generation, owner, view)?;
            self.same_credential(server, credential)?;
            return Ok(
                json!({"assetId":quote.asset,"charged":0,"alreadyOwned":true,"reconciled":true}),
            );
        }
        if cost != quote.cost || fingerprint(&meta) != quote.fingerprint {
            return Err(fail(
                "PRICE_CHANGED",
                "The asset or price changed. Review it again before buying.",
            ));
        }
        let balance = wallet::read(&self.0.client, server).await?;
        if balance["coins"].as_u64().unwrap() < cost {
            return Err(fail(
                "NOT_ENOUGH_COINS",
                "Your Gear Zero balance does not cover this purchase.",
            ));
        }
        self.check(generation, owner, view)?;
        self.same_credential(server, credential)?;
        if quote.expires <= Instant::now() {
            return Err(fail(
                "QUOTE_EXPIRED",
                "Purchase review expired. Review the current price again.",
            ));
        }
        let scope = wallet::scope(server, &quote.account, &quote.asset);
        wallet::reserve(
            &self.0.client.state_dir,
            &scope,
            &json!({"server":server,"accountId":quote.account,"assetId":quote.asset,"expectedCoinCost":cost,"preparedAt":crate::timestamps::format_utc_rfc3339(time::UtcDateTime::now())}),
        )?;
        self.check(generation, owner, view)?;
        self.same_credential(server, credential)?;
        if quote.expires <= Instant::now() {
            return Err(fail(
                "QUOTE_EXPIRED",
                "Purchase review expired during storage. Nothing was submitted. The retained intent prevents a retry; check Gear Zero ownership.",
            ));
        }
        let answer = self
            .0
            .client
            .api(
                server,
                "POST",
                &format!("/generated-assets/{}/purchase", quote.asset),
                Some(json!({"expectedCoinCost":cost})),
                true,
            )
            .await
            .map_err(|_| wallet::uncertain())?;
        let charged = wallet::coins(&answer["charged"]).filter(|n| *n == 0 || *n == cost);
        if answer["assetId"] != quote.asset || charged.is_none() {
            return Err(wallet::uncertain());
        }
        // The account action remains completed even if the panel closed during the request.
        Ok(
            json!({"assetId":quote.asset,"charged":charged,"alreadyOwned":charged==Some(0),"reconciled":false}),
        )
    }
}

#[cfg(test)]
#[path = "gear_zero_purchases_tests.rs"]
mod tests;
