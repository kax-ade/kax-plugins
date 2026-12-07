//! Owner-reviewed Tripo Studio membership work, separate from Gear Zero coin custody.
#[path = "auth.rs"]
mod auth;
#[path = "client.rs"]
mod client;
#[path = "coins.rs"]
mod coins;
#[path = "jobs.rs"]
mod jobs;
#[path = "journal.rs"]
mod journal;
#[path = "vault.rs"]
mod vault;

use crate::asset_studio::{StudioAuthorizer, StudioError};
use auth::Account;
use base64::Engine;
use cadre_fs::{is_relay_connection, requester_of, FsAccess, ReplyContext};
use cadre_protocol::generated::{PluginCall, Role};
use client::identifier;
use journal::{Job, Scope, Spec};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
type Error = StudioError;
type Result<T> = std::result::Result<T, Error>;
pub const PLUGIN_ID: &str = "cadre.tripo";
const REVIEW: &str = "cadre-plugin-bridge.tripo.review";
const AUTHORIZE: &str = "cadre-plugin-bridge.tripo.authorize";
const AUTH_START: &str = "cadre-plugin-bridge.tripo.auth.start";
const ADOPT_REVIEW: &str = "cadre-plugin-bridge.tripo.adopt.review";
const ADOPT: &str = "cadre-plugin-bridge.tripo.adopt.confirm";
const CANCEL: &str = "cadre-plugin-bridge.tripo.cancel";
fn fail(code: &str, message: &str) -> Error {
    StudioError::recoverable(code, message)
}
fn digest(bytes: &[u8]) -> String {
    crate::node_runtime::sha256_hex(bytes)
}
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
fn text<'a>(p: &'a Value, key: &str) -> Result<&'a str> {
    p[key]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 4096)
        .ok_or_else(|| fail("INVALID_PARAMS", "Invalid Tripo request parameters."))
}
fn operation_tool(p: &Value) -> Result<&str> {
    let tool = p["tool"].as_str().unwrap_or("text-model");
    if [
        "text-model",
        "image-model",
        "multiview-model",
        "rig",
        "animate",
        "simplify",
        "retexture",
    ]
    .contains(&tool)
    {
        Ok(tool)
    } else {
        Err(fail("INVALID_PARAMS", "Unknown Tripo operation."))
    }
}
fn valid_rig(value: &str) -> bool {
    matches!(
        value,
        "biped" | "quadruped" | "hexapod" | "octopod" | "serpentine" | "aquatic"
    )
}
fn valid_animation(value: &str, rig: &str) -> bool {
    let Some(name) = value.strip_prefix(&format!("preset:{rig}:")) else {
        return false;
    };
    match rig {
        // Gear Zero's contract keeps humanoid actions in its local action library; Tripo retarget
        // is only exposed for the non-biped bodies.
        "biped" => false,
        "quadruped" | "hexapod" | "octopod" => name == "walk",
        "serpentine" | "aquatic" => name == "march",
        _ => false,
    }
}
fn relative_picture(root: &str, value: &Value) -> Result<journal::Picture> {
    let path = value["path"].as_str().ok_or_else(|| {
        fail(
            "INVALID_PARAMS",
            "Each Tripo picture needs a relative path.",
        )
    })?;
    let path = Path::new(path);
    if path.is_absolute()
        || path.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
    {
        return Err(fail(
            "INVALID_PARAMS",
            "Tripo pictures must stay inside the workspace.",
        ));
    }
    let root_path = Path::new(root);
    let full = root_path.join(path);
    let canonical = std::fs::canonicalize(&full)
        .map_err(|_| fail("INVALID_PARAMS", "The Tripo picture could not be read."))?;
    if !canonical.starts_with(root_path) || !canonical.is_file() {
        return Err(fail(
            "INVALID_PARAMS",
            "The Tripo picture must be a regular workspace file.",
        ));
    }
    let bytes = std::fs::read(&canonical)
        .map_err(|_| fail("INVALID_PARAMS", "The Tripo picture could not be read."))?;
    if bytes.len() > 20 * 1024 * 1024 {
        return Err(fail(
            "INVALID_PARAMS",
            "Tripo pictures are limited to 20 MiB.",
        ));
    }
    let format = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "png"
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        "jpg"
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "webp"
    } else {
        return Err(fail(
            "INVALID_PARAMS",
            "Tripo pictures must be PNG, JPEG or WebP.",
        ));
    };
    Ok(journal::Picture {
        path: path.to_string_lossy().into_owned(),
        sha256: digest(&bytes),
        bytes: bytes.len() as u64,
        format: format.into(),
    })
}
fn id(p: &Value) -> Result<&str> {
    let id = text(p, "id")?;
    uuid::Uuid::parse_str(id)
        .map_err(|_| fail("INVALID_PARAMS", "Choose a retained Tripo request."))?;
    Ok(id)
}
fn owner(call: &PluginCall, ctx: &dyn ReplyContext) -> String {
    format!(
        "{}:{}:{}",
        ctx.connection_id(),
        serde_json::to_string(&call.context).unwrap(),
        call.instance_id.as_deref().unwrap_or("service")
    )
}
#[derive(Clone)]
struct Review {
    owner: String,
    scope: Scope,
    account: String,
    revision: String,
    generation: u64,
    spec: Spec,
    id: String,
    expires: Instant,
    candidate: Option<(String, String)>,
}
#[derive(Clone)]
struct Approval {
    connection: String,
    scope: Scope,
    account: String,
    revision: String,
    generation: u64,
    expires: Instant,
}
struct Inner {
    authorizer: Arc<StudioAuthorizer>,
    auth: Arc<auth::Auth>,
    jobs: jobs::Jobs,
    enabled: AtomicBool,
    generation: AtomicU64,
    reviews: Mutex<HashMap<String, Review>>,
    approvals: Mutex<HashMap<String, Approval>>,
    coin_reviews: Mutex<HashMap<String, journal::CoinReceipt>>,
    coin_active: Mutex<HashMap<String, String>>,
}
#[derive(Clone)]
pub struct Router(Arc<Inner>);
impl Router {
    pub fn new(
        authorizer: StudioAuthorizer,
        state: &Path,
        http: Arc<crate::http::DaemonHttpTransport>,
    ) -> Self {
        let namespace = digest(state.to_string_lossy().as_bytes());
        Self::with_dependencies(
            authorizer,
            state,
            client::Client::new(http.clone()),
            Arc::new(vault::Keychain(namespace)),
            http,
        )
    }
    fn with_dependencies(
        authorizer: StudioAuthorizer,
        state: &Path,
        client: client::Client,
        vault: Arc<dyn vault::Vault>,
        download: Arc<dyn client::Download>,
    ) -> Self {
        Self(Arc::new(Inner {
            authorizer: Arc::new(authorizer),
            auth: Arc::new(auth::Auth::new(client, vault)),
            jobs: jobs::Jobs {
                journal: journal::Journal::new(state),
                download,
                running: tokio::sync::Mutex::new(()),
            },
            enabled: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            reviews: Mutex::new(HashMap::new()),
            approvals: Mutex::new(HashMap::new()),
            coin_reviews: Mutex::new(HashMap::new()),
            coin_active: Mutex::new(HashMap::new()),
        }))
    }
    fn check(&self, ctx: &dyn ReplyContext, generation: u64) -> Result<()> {
        if !self.0.enabled.load(Ordering::SeqCst) || self.generation() != generation {
            return Err(fail("PLUGIN_DISABLED", "Tripo membership is disabled."));
        }
        if !ctx.invocation_active()
            || is_relay_connection(ctx.connection_id())
            || self.0.authorizer.role_of(&requester_of(ctx)) != Some(Role::Owner)
        {
            return Err(fail(
                "OWNER_UI_REQUIRED",
                "Tripo membership requires this machine's local owner connection.",
            ));
        }
        Ok(())
    }
    fn check_scope(
        &self,
        call: &PluginCall,
        ctx: &dyn ReplyContext,
        generation: u64,
        scope: &Scope,
        account: &Account,
        spec: Option<&Spec>,
    ) -> Result<()> {
        self.check(ctx, generation)?;
        self.0.auth.current(account.epoch)?;
        self.0
            .authorizer
            .check_session_root(&scope.session, &requester_of(ctx), &scope.root)?;
        scope.check()?;
        if call.context.session_id.as_deref() != Some(scope.session.as_str()) {
            return Err(fail("TRIPO_SCOPE_CHANGED", "Use the original native chat."));
        }
        if let Some(spec) = spec {
            if let Some(custody) = &spec.custody {
                crate::toolbox_custody::check(
                    Path::new(&scope.root),
                    &json!({"expectedToolboxCustody":custody}),
                )?;
            }
        }
        Ok(())
    }
    async fn scope(&self, call: &PluginCall, ctx: &dyn ReplyContext) -> Result<Scope> {
        let session = call.context.session_id.as_deref().ok_or_else(|| {
            fail(
                "WORKSPACE_REQUIRED",
                "Open Tripo membership from a writable native chat.",
            )
        })?;
        if ctx.agent_session().is_some_and(|native| native != session) {
            return Err(fail(
                "OWNER_UI_REQUIRED",
                "Agents may only use their own native chat's reviewed Tripo work.",
            ));
        }
        let workspace = self
            .0
            .authorizer
            .resolve(session, &requester_of(ctx), FsAccess::Write)
            .await?;
        let root = std::fs::canonicalize(workspace.root).map_err(|_| {
            fail(
                "TRIPO_SCOPE_CHANGED",
                "The native workspace is unavailable.",
            )
        })?;
        Scope::new(
            session,
            root.to_str().ok_or_else(|| {
                fail(
                    "TRIPO_SCOPE_CHANGED",
                    "The native workspace path is invalid.",
                )
            })?,
        )
    }
    fn store_review(&self, review: Review) -> Result<String> {
        let mut reviews = self.0.reviews.lock().unwrap();
        reviews.retain(|_, r| r.expires > Instant::now());
        if reviews.len() >= 64 {
            return Err(fail("TRIPO_BUSY", "Tripo review is busy. Retry shortly."));
        }
        let token = uuid::Uuid::new_v4().simple().to_string();
        reviews.insert(token.clone(), review);
        Ok(token)
    }
    fn take_review(
        &self,
        call: &PluginCall,
        ctx: &dyn ReplyContext,
        p: &Value,
        account: &Account,
        scope: &Scope,
        generation: u64,
    ) -> Result<Review> {
        let review = self
            .0
            .reviews
            .lock()
            .unwrap()
            .remove(text(p, "token")?)
            .ok_or_else(|| {
                fail(
                    "TRIPO_REVIEW_EXPIRED",
                    "Review this exact Tripo request again.",
                )
            })?;
        if review.owner != owner(call, ctx)
            || review.scope != *scope
            || review.account != account.id
            || review.revision != account.revision
            || review.generation != generation
            || review.expires <= Instant::now()
        {
            return Err(fail(
                "TRIPO_REVIEW_CHANGED",
                "The account, chat or request changed. Review again.",
            ));
        }
        self.check_scope(call, ctx, generation, scope, account, Some(&review.spec))?;
        Ok(review)
    }
    pub(crate) async fn answer(
        &self,
        call: &PluginCall,
        ctx: &dyn ReplyContext,
        generation: u64,
    ) -> Result<Value> {
        self.check(ctx, generation)?;
        if call.plugin_id != PLUGIN_ID
            || !matches!(
                call.contribution_id.as_str(),
                "cadre.tripo.editor" | "cadre.tripo.service"
            )
        {
            return Err(fail("UNKNOWN_METHOD", "Unknown Tripo contribution."));
        }
        let p = call.params.as_ref().cloned().unwrap_or_else(|| json!({}));
        if p.to_string().len() > 24000 {
            return Err(fail(
                "INVALID_PARAMS",
                "Tripo parameters exceed the native limit.",
            ));
        }
        let agent = ctx.agent_session().is_some();
        if agent
            && !matches!(
                call.method.as_str(),
                "readiness"
                    | "generation.submit"
                    | "jobs.list"
                    | "jobs.get"
                    | "jobs.refresh"
                    | "jobs.read"
            )
        {
            return Err(fail("OWNER_UI_REQUIRED","Only the local owner UI may connect accounts or approve Tripo credits and public output."));
        }
        if coins::is_host(&call.method) {
            return self.coin_answer(call, ctx, generation, &p).await;
        }
        if call.method == AUTH_START {
            if p["confirmed"] != true {
                return Err(fail(
                    "OWNER_UI_REQUIRED",
                    "Review account data handling in the desktop first.",
                ));
            }
            let answer = self.0.auth.start(text(&p, "email")?).await?;
            self.check(ctx, generation)?;
            return Ok(answer);
        }
        if call.method == "auth.finish" {
            let answer = self.0.auth.finish(text(&p, "code")?).await?;
            self.check(ctx, generation)?;
            return Ok(answer);
        }
        if call.method == "auth.logout" {
            self.0.reviews.lock().unwrap().clear();
            self.0.approvals.lock().unwrap().clear();
            return self.0.auth.logout().await;
        }
        if call.method == "readiness" {
            if agent {
                let scope = self.scope(call, ctx).await?;
                self.check(ctx, generation)?;
                scope.check()?;
            }
            let result = match self.0.auth.account().await {
                Err(e)
                    if !matches!(
                        e.code.as_str(),
                        "TRIPO_LOGIN_REQUIRED" | "TRIPO_EXPIRED" | "TRIPO_PLATFORM"
                    ) =>
                {
                    self.0.auth.identity().await
                }
                result => result,
            };
            self.check(ctx, generation)?;
            return match result {
                Ok(account) => {
                    if agent {
                        Ok(
                            json!({"ready":account.credits!=Some(0),"creditPriceKnown":false,"provider":"tripo-membership"}),
                        )
                    } else {
                        Ok(account.view())
                    }
                }
                Err(e)
                    if matches!(
                        e.code.as_str(),
                        "TRIPO_LOGIN_REQUIRED" | "TRIPO_EXPIRED" | "TRIPO_PLATFORM"
                    ) =>
                {
                    Ok(json!({"ready":false,"connected":false,"reason":e.message}))
                }
                Err(e) => Err(e),
            };
        }
        let scope = self.scope(call, ctx).await?;
        let account = self.0.auth.account().await?;
        self.check_scope(call, ctx, generation, &scope, &account, None)?;
        if call.method == REVIEW {
            let tool = operation_tool(&p)?;
            let prompt = p["prompt"].as_str().unwrap_or("").trim().to_owned();
            let faces = p["faces"].as_u64().unwrap_or(5000);
            if (tool == "text-model" && prompt.is_empty())
                || prompt.chars().count() > 1000
                || !(1000..=100000).contains(&faces)
                || p.get("faces").is_some_and(|v| v.as_u64().is_none())
                || p.get("keepPrivate").is_some_and(|v| !v.is_boolean())
            {
                return Err(fail(
                    "INVALID_PARAMS",
                    "Use a prompt of at most 1000 characters and 1000–100000 faces.",
                ));
            }
            let picture_values = p["pictures"].as_array().cloned().unwrap_or_default();
            let expected_pictures = match tool {
                "image-model" => 1,
                "multiview-model" => 4,
                _ => 0,
            };
            if picture_values.len() != expected_pictures {
                return Err(fail(
                    "INVALID_PARAMS",
                    "Image-model needs one picture; multiview-model needs four.",
                ));
            }
            let pictures = picture_values
                .iter()
                .map(|v| relative_picture(&scope.root, v))
                .collect::<Result<Vec<_>>>()?;
            let source_project = p["modelProject"].as_str().map(str::to_owned);
            if ["rig", "animate", "simplify", "retexture"].contains(&tool)
                && source_project
                    .as_deref()
                    .is_none_or(|v| identifier(&json!(v)).is_none())
            {
                return Err(fail(
                    "INVALID_PARAMS",
                    "Rig, animate, simplify, and retexture need the original Tripo project id.",
                ));
            }
            if ["text-model", "image-model", "multiview-model"].contains(&tool)
                && source_project.is_some()
            {
                return Err(fail(
                    "INVALID_PARAMS",
                    "New Tripo models cannot include a source project.",
                ));
            }
            let rig = p["rig"].as_str().map(str::to_owned);
            if rig.as_ref().is_some_and(|v| !valid_rig(v)) {
                return Err(fail("INVALID_PARAMS", "Invalid Tripo rig type."));
            }
            let animations = p["animations"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| fail("INVALID_PARAMS", "Invalid Tripo animation id."))
                })
                .collect::<Result<Vec<_>>>()?;
            if tool == "animate"
                && (rig.as_deref().is_none()
                    || animations.is_empty()
                    || animations.len() > 5
                    || animations
                        .iter()
                        .any(|id| !valid_animation(id, rig.as_deref().unwrap())))
            {
                return Err(fail(
                    "INVALID_PARAMS",
                    "Animate needs one to five preset animation ids for the selected rig.",
                ));
            }
            let request = id(&p)?.to_owned();
            let keep_private = p["keepPrivate"] != false;
            let spec = Spec {
                tool: tool.into(),
                prompt,
                faces,
                keep_private,
                public: account.public(keep_private),
                custody: p.get("expectedToolboxCustody").cloned(),
                pictures,
                source_project,
                rig,
                animations,
            };
            self.check_scope(call, ctx, generation, &scope, &account, Some(&spec))?;
            if account.credits == Some(0) {
                return Err(fail(
                    "TRIPO_CREDITS",
                    "The account currently has no Tripo credits.",
                ));
            }
            let token = self.store_review(Review {
                owner: owner(call, ctx),
                scope: scope.clone(),
                account: account.id.clone(),
                revision: account.revision.clone(),
                generation,
                spec: spec.clone(),
                id: request,
                expires: Instant::now() + Duration::from_secs(90),
                candidate: None,
            })?;
            let pictures_view: Vec<Value> = spec
                .pictures
                .iter()
                .map(|pic| json!({"path":pic.path,"sha256":pic.sha256,"bytes":pic.bytes,"format":pic.format}))
                .collect();
            return Ok(json!({
                "token": token,
                "account": account.view(),
                "tool": spec.tool,
                "prompt": spec.prompt,
                "faces": spec.faces,
                "public": spec.public,
                "pictures": pictures_view,
                "modelProject": spec.source_project,
                "rig": spec.rig,
                "animations": spec.animations,
                "root": scope.root,
                "sessionId": scope.session,
                "expiresIn": 90,
            }));
        }
        if call.method == AUTHORIZE {
            let review = self.take_review(call, ctx, &p, &account, &scope, generation)?;
            if review.candidate.is_some() {
                return Err(fail(
                    "INVALID_PARAMS",
                    "This is an adoption review, not generation approval.",
                ));
            }
            if account.credits == Some(0) {
                return Err(fail(
                    "TRIPO_CREDITS",
                    "The account currently has no Tripo credits.",
                ));
            }
            let mut spec = review.spec;
            jobs::admit(&account, &spec)?;
            spec.public &= account.public(spec.keep_private);
            let job = Job {
                id: review.id.clone(),
                scope: scope.clone(),
                account: account.id.clone(),
                spec,
                status: "approved".into(),
                sent_at: 0,
                before: vec![],
                operator: None,
                project: None,
                export_operator: None,
                progress: 0,
                export_attempted: false,
                original: false,
                uncertain_charge: false,
                uncertain_export_charge: false,
                adopted: false,
                error: None,
                result_bytes: None,
                sha256: None,
            };
            self.0.jobs.journal.begin(job.clone())?;
            self.0.approvals.lock().unwrap().insert(
                job.id.clone(),
                Approval {
                    connection: ctx.connection_id().into(),
                    scope,
                    account: account.id,
                    revision: account.revision,
                    generation,
                    expires: review.expires,
                },
            );
            return Ok(job.view());
        }
        if call.method == "jobs.list" {
            let offset = p["historyOffset"].as_u64().unwrap_or(0) as usize;
            if offset > 256
                || !offset.is_multiple_of(8)
                || p.get("historyOffset").is_some_and(|v| v.as_u64().is_none())
            {
                return Err(fail("INVALID_PARAMS", "Choose a valid native job page."));
            }
            let jobs = self.0.jobs.journal.list(&scope, &account.id)?;
            return Ok(
                json!({"jobs":jobs.iter().rev().skip(offset).take(8).map(Job::view).collect::<Vec<_>>(),"next":if jobs.len()>offset+8 {Some(offset+8)}else{None},"total":jobs.len()}),
            );
        }
        let job = self.0.jobs.journal.get(&scope, &account.id, id(&p)?)?;
        self.check_scope(call, ctx, generation, &scope, &account, Some(&job.spec))?;
        let check = || self.check_scope(call, ctx, generation, &scope, &account, Some(&job.spec));
        match call.method.as_str() {
            "generation.submit" => {
                if job.status != "approved" {
                    return Ok(job.view());
                }
                let approved=self.0.approvals.lock().unwrap().get(&job.id).cloned().ok_or_else(||fail("TRIPO_APPROVAL_EXPIRED","Owner approval expired or the issuing connection closed. Cancel this unsent approval and review a new request."))?;
                let admission = || {
                    check()?;
                    if approved.scope != scope
                        || approved.account != account.id
                        || approved.revision != account.revision
                        || approved.generation != generation
                        || approved.expires <= Instant::now()
                        || (!agent && approved.connection != ctx.connection_id())
                        || !self.0.approvals.lock().unwrap().contains_key(&job.id)
                    {
                        return Err(fail(
                            "TRIPO_APPROVAL_EXPIRED",
                            "The original owner approval is no longer current.",
                        ));
                    }
                    Ok(())
                };
                let answer = self
                    .0
                    .jobs
                    .submit(&self.0.auth, &account, job.clone(), admission)
                    .await;
                if self
                    .0
                    .jobs
                    .journal
                    .get(&scope, &account.id, &job.id)?
                    .status
                    != "approved"
                {
                    self.0.approvals.lock().unwrap().remove(&job.id);
                }
                answer
            }
            "jobs.get" => Ok(job.view()),
            "jobs.refresh" => {
                self.0
                    .jobs
                    .refresh(
                        &self.0.auth,
                        &account,
                        job.clone(),
                        p["original"] == true,
                        check,
                    )
                    .await
            }
            "jobs.read" => {
                if job.status != "completed" {
                    return Err(fail(
                        "TRIPO_NOT_COMPLETE",
                        "Retrieve this provider output first.",
                    ));
                }
                let offset = p["offset"]
                    .as_u64()
                    .ok_or_else(|| fail("INVALID_PARAMS", "Choose a valid byte offset."))?
                    as usize;
                let bytes = self.0.jobs.journal.bytes(&job)?;
                if offset > bytes.len() {
                    return Err(fail("INVALID_PARAMS", "Byte offset exceeds this model."));
                }
                Ok(
                    json!({"offset":offset,"total":bytes.len(),"sha256":job.sha256,"base64":base64::engine::general_purpose::STANDARD.encode(&bytes[offset..bytes.len().min(offset+24576)])}),
                )
            }
            CANCEL => {
                let _lock = self.0.jobs.running.lock().await;
                let _operation = self.0.jobs.journal.operation()?;
                check()?;
                let mut current = self.0.jobs.journal.get(&scope, &account.id, &job.id)?;
                if current.status != "approved" {
                    return Err(fail("TRIPO_ALREADY_SENT","This task was sent or is uncertain. It cannot be cancelled or refunded locally."));
                }
                current.status = "failed".into();
                current.error = Some(
                    "Owner cancelled before provider dispatch; no generation was sent.".into(),
                );
                self.0.jobs.journal.update(&current)?;
                self.0.approvals.lock().unwrap().remove(&current.id);
                Ok(current.view())
            }
            "jobs.candidates" | ADOPT_REVIEW => {
                if !job.uncertain_charge || job.operator.is_some() {
                    return Err(fail("TRIPO_ADOPTION_INVALID","Only an uncertain task without a provider identity can inspect recovery candidates."));
                }
                let candidates = self.0.auth.client.newest(&account.jwt).await?;
                check()?;
                let candidates: Vec<Value> = candidates
                    .into_iter()
                    .filter(|v| {
                        v["at"]
                            .as_f64()
                            .is_some_and(|at| at >= job.sent_at.saturating_sub(10000) as f64)
                            && v["operator"]
                                .as_str()
                                .is_some_and(|op| !job.before.iter().any(|old| old == op))
                    })
                    .collect();
                if call.method == "jobs.candidates" {
                    return Ok(
                        json!({"candidates":candidates,"provenanceVerified":false,"newGenerationBlocked":true}),
                    );
                }
                let operator = text(&p, "operator")?;
                let project = text(&p, "project")?;
                if !candidates
                    .iter()
                    .any(|v| v["operator"] == operator && v["project"] == project)
                {
                    return Err(fail(
                        "TRIPO_ADOPTION_INVALID",
                        "This exact task is no longer a candidate on the original account.",
                    ));
                }
                let token = self.store_review(Review {
                    owner: owner(call, ctx),
                    scope,
                    account: account.id,
                    revision: account.revision,
                    generation,
                    spec: job.spec.clone(),
                    id: job.id.clone(),
                    expires: Instant::now() + Duration::from_secs(90),
                    candidate: Some((operator.into(), project.into())),
                })?;
                Ok(
                    json!({"token":token,"job":job.view(),"operator":operator,"project":project,"provenanceVerified":false,"newGenerationBlocked":true}),
                )
            }
            ADOPT => {
                let _lock = self.0.jobs.running.lock().await;
                let _operation = self.0.jobs.journal.operation()?;
                let review = self.take_review(call, ctx, &p, &account, &scope, generation)?;
                if review.id != job.id {
                    return Err(fail(
                        "TRIPO_ADOPTION_INVALID",
                        "The recovery request changed.",
                    ));
                }
                let (operator, project) = review.candidate.ok_or_else(|| {
                    fail(
                        "TRIPO_ADOPTION_INVALID",
                        "Review one exact original-account candidate first.",
                    )
                })?;
                let current = self.0.auth.client.newest(&account.jwt).await?;
                check()?;
                if !current
                    .iter()
                    .any(|v| v["operator"] == operator && v["project"] == project)
                {
                    return Err(fail(
                        "TRIPO_ADOPTION_INVALID",
                        "The selected account candidate changed.",
                    ));
                }
                let mut job = self.0.jobs.journal.get(&scope, &account.id, &job.id)?;
                if job.operator.is_some() || !job.uncertain_charge {
                    return Err(fail(
                        "TRIPO_ADOPTION_INVALID",
                        "This request already has a task identity.",
                    ));
                }
                job.operator = Some(operator);
                job.project = Some(project);
                job.status = "working".into();
                job.adopted = true;
                job.error=Some("Owner selected this output; its prompt/settings were not verified. The original charge remains uncertain and blocks new generation.".into());
                self.0.jobs.journal.update(&job)?;
                Ok(job.view())
            }
            _ => Err(fail("UNKNOWN_METHOD", "Unknown Tripo membership method.")),
        }
    }
    pub(crate) fn generation(&self) -> u64 {
        self.0.generation.load(Ordering::SeqCst)
    }

    pub(crate) fn set_enabled(&self, enabled: bool) {
        if self.0.enabled.swap(enabled, Ordering::SeqCst) != enabled {
            self.0.generation.fetch_add(1, Ordering::SeqCst);
            self.0.auth.invalidate();
        }
        if !enabled {
            self.0.reviews.lock().unwrap().clear();
            self.0.approvals.lock().unwrap().clear();
            self.0.coin_reviews.lock().unwrap().clear();
            self.0.coin_active.lock().unwrap().clear();
        }
    }

    pub(crate) fn on_disconnect(&self, connection: &str) {
        self.0
            .reviews
            .lock()
            .unwrap()
            .retain(|_, r| !r.owner.starts_with(&format!("{connection}:")));
        self.0
            .approvals
            .lock()
            .unwrap()
            .retain(|_, a| a.connection != connection);
        self.0
            .coin_reviews
            .lock()
            .unwrap()
            .retain(|_, r| r.connection != connection);
        self.0
            .coin_active
            .lock()
            .unwrap()
            .retain(|_, c| c != connection);
    }

    pub(crate) async fn coin_gate_verify(
        &self,
        call: &PluginCall,
        ctx: &dyn ReplyContext,
        p: &Value,
        server: &str,
        zero_account: &str,
    ) -> Result<Value> {
        let gate = self.coin_gate(call, ctx, p, server, zero_account).await?;
        gate.check_without_manager(ctx)?;
        Ok(json!({ "allowed": true }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cadre_archive::{ArchiveError, HttpRequest, HttpResponse, HttpTransport};
    use cadre_fs::CallerIdentity;
    use cadre_protocol::generated::{BinaryFrameHeader, DaemonEvent, PluginContextRef};
    use std::sync::atomic::AtomicUsize;

    #[derive(Default)]
    struct FakeVault(Mutex<Option<Vec<u8>>>);
    impl vault::Vault for FakeVault {
        fn read(&self) -> Result<Option<Vec<u8>>> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn write(&self, bytes: Option<&[u8]>) -> Result<()> {
            *self.0.lock().unwrap() = bytes.map(|b| b.to_vec());
            Ok(())
        }
    }

    #[derive(Clone)]
    struct SeenRequest {
        path: String,
        body: Value,
    }

    struct FakeCloud {
        sends: AtomicUsize,
        seen: Mutex<Vec<SeenRequest>>,
        history: Mutex<Vec<Value>>,
    }
    impl Default for FakeCloud {
        fn default() -> Self {
            Self {
                sends: AtomicUsize::new(0),
                seen: Mutex::new(Vec::new()),
                history: Mutex::new(Vec::new()),
            }
        }
    }
    #[async_trait::async_trait]
    impl HttpTransport for FakeCloud {
        async fn send(
            &self,
            request: HttpRequest,
        ) -> std::result::Result<HttpResponse, ArchiveError> {
            let parsed = url::Url::parse(&request.url).unwrap();
            let path = parsed.path().to_owned();
            let body: Value = request
                .body
                .as_deref()
                .and_then(|b| serde_json::from_slice(b).ok())
                .unwrap_or(Value::Null);
            self.seen.lock().unwrap().push(SeenRequest {
                path: path.clone(),
                body: body.clone(),
            });
            let response = match (request.method, path.as_str()) {
                ("GET", "/self-service/login/api") => json!({"id": "flow-1"}),
                ("POST", "/self-service/login") if body.get("code").is_none() => {
                    json!({"state": "sent_email"})
                }
                ("POST", "/self-service/login") => json!({
                    "session_token": "session-tok-1",
                    "session": { "identity": { "id": "tripo-acct-1", "traits": { "email": "owner@example.test" } } }
                }),
                ("GET", "/sessions/whoami") => {
                    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
                        .encode(json!({"exp": (now() / 1000) + 3600}).to_string());
                    let jwt = format!("hdr.{payload}.sig");
                    json!({
                        "tokenized": jwt,
                        "identity": { "id": "tripo-acct-1", "traits": { "email": "owner@example.test" } }
                    })
                }
                ("GET", "/v2/studio/user/profile/payment") => json!({
                    "code": 0,
                    "data": { "membership": "pro", "credits": 50, "expiring": [] }
                }),
                ("GET", "/v2/studio/assets/v2") => json!({
                    "code": 0,
                    "data": { "projects": *self.history.lock().unwrap() }
                }),
                ("POST", "/v2/studio/operation/text_to_model")
                | ("POST", "/v2/studio/operation/remesh")
                | ("POST", "/v2/studio/operation/texture_model") => {
                    let n = self.sends.fetch_add(1, Ordering::SeqCst) + 1;
                    let project = body
                        .get("project_id")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("project-{n}"));
                    self.history.lock().unwrap().push(json!({
                        "id": project,
                        "operator": { "operator_id": format!("op-{n}"), "created_at": now() }
                    }));
                    json!({
                        "code": 0,
                        "data": { "operator_id": format!("op-{n}"), "project_id": project }
                    })
                }
                ("GET", p) if p.starts_with("/v2/studio/progress/") => json!({
                    "code": 0,
                    "data": { "status": "success", "progress": 100 }
                }),
                ("POST", "/v2/studio/operation/export") => json!({
                    "code": 0,
                    "data": { "cache_hit": true, "model_url": "https://cdn.tripo3d.ai/result.glb" }
                }),
                _ => panic!("unexpected http call: {} {}", request.method, request.url),
            };
            Ok(HttpResponse {
                status: 200,
                body: serde_json::to_vec(&response).unwrap(),
            })
        }
    }

    struct FakeDownload;
    #[async_trait::async_trait]
    impl client::Download for FakeDownload {
        async fn model(&self, _url: &str) -> Result<Vec<u8>> {
            let doc = br#"{"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[]}]}"#;
            let pad = (4 - (doc.len() % 4)) % 4;
            let json_len = (doc.len() + pad) as u32;
            let total = 20 + json_len;
            let mut glb = Vec::with_capacity(total as usize);
            glb.extend_from_slice(&0x46546c67u32.to_le_bytes());
            glb.extend_from_slice(&2u32.to_le_bytes());
            glb.extend_from_slice(&total.to_le_bytes());
            glb.extend_from_slice(&json_len.to_le_bytes());
            glb.extend_from_slice(&0x4e4f534au32.to_le_bytes());
            glb.extend_from_slice(doc);
            glb.resize(total as usize, b' ');
            Ok(glb)
        }
    }

    struct TestCtx {
        conn: String,
        identity: CallerIdentity,
    }
    impl ReplyContext for TestCtx {
        fn connection_id(&self) -> &str {
            &self.conn
        }
        fn identity(&self) -> Option<&CallerIdentity> {
            Some(&self.identity)
        }
        fn reply(&self, _: DaemonEvent) {}
        fn reply_binary(&self, _: BinaryFrameHeader, _: &[u8]) {}
    }

    struct Fixture {
        _state: tempfile::TempDir,
        workspace: tempfile::TempDir,
        cloud: Arc<FakeCloud>,
        router: Router,
    }
    impl Fixture {
        fn new() -> Self {
            let state = tempfile::tempdir().unwrap();
            let workspace = tempfile::tempdir().unwrap();
            let cloud = Arc::new(FakeCloud::default());
            let mut client = client::Client::new(cloud.clone());
            client.auth = "https://auth.tripo3d.test".into();
            client.api = "https://api.tripo3d.test/v2/studio".into();
            let router = Router::with_dependencies(
                StudioAuthorizer,
                state.path(),
                client,
                Arc::new(FakeVault::default()),
                Arc::new(FakeDownload),
            );
            router.set_enabled(true);
            Self {
                _state: state,
                workspace,
                cloud,
                router,
            }
        }
        fn ctx(&self) -> TestCtx {
            let root = self
                .workspace
                .path()
                .canonicalize()
                .unwrap()
                .to_string_lossy()
                .into_owned();
            TestCtx {
                conn: "local-1::role:owner".into(),
                identity: CallerIdentity {
                    user_id: root,
                    name: String::new(),
                },
            }
        }
        async fn call(&self, method: &str, params: Value) -> Result<Value> {
            let ctx = self.ctx();
            let call = PluginCall {
                r#type: PluginCall::TYPE.to_owned(),
                request_id: None,
                context: PluginContextRef {
                    machine_id: "local".into(),
                    session_id: Some("chat-1".into()),
                    workspace_path: Some(ctx.identity.user_id.clone()),
                },
                plugin_id: PLUGIN_ID.to_owned(),
                contribution_id: "cadre.tripo.editor".to_owned(),
                instance_id: Some("pane-1".into()),
                method: method.to_owned(),
                params: Some(params),
            };
            self.router
                .answer(&call, &ctx, self.router.generation())
                .await
        }
        async fn login(&self) {
            self.call(
                AUTH_START,
                json!({"email": "owner@example.test", "confirmed": true}),
            )
            .await
            .unwrap();
            self.call("auth.finish", json!({"code": "123456"}))
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn simplify_and_retexture_expose_full_review_and_emit_remesh_and_texture_contracts() {
        let f = Fixture::new();
        f.login().await;

        let base_id = uuid::Uuid::new_v4().to_string();
        let base_review = f
            .call(
                REVIEW,
                json!({"id": base_id, "prompt": "a wooden bird", "faces": 5000, "keepPrivate": true}),
            )
            .await
            .unwrap();
        assert_eq!(base_review["tool"], "text-model");
        f.call(AUTHORIZE, json!({"token": base_review["token"]}))
            .await
            .unwrap();
        f.call("generation.submit", json!({"id": base_id}))
            .await
            .unwrap();
        f.call("jobs.refresh", json!({"id": base_id}))
            .await
            .unwrap();

        let simplify_id = uuid::Uuid::new_v4().to_string();
        let simplify_review = f
            .call(
                REVIEW,
                json!({"id": simplify_id, "tool": "simplify", "modelProject": "project-1", "faces": 1500, "keepPrivate": true}),
            )
            .await
            .unwrap();
        assert_eq!(simplify_review["tool"], "simplify");
        assert_eq!(simplify_review["modelProject"], "project-1");
        assert_eq!(simplify_review["faces"], 1500);
        f.call(AUTHORIZE, json!({"token": simplify_review["token"]}))
            .await
            .unwrap();
        f.call("generation.submit", json!({"id": simplify_id}))
            .await
            .unwrap();
        f.call("jobs.refresh", json!({"id": simplify_id}))
            .await
            .unwrap();
        let remesh = f
            .cloud
            .seen
            .lock()
            .unwrap()
            .iter()
            .find(|req| req.path == "/v2/studio/operation/remesh")
            .cloned()
            .expect("remesh request");
        assert_eq!(
            remesh.body,
            json!({
                "project_id": "project-1",
                "model_version": client::MODEL,
                "quad": false,
                "bake": true,
                "face_limit": 1500,
                "part_name_list": []
            })
        );

        let retexture_id = uuid::Uuid::new_v4().to_string();
        let retexture_review = f
            .call(
                REVIEW,
                json!({"id": retexture_id, "tool": "retexture", "modelProject": "project-1", "faces": 5000, "keepPrivate": true}),
            )
            .await
            .unwrap();
        assert_eq!(retexture_review["tool"], "retexture");
        assert_eq!(retexture_review["modelProject"], "project-1");
        f.call(AUTHORIZE, json!({"token": retexture_review["token"]}))
            .await
            .unwrap();
        f.call("generation.submit", json!({"id": retexture_id}))
            .await
            .unwrap();
        let texture = f
            .cloud
            .seen
            .lock()
            .unwrap()
            .iter()
            .find(|req| req.path == "/v2/studio/operation/texture_model")
            .cloned()
            .expect("texture_model request");
        assert_eq!(
            texture.body,
            json!({
                "project_id": "project-1",
                "model_version": client::MODEL,
                "texture_quality": "standard",
                "texture_alignment": "standard"
            })
        );
    }

    #[tokio::test]
    async fn coin_gate_enforces_tripo_first_for_text_local_image_and_local_multiview_only() {
        let f = Fixture::new();
        f.login().await;
        let ctx = f.ctx();
        let make_call = |method: &str| PluginCall {
            r#type: PluginCall::TYPE.to_owned(),
            request_id: None,
            context: PluginContextRef {
                machine_id: "local".into(),
                session_id: Some("chat-1".into()),
                workspace_path: Some(ctx.identity.user_id.clone()),
            },
            plugin_id: PLUGIN_ID.to_owned(),
            contribution_id: "cadre.tripo.service".to_owned(),
            instance_id: Some("pane-1".into()),
            method: method.to_owned(),
            params: None,
        };
        let sha = "a".repeat(64);
        let local_image = json!({
            "requestId": "req_local_image_0001",
            "operation": "tripo.image",
            "prompt": "bird",
            "inputPath": "assets/bird.png",
            "expectedInputSha256": sha,
            "expectedCoinCost": 10,
            "expectedFunding": { "originalFinite": true },
            "environment": "https://gearzero.ai",
            "expectedAccountId": "gz-acct-1"
        });
        let err = f
            .router
            .coin_gate_verify(
                &make_call("coin.gate.check"),
                &ctx,
                &local_image,
                "https://gearzero.ai",
                "gz-acct-1",
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, "TRIPO_FIRST");

        // Owner reviews and confirms an exact coin exception for the local image request.
        let reviewed = f
            .call(
                coins::QUOTE,
                json!({
                    "request": local_image,
                    "reason": "person_asked",
                    "detail": "owner requested Gear Zero coins"
                }),
            )
            .await
            .unwrap();
        let confirmed = f
            .call(coins::CONFIRM, json!({"token": reviewed["token"]}))
            .await
            .unwrap();
        let mut with_exception = local_image.clone();
        with_exception["tripoException"] = confirmed["tripoException"].clone();
        assert_eq!(
            f.router
                .coin_gate_verify(
                    &make_call("coin.gate.check"),
                    &ctx,
                    &with_exception,
                    "https://gearzero.ai",
                    "gz-acct-1",
                )
                .await
                .unwrap(),
            json!({"allowed": true})
        );

        // Local 4-view multiview is also gated.
        let local_multiview = json!({
            "requestId": "req_local_multi_0001",
            "operation": "tripo.multiview",
            "references": [
                {"view": "front", "inputPath": "a.png", "expectedInputSha256": sha},
                {"view": "back", "inputPath": "b.png", "expectedInputSha256": sha},
                {"view": "left", "inputPath": "c.png", "expectedInputSha256": sha},
                {"view": "right", "inputPath": "d.png", "expectedInputSha256": sha}
            ],
            "expectedCoinCost": 10,
            "expectedFunding": { "originalFinite": true }
        });
        assert_eq!(
            f.router
                .coin_gate_verify(
                    &make_call("coin.gate.check"),
                    &ctx,
                    &local_multiview,
                    "https://gearzero.ai",
                    "gz-acct-1",
                )
                .await
                .unwrap_err()
                .code,
            "TRIPO_FIRST"
        );

        // Server-side inputAssetId and sourceAssetId operations are NOT falsely blocked.
        for server_op in [
            json!({
                "requestId": "req_server_img_0001",
                "operation": "tripo.image",
                "inputAssetId": "genasset_123",
                "expectedCoinCost": 10,
                "expectedFunding": { "originalFinite": true }
            }),
            json!({
                "requestId": "req_server_rig_0001",
                "operation": "tripo.rig",
                "sourceAssetId": "genasset_456",
                "expectedCoinCost": 10,
                "expectedFunding": { "originalFinite": true }
            }),
        ] {
            assert_eq!(
                f.router
                    .coin_gate_verify(
                        &make_call("coin.gate.check"),
                        &ctx,
                        &server_op,
                        "https://gearzero.ai",
                        "gz-acct-1",
                    )
                    .await
                    .unwrap(),
                json!({"allowed": true})
            );
        }
    }
}
