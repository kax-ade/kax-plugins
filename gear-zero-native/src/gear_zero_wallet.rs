//! Server-owned coins and purchase intents. An uncertain POST is never replayed.
use crate::{
    asset_studio::StudioError,
    gear_zero_api::{digest, Client},
};
use serde_json::{json, Value};
use std::{io::Write, path::Path};

type Result<T> = std::result::Result<T, StudioError>;
const MAX_COINS: u64 = 9_007_199_254_740_991;
fn fail(code: &str, message: &str) -> StudioError {
    StudioError::new(code, message)
}
pub(crate) fn coins(value: &Value) -> Option<u64> {
    value.as_u64().filter(|n| *n <= MAX_COINS)
}
pub(crate) fn wallet(value: &Value) -> Result<Value> {
    let balance = coins(&value["coins"]);
    let revision = coins(&value["policyRevision"]);
    let prices = value["generationCoinCosts"].as_object();
    match (balance, revision, prices) {
        (Some(balance), Some(revision), Some(prices)) if prices.len() <= 256 => {
            let prices: serde_json::Map<String, Value> = prices
                .iter()
                .filter(|(operation, cost)| operation.len() <= 128 && coins(cost).is_some())
                .map(|(operation, cost)| (operation.clone(), cost.clone()))
                .collect();
            Ok(json!({"coins":balance,"policyRevision":revision,"prices":prices}))
        }
        _ => Err(fail(
            "SERVER_RESPONSE",
            "Gear Zero returned an invalid wallet. No balance is assumed.",
        )),
    }
}
pub(crate) fn ledger(value: &Value) -> Result<Value> {
    let entries = value["entries"]
        .as_array()
        .ok_or_else(|| fail("SERVER_RESPONSE", "Gear Zero returned an invalid ledger."))?;
    let mut result = Vec::new();
    for entry in entries.iter().take(1000) {
        let Some(id) = coins(&entry["id"]) else {
            continue;
        };
        let Some(amount) = entry["amount"]
            .as_i64()
            .filter(|n| *n != 0 && n.unsigned_abs() <= MAX_COINS)
        else {
            continue;
        };
        let (Some(occurred), Some(reason)) =
            (entry["occurredAt"].as_str(), entry["reason"].as_str())
        else {
            continue;
        };
        if occurred.len() > 80 || reason.len() > 128 {
            continue;
        }
        let title = entry["castleTitle"]
            .as_str()
            .map(|s| s.chars().take(120).collect::<String>());
        result.push(json!({"id":id,"amount":amount,"occurredAt":occurred,"reason":reason,"castleTitle":title}));
        if result.len() == 20 {
            break;
        }
    }
    Ok(json!({"entries":result}))
}
pub(crate) fn require_billing(account: &Value) -> Result<&str> {
    if account["capabilities"]["coinBilling"].as_u64().unwrap_or(0) < 1 {
        return Err(fail(
            "SERVER_UPDATE_REQUIRED",
            "This Gear Zero environment does not expose coin billing.",
        ));
    }
    account["id"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .ok_or_else(|| fail("SERVER_RESPONSE", "Gear Zero returned an invalid account."))
}
pub(crate) async fn read(client: &Client, server: &str) -> Result<Value> {
    wallet(&client.api(server, "GET", "/wallet", None, true).await?)
}
pub(crate) fn scope(server: &str, account: &str, asset: &str) -> String {
    digest(
        serde_json::to_string(&(server, account, asset))
            .unwrap()
            .as_bytes(),
    )
}
fn verify_real_intent_dir(directory: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        match cadre_daemon_support::win_fs::physical_identity(directory) {
            Ok(id) if id.is_dir => Ok(()),
            _ => Err(fail(
                "PURCHASE_STORAGE",
                "Purchase intent storage must be a real directory.",
            )),
        }
    }
    #[cfg(not(windows))]
    {
        if std::fs::symlink_metadata(directory)
            .is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink())
        {
            Ok(())
        } else {
            Err(fail(
                "PURCHASE_STORAGE",
                "Purchase intent storage must be a real directory.",
            ))
        }
    }
}
pub(crate) fn check_unsubmitted(root: &Path, scope: &str) -> Result<()> {
    let directory = root.join("gear-zero-purchase-intents");
    match std::fs::symlink_metadata(&directory) {
        Ok(_) => verify_real_intent_dir(&directory)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => {
            return Err(fail(
                "PURCHASE_STORAGE",
                "Cannot inspect purchase intent storage. No purchase was submitted.",
            ));
        }
    }
    match std::fs::symlink_metadata(directory.join(format!("{scope}.json"))) {
        Ok(_) => Err(uncertain()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(fail(
            "PURCHASE_STORAGE",
            "Cannot inspect the prior purchase intent. No purchase was submitted.",
        )),
    }
}
/// Persist *before* sending. Even an empty/torn intent means reconcile; never resend.
pub(crate) fn reserve(root: &Path, scope: &str, intent: &Value) -> Result<()> {
    let directory = root.join("gear-zero-purchase-intents");
    std::fs::create_dir_all(&directory).map_err(|_| {
        fail(
            "PURCHASE_STORAGE",
            "Unable to retain the purchase intent. Nothing was submitted.",
        )
    })?;
    verify_real_intent_dir(&directory)?;
    if std::fs::read_dir(&directory)
        .map_err(|_| fail("PURCHASE_STORAGE", "Cannot inspect purchase intents."))?
        .take(257)
        .try_fold(0_usize, |count, entry| entry.map(|_| count + 1))
        .map_err(|_| fail("PURCHASE_STORAGE", "Cannot inspect purchase intents."))?
        >= 256
    {
        return Err(fail(
            "PURCHASE_STORAGE",
            "Purchase intent storage is full. No purchase was submitted.",
        ));
    }
    let path = directory.join(format!("{scope}.json"));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            uncertain()
        } else {
            fail(
                "PURCHASE_STORAGE",
                "Unable to retain the purchase intent. Nothing was submitted.",
            )
        }
    })?;
    let flush = file
        .write_all(serde_json::to_string(intent).unwrap().as_bytes())
        .and_then(|()| file.sync_all());
    #[cfg(unix)]
    let flush = flush.and_then(|()| {
        std::fs::File::open(&directory)?.sync_all()?;
        // Persist the directory entry too when this is the first purchase.
        std::fs::File::open(root)?.sync_all()
    });
    flush.map_err(|_| fail("PURCHASE_STORAGE", "Purchase intent could not be flushed. No purchase was submitted; inspect its state before retrying."))
}
pub(crate) fn uncertain() -> StudioError {
    fail("PURCHASE_UNCERTAIN", "A purchase was already submitted or interrupted. Refresh ownership or check Gear Zero; Cadre will not submit it again. No local refund is assumed.")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wallet_never_invents_missing_coins_or_prices() {
        for value in [
            json!({}),
            json!({"coins":null,"policyRevision":1,"generationCoinCosts":{}}),
            json!({"coins":-1,"policyRevision":1,"generationCoinCosts":{}}),
            json!({"coins":0,"policyRevision":1,"generationCoinCosts":[]}),
            json!({"coins":9007199254740992u64,"policyRevision":1,"generationCoinCosts":{}}),
        ] {
            assert!(wallet(&value).is_err());
        }
        assert_eq!(
            wallet(
                &json!({"coins":30,"policyRevision":2,"generationCoinCosts":{"image":2,"bad":-1}})
            )
            .unwrap(),
            json!({"coins":30,"policyRevision":2,"prices":{"image":2}})
        );
    }
    #[test]
    fn ledger_bounds_valid_signed_movements() {
        assert!(ledger(&json!({})).is_err());
        let entries: Vec<_> = (0..30).map(|id| json!({"id":id,"amount":-2,"occurredAt":"2026-11-07","reason":"generated_asset_purchase","castleTitle":"城".repeat(200)})).collect();
        let result = ledger(&json!({"entries":entries})).unwrap();
        assert_eq!(result["entries"].as_array().unwrap().len(), 20);
        assert_eq!(result["entries"][0]["amount"], -2);
        assert_eq!(
            result["entries"][0]["castleTitle"]
                .as_str()
                .unwrap()
                .chars()
                .count(),
            120
        );
        assert_eq!(
            ledger(&json!({"entries":[{"id":1,"amount":0,"occurredAt":"x","reason":"x"}]}))
                .unwrap(),
            json!({"entries":[]})
        );
    }
    #[test]
    fn durable_intents_refuse_replay_after_reopen_and_separate_accounts() {
        let root = tempfile::tempdir().unwrap();
        let key = scope("https://gearzero.ai", "one", "genasset_one");
        reserve(root.path(), &key, &json!({"expectedCoinCost":5})).unwrap();
        assert_eq!(
            reserve(root.path(), &key, &json!({})).unwrap_err().code,
            "PURCHASE_UNCERTAIN"
        );
        reserve(
            root.path(),
            &scope("https://gearzero.ai", "two", "genasset_one"),
            &json!({}),
        )
        .unwrap();
        assert_ne!(
            key,
            scope("https://zero-staging.alayalab.ai", "one", "genasset_one")
        );
    }
    #[test]
    fn full_intent_storage_refuses_new_purchases_without_deleting_history() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("gear-zero-purchase-intents");
        std::fs::create_dir(&directory).unwrap();
        for index in 0..256 {
            std::fs::write(directory.join(format!("retained-{index}.json")), b"{}").unwrap();
        }
        assert_eq!(
            reserve(root.path(), "next", &json!({})).unwrap_err().code,
            "PURCHASE_STORAGE"
        );
        assert!(!directory.join("next.json").exists());
        assert_eq!(std::fs::read_dir(directory).unwrap().count(), 256);
    }
    #[cfg(windows)]
    #[test]
    fn windows_junction_purchase_intent_dir_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let link = root.path().join("gear-zero-purchase-intents");
        let status = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &link.to_string_lossy(),
                &outside.path().to_string_lossy(),
            ])
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J failed");
        assert_eq!(
            check_unsubmitted(root.path(), "scope_a").unwrap_err().code,
            "PURCHASE_STORAGE"
        );
        assert_eq!(
            reserve(root.path(), "scope_a", &json!({}))
                .unwrap_err()
                .code,
            "PURCHASE_STORAGE"
        );
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    }
}
