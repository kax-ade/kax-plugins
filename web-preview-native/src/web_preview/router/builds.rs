//! Public inspection/status plus a separate native-only execution admission.
use super::*;
use crate::web_preview::package_build as build;

impl Router {
    pub(super) async fn build_answer(
        &self,
        call: &PluginCall,
        params: &Value,
        ctx: &dyn ReplyContext,
        generation: u64,
        admission: &Admission,
    ) -> StudioResult<Value> {
        let instance = call.instance_id.as_deref().ok_or_else(bad_params)?;
        if call.method == "build.prepare" {
            let exact_source = params
                .get("exactSource")
                .map(|value| value.as_bool().ok_or_else(bad_params))
                .transpose()?
                .unwrap_or(false);
            let mut check = params.clone();
            check
                .as_object_mut()
                .ok_or_else(bad_params)?
                .remove("exactSource");
            exact_keys(&check, &["directory", "entry"])?;
            if call.contribution_id != "cadre.game-preview.editor" {
                return Err(owner_required());
            }
            let workspace = self
                .authorize(&call.context, requester_of(ctx), None)
                .await?;
            if workspace.role != Role::Owner {
                return Err(owner_required());
            }
            let permit = self
                .0
                .jobs
                .clone()
                .try_acquire_owned()
                .map_err(|_| busy())?;
            let path = workspace.root.clone();
            let directory = text(params, "directory")?.to_owned();
            let entry = text(params, "entry")?.to_owned();
            let tool_path = std::env::var_os("PATH").unwrap_or_default();
            let job = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let root = crate::web_preview::fs_ops::open_dir_nofollow(std::path::Path::new(
                    path.as_str(),
                ))
                .map(Arc::new)
                .map_err(|_| unavailable())?;
                let plan = build::Plan::inspect(&root, &directory, &entry, &tool_path)?;
                Ok::<_, StudioError>((root, plan))
            });
            let (root, plan) = tokio::time::timeout(IO_DEADLINE, job)
                .await
                .map_err(|_| unavailable())?
                .map_err(|_| unavailable())??;
            self.authorize(&call.context, requester_of(ctx), Some(root.clone()))
                .await?;
            let exact_commit = if exact_source {
                Some(build::exact_source::inspect(&root).await?)
            } else {
                None
            };
            let mut registry = self.0.builds.lock().unwrap();
            registry.prune();
            admission.check()?;
            self.admitted(generation)?;
            if registry.quotes.len() >= 16 {
                return Err(build_busy());
            }
            let quote = build::Quote {
                id: uuid::Uuid::new_v4().to_string(),
                plan,
                exact_commit,
                root,
                workspace: workspace.root,
                context: call.context.clone(),
                instance: instance.into(),
                requester: requester_of(ctx),
                generation,
                created: Instant::now(),
                cancelled: Arc::new(AtomicBool::new(false)),
            };
            let review = quote.review();
            registry.quotes.insert(quote.id.clone(), quote);
            return Ok(review);
        }
        if call.method == "build.start" {
            exact_keys(params, &["runId"])?;
            // Ordinary frame calls, including unknown-method service forwards,
            // never reach command execution. Main-only Tauri uses this marker.
            if call.contribution_id != "cadre.game-preview.service"
                || ctx
                    .identity()
                    .is_none_or(|identity| identity.user_id != NATIVE_ID)
                || self.0.authorizer.role_of(&requester_of(ctx)) != Some(Role::Owner)
            {
                return Err(StudioError::denied(
                    "native-required",
                    "Review this build in the desktop before executing it.",
                ));
            }
            let id = text(params, "runId")?;
            let permit = self
                .0
                .build_jobs
                .clone()
                .try_acquire_owned()
                .map_err(|_| build_busy())?;
            let job = {
                let mut registry = self.0.builds.lock().unwrap();
                registry.prune();
                admission.check()?;
                self.admitted(generation)?;
                if registry.jobs.len() >= 8 {
                    return Err(build_busy());
                }
                let quote = registry.quotes.get(id).ok_or_else(build_gone)?;
                if !quote.matches(&call.context, instance, generation) {
                    return Err(owner_required());
                }
                let quote = registry.quotes.remove(id).ok_or_else(build_gone)?;
                let job = Arc::new(build::Job::new(quote, permit));
                registry.jobs.insert(id.into(), job.clone());
                job
            };
            let router = self.clone();
            let worker_job = job.clone();
            // The registry owns the permit/fence. Neither a timed-out native
            // RPC nor its closed ephemeral approval connection releases them.
            tokio::spawn(async move {
                router.execute_build(worker_job).await;
            });
            return Ok(json!({"build":job.snapshot()}));
        }
        let keys = if call.method == "build.finish" {
            vec!["buildId", "replaceRunId"]
        } else {
            vec!["buildId"]
        };
        exact_keys(params, &keys)?;
        let id = text(params, "buildId")?;
        if call.contribution_id != "cadre.game-preview.editor" {
            return Err(owner_required());
        }
        let job = {
            let mut registry = self.0.builds.lock().unwrap();
            registry.prune();
            if let Some(quote) = registry.quotes.get(id) {
                if call.method == "build.cancel"
                    && quote.matches(&call.context, instance, generation)
                    && quote.requester.connection_id == ctx.connection_id()
                {
                    quote.cancelled.store(true, Ordering::SeqCst);
                    registry.quotes.remove(id);
                    return Ok(json!({"cancelled":true}));
                }
            }
            registry.jobs.get(id).cloned().ok_or_else(build_gone)?
        };
        if !job.quote.matches(&call.context, instance, generation)
            || job.quote.requester.connection_id != ctx.connection_id()
        {
            return Err(owner_required());
        }
        let workspace = self
            .authorize(
                &call.context,
                requester_of(ctx),
                Some(job.quote.root.clone()),
            )
            .await;
        match workspace {
            Ok(workspace) if workspace.role == Role::Owner => {}
            Ok(_) => {
                job.cancel();
                return Err(owner_required());
            }
            Err(error) => {
                if error.code != "PREVIEW_BUSY" {
                    job.cancel();
                }
                return Err(error);
            }
        }
        admission.check()?;
        self.admitted(generation)?;
        match call.method.as_str() {
            "build.poll" => Ok(json!({"build":job.snapshot()})),
            "build.cancel" => {
                job.cancel();
                let mut progress = job.progress.lock().unwrap();
                let published = progress.published_run.clone();
                if progress.finished.is_some() {
                    progress.capture.take();
                    progress.state = "cancelled";
                }
                drop(progress);
                if let Some(id) = published {
                    if let Some(run) = self.0.runs.lock().unwrap().get(&id) {
                        run.cancel();
                    }
                }
                Ok(json!({"build":job.snapshot()}))
            }
            "build.finish" => {
                self.finish_build(call, params, ctx, generation, admission, job)
                    .await
            }
            _ => Err(bad_params()),
        }
    }

    async fn build_lifecycle(&self, job: &build::Job) -> StudioResult<Workspace> {
        self.admitted(job.quote.generation)?;
        if job.cancelled() {
            return Err(build_cancelled());
        }
        let workspace = self
            .authorize(
                &job.quote.context,
                job.quote.requester.clone(),
                Some(job.quote.root.clone()),
            )
            .await?;
        self.admitted(job.quote.generation)?;
        if workspace.role != Role::Owner || job.cancelled() {
            return Err(build_cancelled());
        }
        Ok(workspace)
    }

    async fn execute_build(&self, job: Arc<build::Job>) {
        let result = async {
            let workspace = self.build_lifecycle(&job).await?;
            let manager = self.0.writer_manager.as_ref().ok_or_else(|| StudioError::recoverable("BUILD_CUSTODY_UNAVAILABLE", "This daemon cannot coordinate build writes."))?;
            let fence = manager.exclusive_worktree(std::path::Path::new(&workspace.root)).await.map_err(|_| StudioError::recoverable("BUILD_WORKSPACE_BUSY", "Stop the native writer or exclusive operation using this workspace before building."))?;
            job.resources.lock().unwrap().as_mut().ok_or_else(build_cancelled)?.fence = Some(fence);
            self.build_lifecycle(&job).await?;
            let router = self.clone();
            let worker_job = job.clone();
            let runtime = tokio::runtime::Handle::current();
            let blocking = tokio::task::spawn_blocking(move || {
                let job = worker_job;
                job.quote.plan.recheck(&job.quote.root)?;
                let exact_checkout=if let Some(commit)=&job.quote.exact_commit {
                    Some(runtime.block_on(build::exact_source::Checkout::create(&job.quote.root,commit))?)
                }else{None};
                let build_root=exact_checkout.as_ref().map(|checkout|&checkout.root).unwrap_or(&job.quote.root);
                job.quote.plan.recheck(build_root)?;
                runtime.block_on(router.build_lifecycle(&job))?;
                job.progress.lock().unwrap().state = "running";
                let monitor_router = router.clone();
                let monitor_job = job.clone();
                let monitor = runtime.spawn(async move {
                    loop {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        if monitor_job.cancelled() || monitor_router.admitted(monitor_job.quote.generation).is_err() {
                            monitor_job.cancel(); break;
                        }
                        if monitor_router.build_lifecycle(&monitor_job).await.is_err() {
                            monitor_job.cancel(); break;
                        }
                    }
                });
                let exit = runtime.block_on(build::run(build_root, &job.quote.plan, job.quote.cancelled.clone(), job.output.clone(), job.exit_observed.clone(), build::BUILD_TIMEOUT));
                monitor.abort();
                let exit = exit.map_err(|_| StudioError::recoverable("BUILD_PROCESS_FAILED", "The build process could not complete. Inspect the diagnostics before retrying."))?;
                job.progress.lock().unwrap().exit_code = exit.status.code();
                if exit.timed_out { return Err(StudioError::recoverable("BUILD_TIMEOUT", "The build exceeded five minutes and was stopped. The current preview was kept.")); }
                if exit.cancelled || job.cancelled() { return Err(build_cancelled()); }
                if !exit.status.success() { return Err(StudioError::recoverable("BUILD_FAILED", "The build failed. Read its diagnostics; the current preview was kept.")); }
                runtime.block_on(router.build_lifecycle(&job))?;
                job.progress.lock().unwrap().state = "capturing";
                let confined = crate::web_preview::snapshot::confined_entry_check(build_root).map_err(|_| unavailable())?;
                let check = |fd: crate::web_preview::fs_ops::EntryRef<'_>| {
                    if exact_checkout.is_some() {
                        // This is the daemon-owned exact checkout, not a live workspace grant.
                        confined(fd)
                    } else {
                        runtime.block_on(router.0.authorizer.authorize_capture_entry(&job.quote.requester, build_root, fd))
                    }
                };
                let capture = Capture::create(build_root, &job.quote.plan.directory, &job.quote.plan.entry, &job.quote.cancelled, &check).map_err(|_| StudioError::recoverable("BUILD_OUTPUT_REFUSED", "The build succeeded, but its selected output could not be captured. Choose a bounded public HTML export without links or special files. The current preview was kept."))?;
                runtime.block_on(router.build_lifecycle(&job))?;
                if let (Some(checkout),Some(commit))=(&exact_checkout,&job.quote.exact_commit){runtime.block_on(checkout.verify(commit))?;}
                let requested_root=crate::web_preview::fs_ops::kernel_path(&job.quote.root).map_err(|_|unavailable())?.to_string_lossy().into_owned();
                let build_root_path=crate::web_preview::fs_ops::kernel_path(build_root).map_err(|_|unavailable())?.to_string_lossy().into_owned();
                let exact_proof=exact_checkout.as_ref().and_then(|checkout|job.quote.exact_commit.as_ref().map(|commit|crate::web_preview::hidden_playtest::HiddenExactBuild{requested_root:requested_root.clone(),checkout_head:commit.clone(),input_tree:checkout.input_tree.clone(),output_revision:capture.info().revision.clone()}));
                let mut warning=None;
                if let Some(postbuild)=&router.0.postbuild {
                    let req = crate::PostbuildRequest {
                        workspace: requested_root.clone(),
                        build_root: build_root_path,
                        directory: job.quote.plan.directory.clone(),
                        entry: job.quote.plan.entry.clone(),
                        expected_revision: capture.info().revision.clone(),
                        session_id: job.quote.context.session_id.clone(),
                        owner_id: job.quote.requester.identity.as_ref().map(|i| i.user_id.clone()),
                        exact_proof: exact_proof.and_then(|p| serde_json::to_value(p).ok()),
                    };
                    if let Err(error)=runtime.block_on(postbuild.trigger_after_build(req)) {
                        warning=Some(format!("Build succeeded; automatic playtest could not start: {error}"));
                    }
                }
                Ok::<_,StudioError>((capture,warning))
            });
            // No timeout/drop of this join: the bounded worker keeps its fence
            // through a stalled filesystem operation and observed process exit.
            blocking.await.map_err(|_| StudioError::recoverable("BUILD_COMPLETION_UNKNOWN", "Build completion is unknown. No preview was published; inspect the project before retrying."))?
        }.await;
        let exit_code = job.progress.lock().unwrap().exit_code;
        match result {
            Ok((capture, warning)) => job.finish("ready", warning, exit_code, Some(capture)),
            Err(error) => {
                if job.exit_observed.load(Ordering::SeqCst) {
                    job.finish(
                        if job.cancelled() {
                            "cancelled"
                        } else {
                            "failed"
                        },
                        Some(error.message),
                        exit_code,
                        None,
                    );
                } else {
                    let mut progress = job.progress.lock().unwrap();
                    progress.state = "uncertain";
                    progress.error = Some("Process exit is unconfirmed. Build custody is retained until this daemon restarts; no preview was published.".into());
                }
            }
        }
        job.release_observed();
    }

    async fn finish_build(
        &self,
        call: &PluginCall,
        params: &Value,
        ctx: &dyn ReplyContext,
        generation: u64,
        admission: &Admission,
        job: Arc<build::Job>,
    ) -> StudioResult<Value> {
        self.build_lifecycle(&job).await?;
        let replace = params["replaceRunId"].as_str().filter(|id| !id.is_empty());
        if !params["replaceRunId"].is_null() && replace.is_none() {
            return Err(bad_params());
        }
        let publication_id = uuid::Uuid::new_v4().to_string();
        let capture = {
            let mut progress = job.progress.lock().unwrap();
            if progress.state != "ready" {
                return Err(build_gone());
            }
            let capture = progress.capture.take().ok_or_else(build_gone)?;
            progress.state = "publishing";
            progress.publication = Some(publication_id.clone());
            progress.finished = None;
            capture
        };
        let mut publication = Publication {
            job: job.clone(),
            id: publication_id.clone(),
            committed: false,
        };
        let info = capture.info().clone();
        let source = capture.source_watch();
        let preview = StaticPreview::start(capture)
            .await
            .map_err(|_| unavailable())?;
        self.build_lifecycle(&job).await?;
        self.authorize(
            &call.context,
            requester_of(ctx),
            Some(job.quote.root.clone()),
        )
        .await?;
        let mut runs = self.0.runs.lock().unwrap();
        let mut progress = job.progress.lock().unwrap();
        admission.check()?;
        self.admitted(generation)?;
        if job.cancelled_with(&progress) {
            return Err(build_cancelled());
        }
        if progress.state != "publishing"
            || progress.publication.as_deref() != Some(publication_id.as_str())
        {
            return Err(build_gone());
        }
        runs.retain(|_, run| run.active());
        let existing = runs
            .values()
            .find(|run| run.context == call.context && run.instance == job.quote.instance)
            .cloned();
        if existing.as_ref().map(|run| run.id.as_str()) != replace {
            return Err(StudioError::recoverable(
                "BUILD_PLAYER_CHANGED",
                "The active player changed. The new build was not attached.",
            ));
        }
        if existing.is_none() && runs.len() >= 8 {
            return Err(build_busy());
        }
        let run = Arc::new(Run {
            id: uuid::Uuid::new_v4().to_string(),
            context: call.context.clone(),
            instance: job.quote.instance.clone(),
            owner: ctx.connection_id().into(),
            generation,
            root: job.quote.root.clone(),
            info,
            source,
            preview: Mutex::new(Some(preview)),
            native: Mutex::new(None),
            cancelled: Arc::new(AtomicBool::new(false)),
            stale: AtomicBool::new(false),
            last_check: Mutex::new(None),
            phone: Mutex::new(None),
            phone_starting: AtomicBool::new(false),
            value_operation: Arc::new(Semaphore::new(1)),
            prepared_values: Mutex::new(None),
        });
        // All refusal points precede the old player's stop. Served bytes are
        // already frozen; publishing never recaptures mutable output by path.
        if let Some(existing) = existing {
            existing.cancel();
            runs.remove(&existing.id);
        }
        let answer = json!({"run":run.snapshot()});
        runs.insert(run.id.clone(), run);
        progress.state = "published";
        progress.error = None;
        progress.capture = None;
        progress.finished = Some(Instant::now());
        progress.published_run = Some(answer["run"]["id"].as_str().unwrap().to_owned());
        progress.publication = None;
        publication.committed = true;
        Ok(answer)
    }
}

/// Taking a capture is an owned publication admission. A competing request
/// never finalizes this attempt, and a discarded RPC cannot strand its status.
struct Publication {
    job: Arc<build::Job>,
    id: String,
    committed: bool,
}
impl Drop for Publication {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let mut progress = self.job.progress.lock().unwrap();
        if progress.state == "publishing"
            && progress.publication.as_deref() == Some(self.id.as_str())
        {
            progress.state = if self.job.quote.cancelled.load(Ordering::SeqCst) {
                "cancelled"
            } else {
                "failed"
            };
            progress.error = Some("The preview publication ended before completion. The previous player was kept; build again before retrying.".into());
            progress.capture.take();
            progress.publication = None;
            progress.finished = Some(Instant::now());
        }
    }
}

fn exact_keys(params: &Value, keys: &[&str]) -> StudioResult<()> {
    if params.as_object().is_none_or(|object| {
        object.len() != keys.len() || object.keys().any(|key| !keys.contains(&key.as_str()))
    }) {
        return Err(bad_params());
    }
    Ok(())
}
fn build_busy() -> StudioError {
    StudioError::recoverable(
        "BUILD_BUSY",
        "Another build is active or retained. Cancel it or wait for its record to expire.",
    )
}
fn build_gone() -> StudioError {
    StudioError::recoverable(
        "BUILD_GONE",
        "This build or approval is no longer available. Review the build again.",
    )
}
fn build_cancelled() -> StudioError {
    StudioError::recoverable(
        "BUILD_CANCELLED",
        "The build was cancelled. The current preview was kept; no automatic retry was made.",
    )
}
