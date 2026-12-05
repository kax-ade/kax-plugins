use super::store::Locked;
use super::*;

#[derive(Clone)]
pub struct Coordinator {
    pub store: Store,
    native: Option<crate::SessionHub>,
}
#[derive(Clone, Debug)]
pub struct Create {
    pub operation_id: Uuid,
    pub title: String,
    pub vendor: String,
    pub model: Option<String>,
    pub prompt: String,
}
impl Coordinator {
    pub(crate) fn nested(&self) -> nested::Authority {
        self.store.nested()
    }
    pub(crate) async fn original_base(&self, root: &Path) -> Result<String> {
        match self.nested().original(root).await? {
            Some(snapshot) => snapshot
                .commit
                .ok_or("The accepted nested snapshot has no commit.".into()),
            None => git::head(root).await,
        }
    }
    pub fn new(store: Store) -> Self {
        Self {
            store,
            native: None,
        }
    }
    pub fn with_native(store: Store, native: impl Into<crate::SessionHub>) -> Self {
        Self {
            store,
            native: Some(native.into()),
        }
    }
    async fn exclusive(&self, path: &Path) -> Result<Option<crate::WorktreeGuard>> {
        match &self.native {
            Some(native) => native.exclusive_worktree(path).await.map(Some),
            None => Ok(None),
        }
    }
    async fn project(&self, root: &Path) -> Result<Locked> {
        let mut locked = self.store.lock(root)?;
        let repo = git::repository(root).await?;
        if let Some(project) = &locked.project {
            if project.repository != repo {
                return Err("This folder now belongs to another repository. Existing threads were retained.".into());
            }
        } else {
            locked.project = Some(Project {
                version: 1,
                root: DirectoryIdentity::read(root)?,
                repository: repo,
                runtime: self.store.runtime(),
                threads: vec![],
            });
        }
        Ok(locked)
    }
    pub async fn list(&self, root: &Path) -> Result<Project> {
        let mut locked = self.project(root).await?;
        locked.save()?;
        Ok(locked.project.take().unwrap())
    }
    pub async fn create(&self, root: &Path, request: Create) -> Result<Thread> {
        self.create_from(root, request, None).await
    }
    /// Internal build scheduler fork. The requested commit must descend from the current
    /// project head, and is part of the immutable operation retry. No native input is sent here.
    pub(crate) async fn create_from(
        &self,
        root: &Path,
        request: Create,
        base: Option<&str>,
    ) -> Result<Thread> {
        if request.operation_id.is_nil()
            || request.title.trim().is_empty()
            || request.title.len() > 200
            || request.prompt.trim().is_empty()
            || request.prompt.len() > 16000
            || !matches!(request.vendor.as_str(), "claude" | "codex")
            || request
                .model
                .as_ref()
                .is_some_and(|m| m.len() > 256 || m.is_empty())
        {
            return Err(
                "Choose a title, Claude/Codex provider and a request of at most 16,000 bytes."
                    .into(),
            );
        }
        let mut locked = self.project(root).await?;
        if let Some(t) = locked
            .project
            .as_ref()
            .unwrap()
            .threads
            .iter()
            .find(|t| t.operation_id == request.operation_id)
        {
            if t.title != request.title
                || t.vendor != request.vendor
                || t.model != request.model
                || base.is_some_and(|base| t.requested_base.as_deref().unwrap_or(&t.base) != base)
                || t.turns
                    .first()
                    .is_none_or(|turn| turn.prompt != request.prompt)
            {
                return Err(
                    "The create retry changed its original request. No thread was started.".into(),
                );
            }
            locked.save()?;
            return Ok(t.clone());
        }
        if locked.project.as_ref().unwrap().threads.len() >= 64 {
            return Err("This project already retains 64 threads. No work was discarded.".into());
        }
        git::branch(root).await?;
        let nested = self.nested().original(root).await?;
        let project_head = git::head(root).await?;
        let mut before = if let Some(base) = base {
            if !git::sha(base) {
                return Err("The build fork must name an exact commit.".into());
            }
            ancestor(root, &project_head, base).await?;
            base.to_owned()
        } else {
            project_head.clone()
        };
        if let Some(snapshot) = nested {
            let conversion = snapshot
                .commit
                .ok_or("The accepted nested snapshot has no commit.")?;
            if before == project_head {
                before = conversion;
            } else {
                ancestor(root, &conversion, &before).await.map_err(|_| "This work fork does not contain the current consented nested snapshot. Prepare a fresh repair; prior work was retained.".to_owned())?;
            }
        }
        let id = Uuid::new_v4();
        let worktree = self.store.worktree(id);
        let _execution = self.exclusive(&worktree).await?;
        let thread = Thread {
            id,
            operation_id: request.operation_id,
            title: request.title,
            revision: 0,
            phase: Phase::Preparing,
            branch: format!("cadre/thread/{}", id.simple()),
            worktree: worktree.clone(),
            worktree_identity: None,
            git_dir: None,
            repository: locked.project.as_ref().unwrap().repository.clone(),
            base: before.clone(),
            requested_base: base.map(str::to_owned),
            vendor: request.vendor,
            model: request.model,
            turns: vec![Turn {
                id: Uuid::new_v4(),
                prompt: request.prompt,
                before: before.clone(),
                after: None,
                changed: vec![],
                session_id: None,
                outcome: "prepared".into(),
            }],
            notes: vec![],
            landing: None,
            repair: None,
            error: None,
        };
        locked
            .project
            .as_mut()
            .unwrap()
            .threads
            .push(thread.clone());
        locked.save()?;
        let result: Result<Thread> = async {
            git::preserve(root, id, "turn/1/before", &before).await?;
            let worktree_arg = tool_path(&worktree)?;
            git::run(
                root,
                &[
                    "worktree",
                    "add",
                    "-b",
                    &thread.branch,
                    &worktree_arg,
                    &before,
                ],
            )
            .await?;
            let identity = DirectoryIdentity::read(&worktree)?;
            let t = locked.project.as_mut().unwrap().thread_mut(id)?;
            t.worktree_identity = Some(identity);
            t.git_dir = Some(git::administration(&worktree).await?);
            t.phase = Phase::Ready;
            t.change()?;
            locked.save()?;
            Ok(locked
                .project
                .as_ref()
                .unwrap()
                .threads
                .last()
                .unwrap()
                .clone())
        }
        .await;
        if let Err(error) = &result {
            let t = locked.project.as_mut().unwrap().thread_mut(id)?;
            t.phase = Phase::RecoveryRequired;
            t.error = Some(error.clone());
            t.change()?;
            locked.save()?;
        }
        result
    }
    pub async fn begin_turn(
        &self,
        root: &Path,
        id: Uuid,
        revision: u64,
        prompt: String,
        operation: Uuid,
    ) -> Result<Thread> {
        if operation.is_nil() || prompt.trim().is_empty() || prompt.len() > 16000 {
            return Err(
                "A turn needs an operation identity and a request of at most 16,000 bytes.".into(),
            );
        }
        let mut locked = self.project(root).await?;
        let t = locked.project.as_mut().unwrap().thread_mut(id)?;
        t.expect(revision)?;
        let _execution = self.exclusive(&t.worktree).await?;
        t.idle()?;
        check_thread(t).await?;
        if t.turns.last().is_none_or(|turn| turn.after.is_none()) {
            return Err("Checkpoint the previous turn before beginning another one.".into());
        }
        if t.turns.iter().any(|turn| turn.id == operation) {
            return Err(
                "This turn identity was already used. Refresh its result; it was not resent."
                    .into(),
            );
        }
        if t.turns.len() >= 64 {
            return Err(
                "This thread retains its 64 turns; start another thread to keep working.".into(),
            );
        }
        git::clean(&t.worktree).await?;
        git::no_nested(&t.worktree).await?;
        let before = git::head(&t.worktree).await?;
        git::preserve(
            root,
            id,
            &format!("turn/{}/before", t.turns.len() + 1),
            &before,
        )
        .await?;
        t.turns.push(Turn {
            id: operation,
            prompt,
            before,
            after: None,
            changed: vec![],
            session_id: None,
            outcome: "prepared".into(),
        });
        t.phase = Phase::Ready;
        t.landing = None;
        t.change()?;
        let result = t.clone();
        locked.save()?;
        Ok(result)
    }
    /// Reservation survives a lost caller. A second call never resends an uncertain request.
    pub async fn reserve_dispatch(&self, root: &Path, id: Uuid, revision: u64) -> Result<Thread> {
        if self.nested().pending(root)? {
            self.nested().original(root).await?;
        }
        let mut locked = self.project(root).await?;
        let t = locked.project.as_mut().unwrap().thread_mut(id)?;
        t.expect(revision)?;
        let _execution = self.exclusive(&t.worktree).await?;
        let repair = t.repair.is_some()
            && t.turns
                .last()
                .is_some_and(|turn| turn.outcome == "repair-awaiting-commit");
        if t.phase != Phase::Ready
            || (!repair && t.turns.last().is_none_or(|turn| turn.outcome != "prepared"))
        {
            return Err("This turn was already dispatched or needs a checkpoint.".into());
        }
        check_thread(t).await?;
        if repair {
            let repair = t.repair.as_ref().unwrap();
            // An already-contained source needs no merge; otherwise retain exactly this merge.
            let pending = git::run(&t.worktree, &["rev-parse", "--verify", "MERGE_HEAD"]).await;
            if pending.is_ok() {
                git::operations(&t.worktree, Some(&repair.source)).await?;
            } else {
                git::operations(&t.worktree, None).await?;
                ancestor(&t.worktree, &repair.source, &repair.destination).await?;
            }
        } else {
            git::clean(&t.worktree).await?;
        }
        git::no_nested(&t.worktree).await?;
        if git::head(&t.worktree).await? != t.turns.last().unwrap().before {
            return Err("The worktree changed before dispatch. Start a fresh turn.".into());
        }
        t.phase = Phase::Dispatching;
        t.turns.last_mut().unwrap().outcome = "dispatch-uncertain".into();
        t.change()?;
        let result = t.clone();
        locked.save()?;
        Ok(result)
    }
    pub async fn session_started(
        &self,
        root: &Path,
        id: Uuid,
        revision: u64,
        session_id: String,
    ) -> Result<Thread> {
        if session_id.is_empty() || session_id.len() > 256 {
            return Err("Invalid native session identity.".into());
        }
        let mut locked = self.project(root).await?;
        let t = locked.project.as_mut().unwrap().thread_mut(id)?;
        t.expect(revision)?;
        if t.phase != Phase::Dispatching {
            return Err("This dispatch was superseded.".into());
        }
        t.turns.last_mut().ok_or("Missing turn.")?.session_id = Some(session_id);
        t.phase = Phase::Working;
        t.change()?;
        let result = t.clone();
        locked.save()?;
        Ok(result)
    }
    /// Caller must stop and observe every managed native process before acquiring this checkpoint.
    pub async fn input_outcome(
        &self,
        root: &Path,
        id: Uuid,
        revision: u64,
        accepted: bool,
    ) -> Result<Thread> {
        let mut locked = self.project(root).await?;
        let t = locked.project.as_mut().unwrap().thread_mut(id)?;
        t.expect(revision)?;
        if t.phase != Phase::Working {
            return Err("This native input result was superseded.".into());
        }
        t.turns.last_mut().ok_or("Missing turn.")?.outcome = if accepted {
            "input-accepted"
        } else {
            "input-uncertain"
        }
        .into();
        if !accepted {
            t.error = Some(
                "Native input acceptance was not observed. The request was not resent.".into(),
            );
        }
        t.change()?;
        let result = t.clone();
        locked.save()?;
        Ok(result)
    }
    /// A local owner's explicit assertion after manual process cleanup, kept distinct from a
    /// native shutdown receipt. It permits a new checkpoint, never another dispatch or landing.
    pub async fn reconcile_project(&self, root: &Path, id: Uuid, revision: u64) -> Result<Thread> {
        let mut locked = self.project(root).await?;
        locked
            .project
            .as_mut()
            .unwrap()
            .thread_mut(id)?
            .expect(revision)?;
        for t in &mut locked.project.as_mut().unwrap().threads {
            if matches!(
                t.phase,
                Phase::Working
                    | Phase::Dispatching
                    | Phase::Checkpointing
                    | Phase::RecoveryRequired
            ) && t.worktree_identity.is_some()
            {
                t.turns.last_mut().ok_or("Missing turn.")?.outcome = "manually-reconciled".into();
                t.phase = Phase::RecoveryRequired;
                t.landing = None;
                t.error=Some("The local owner asserted that all project workers were stopped manually. A fresh checkpoint is required; no input was resent.".into());
                t.note("decision","Local owner explicitly asserted manual shutdown of every project worker. This is a caller assertion, not an observed native shutdown receipt.")?;
            }
        }
        let result = locked.project.as_mut().unwrap().thread_mut(id)?.clone();
        locked.save()?;
        Ok(result)
    }
    /// Caller must stop and observe every managed native process before acquiring this checkpoint.
    pub async fn checkpoint(
        &self,
        root: &Path,
        id: Uuid,
        revision: u64,
        settled: bool,
    ) -> Result<Thread> {
        self.checkpoint_admitted(root, id, revision, settled, None)
            .await
    }
    pub(crate) async fn checkpoint_admitted(
        &self,
        root: &Path,
        id: Uuid,
        revision: u64,
        settled: bool,
        admission: Option<LandingAdmission>,
    ) -> Result<Thread> {
        if !settled {
            return Err(
                "The native worker has not stopped; checkpoint and landing are blocked.".into(),
            );
        }
        let mut locked = self.project(root).await?;
        let t = locked.project.as_mut().unwrap().thread_mut(id)?;
        t.expect(revision)?;
        let _execution = self.exclusive(&t.worktree).await?;
        if matches!(t.phase, Phase::Deleted | Phase::Resolved | Phase::Preparing) {
            return Err("This thread cannot be checkpointed in its current state.".into());
        }
        check_thread(t).await?;
        let worktree = t.worktree.clone();
        let before = t.turns.last().ok_or("Missing turn.")?.before.clone();
        let turn_number = t.turns.len();
        if let Some(admission) = &admission {
            admission()?;
        }
        t.phase = Phase::Checkpointing;
        t.change()?;
        locked.save()?;
        let after = git::head(&worktree).await?;
        let changed = git::changed(&worktree, &before, &after).await?;
        if let Some(admission) = &admission {
            admission()?;
        }
        git::preserve(root, id, &format!("turn/{turn_number}/after"), &after).await?;
        if let Some(admission) = &admission {
            admission()?;
        }
        let t = locked.project.as_mut().unwrap().thread_mut(id)?;
        let turn = t.turns.last_mut().unwrap();
        turn.after = Some(after);
        turn.changed = changed;
        turn.outcome = "checkpointed-after-stop".into();
        t.phase = Phase::Ready;
        t.error = None;
        t.change()?;
        let result = t.clone();
        locked.save()?;
        Ok(result)
    }
    /// Recover only the directory admission interrupted immediately after worktree creation.
    /// This does not prove native worker settlement and cannot make a dispatch spendable again.
    pub async fn adopt_worktree(&self, root: &Path, id: Uuid, revision: u64) -> Result<Thread> {
        let mut locked = self.project(root).await?;
        let expected_repository = locked.project.as_ref().unwrap().repository.clone();
        let t = locked.project.as_mut().unwrap().thread_mut(id)?;
        t.expect(revision)?;
        let _execution = self.exclusive(&t.worktree).await?;
        if t.phase != Phase::RecoveryRequired
            || t.worktree_identity.is_some()
            || t.turns
                .iter()
                .any(|turn| turn.session_id.is_some() || turn.outcome != "prepared")
        {
            return Err("Only an interrupted worktree admission can be adopted here.".into());
        }
        let identity = DirectoryIdentity::read(&t.worktree)?;
        if identity.canonical != t.worktree
            || git::repository(&t.worktree).await? != expected_repository
            || git::branch(&t.worktree).await? != format!("refs/heads/{}", t.branch)
            || git::head(&t.worktree).await? != t.base
        {
            return Err("The retained worktree does not match the original admission. No Git operation was replayed.".into());
        }
        git::clean(&t.worktree).await?;
        git::no_nested(&t.worktree).await?;
        t.worktree_identity = Some(identity);
        t.git_dir = Some(git::administration(&t.worktree).await?);
        t.phase = Phase::Ready;
        t.error = None;
        t.change()?;
        let result = t.clone();
        locked.save()?;
        Ok(result)
    }
    pub async fn note(
        &self,
        root: &Path,
        id: Uuid,
        revision: u64,
        kind: &str,
        text: &str,
    ) -> Result<Thread> {
        let mut locked = self.project(root).await?;
        let t = locked.project.as_mut().unwrap().thread_mut(id)?;
        t.expect(revision)?;
        if t.phase == Phase::Deleted {
            return Err("Deleted threads retain their history without accepting new notes.".into());
        }
        t.note(kind, text)?;
        let result = t.clone();
        locked.save()?;
        Ok(result)
    }
    pub async fn lifecycle(
        &self,
        root: &Path,
        id: Uuid,
        revision: u64,
        action: &str,
    ) -> Result<Thread> {
        let mut locked = self.project(root).await?;
        let t = locked.project.as_mut().unwrap().thread_mut(id)?;
        t.expect(revision)?;
        let _execution = self.exclusive(&t.worktree).await?;
        match action {
            "resolve" | "delete" => {
                t.idle()?;
                if t.turns.last().is_some_and(|turn| turn.after.is_none()) {
                    return Err("Checkpoint the last turn before resolving or deleting it.".into());
                }
                t.phase = if action == "resolve" {
                    Phase::Resolved
                } else {
                    Phase::Deleted
                };
            }
            "reopen" if matches!(t.phase, Phase::Resolved | Phase::Deleted) => {
                check_thread(t).await?;
                t.phase = Phase::Ready;
            }
            _ => return Err("This thread lifecycle action is unavailable.".into()),
        }
        t.landing = None;
        t.change()?;
        let result = t.clone();
        locked.save()?;
        Ok(result)
    }
    pub async fn preview(&self, root: &Path, id: Uuid, revision: u64) -> Result<Thread> {
        let mut locked = self.project(root).await?;
        let t = locked.project.as_mut().unwrap().thread_mut(id)?;
        t.expect(revision)?;
        let _execution = self.exclusive(&t.worktree).await?;
        t.idle()?;
        check_thread(t).await?;
        let original = self.nested().original(root).await?;
        git::clean(&t.worktree).await?;
        git::no_nested(&t.worktree).await?;
        let source = git::head(&t.worktree).await?;
        if let Some(snapshot) = original {
            ancestor(root, snapshot.commit.as_deref().ok_or("Missing nested conversion commit.")?, &source).await.map_err(|_| "This candidate does not contain the current nested consent. Prepare a repair thread; old work was retained.".to_owned())?;
        }
        if t.turns
            .last()
            .is_none_or(|turn| turn.after.as_ref() != Some(&source))
        {
            return Err("The source changed after its checkpoint. Stop and checkpoint it again before landing.".into());
        }
        if let Some(repair) = &t.repair {
            ancestor(&t.worktree, &repair.destination, &source).await?;
            ancestor(&t.worktree, &repair.source, &source).await?;
        }
        let destination = git::head(root).await?;
        let destination_branch = git::branch(root).await?;
        ancestor(root, &destination, &source).await.map_err(|_| "The branches diverged. Prepare a repair thread; no merge was attempted in the project checkout.".to_owned())?;
        t.landing = Some(Landing {
            id: Uuid::new_v4(),
            destination,
            destination_branch,
            source,
            applied: false,
        });
        t.change()?;
        let result = t.clone();
        locked.save()?;
        Ok(result)
    }
    /// Prepare a merge in a separate worktree. Conflicts and staged files remain there for review.
    pub async fn repair(
        &self,
        root: &Path,
        id: Uuid,
        revision: u64,
        operation: Uuid,
    ) -> Result<Thread> {
        self.repair_admitted(root, id, revision, operation, None, None)
            .await
    }
    pub(crate) async fn repair_admitted(
        &self,
        root: &Path,
        id: Uuid,
        revision: u64,
        operation: Uuid,
        expected: Option<(&str, &str)>,
        admission: Option<LandingAdmission>,
    ) -> Result<Thread> {
        if let Some(admission) = &admission {
            admission()?;
        }
        let (original, source) = {
            let mut locked = self.project(root).await?;
            let t = locked.project.as_mut().unwrap().thread_mut(id)?;
            t.expect(revision)?;
            t.idle()?;
            check_thread(t).await?;
            git::clean(&t.worktree).await?;
            let source = git::head(&t.worktree).await?;
            git::no_nested(&t.worktree).await?;
            if let Some(repair) = &t.repair {
                ancestor(&t.worktree, &repair.destination, &source).await?;
                ancestor(&t.worktree, &repair.source, &source).await?;
            }
            if t.turns
                .last()
                .is_none_or(|turn| turn.after.as_ref() != Some(&source))
            {
                return Err("Checkpoint the source before preparing a repair.".into());
            }
            (t.clone(), source)
        };
        let _source = self.exclusive(&original.worktree).await?;
        if git::head(&original.worktree).await? != source {
            return Err("The source changed before repair.".into());
        }
        if let Some((expected_source, expected_destination)) = expected {
            if source != expected_source || self.original_base(root).await? != expected_destination
            {
                return Err(
                    "The recorded repair parents changed; preparation was not replayed.".into(),
                );
            }
        }
        if let Some(admission) = &admission {
            admission()?;
        }
        let request = Create { operation_id: operation, title: format!("Repair: {}", truncate_title(&original.title)),
            vendor: original.vendor, model: original.model,
            prompt: format!("Resolve the merge of {source} while preserving both parents. Review, test and commit in this repair worktree, then stop and checkpoint. Do not change the project checkout.") };
        let created = self.create(root, request).await?;
        let _execution = self.exclusive(&created.worktree).await?;
        let mut locked = self.project(root).await?;
        let source_thread = locked.project.as_mut().unwrap().thread_mut(id)?;
        source_thread.expect(revision)?;
        source_thread.idle()?;
        check_thread(source_thread).await?;
        if git::head(&source_thread.worktree).await? != source {
            return Err(
                "The source changed before repair; the unused worktree was retained.".into(),
            );
        }
        let t = locked.project.as_mut().unwrap().thread_mut(created.id)?;
        // Metadata is persisted before merge. An uncertain repair is never automatically replayed.
        if t.repair.is_some() {
            return Ok(t.clone());
        }
        t.idle()?;
        check_thread(t).await?;
        let destination = self.original_base(root).await?;
        git::clean(&t.worktree).await?;
        if destination != t.base
            || expected.is_some_and(|(expected_source, expected_destination)| {
                expected_source != source || expected_destination != destination
            })
        {
            return Err(
                "The destination advanced before repair; the unused worktree was retained.".into(),
            );
        }
        t.repair = Some(Repair {
            source: source.clone(),
            destination: destination.clone(),
            source_thread_id: id,
        });
        t.phase = Phase::Preparing;
        t.change()?;
        let worktree = t.worktree.clone();
        locked.save()?;
        if let Some(admission) = &admission {
            admission()?;
        }
        let merge = git::run(&worktree, &["merge", "--no-ff", "--no-commit", &source]).await;
        let pending = git::run(&worktree, &["rev-parse", "--verify", "MERGE_HEAD"]).await;
        let t = locked.project.as_mut().unwrap().thread_mut(created.id)?;
        if pending.as_ref().is_ok_and(|head| head.trim() == source)
            && git::head(&worktree).await? == destination
        {
            t.phase = Phase::Ready;
            t.turns.last_mut().unwrap().outcome = "repair-awaiting-commit".into();
            t.error = merge.err().map(|_| "Merge conflicts are isolated in this repair worktree. Resolve and commit them before checkpointing.".into());
        } else if merge.is_ok() && ancestor(&worktree, &source, &destination).await.is_ok() {
            t.phase = Phase::Ready;
            t.turns.last_mut().unwrap().outcome = "repair-awaiting-commit".into();
        } else {
            t.phase = Phase::RecoveryRequired;
            t.error = Some("The repair merge did not reach a recognized state. Inspect its retained worktree; it was not retried.".into());
        }
        t.change()?;
        let result = t.clone();
        locked.save()?;
        Ok(result)
    }
    pub async fn land(
        &self,
        root: &Path,
        id: Uuid,
        revision: u64,
        ticket: Uuid,
        settled: bool,
    ) -> Result<Thread> {
        self.land_admitted(root, id, revision, ticket, settled, None, true)
            .await
    }
    #[allow(clippy::too_many_arguments)] // Explicit first nested conversion approval is independent of ordinary settled-worker and late admission fences.
    pub(crate) async fn land_admitted(
        &self,
        root: &Path,
        id: Uuid,
        revision: u64,
        ticket: Uuid,
        settled: bool,
        admission: Option<LandingAdmission>,
        explicit_nested: bool,
    ) -> Result<Thread> {
        if !settled {
            return Err("A native worker still owns this worktree. Stop it before landing.".into());
        }
        let mut locked = self.project(root).await?;
        let t = locked.project.as_mut().unwrap().thread_mut(id)?;
        t.expect(revision)?;
        let _destination = self.exclusive(root).await?;
        let _execution = self.exclusive(&t.worktree).await?;
        t.idle()?;
        check_thread(t).await?;
        let landing = t
            .landing
            .clone()
            .filter(|l| l.id == ticket && !l.applied)
            .ok_or("This landing preview expired. Review a new preview.")?;
        self.nested().original(root).await?;
        git::clean(&t.worktree).await?;
        git::no_nested(&t.worktree).await?;
        if git::head(root).await? != landing.destination
            || git::branch(root).await? != landing.destination_branch
            || git::head(&t.worktree).await? != landing.source
        {
            return Err(
                "The destination branch or either revision changed. Review a new landing preview."
                    .into(),
            );
        }
        ancestor(root, &landing.destination, &landing.source).await?;
        let mut nested_landing = self
            .nested()
            .begin_landing(root, &landing.source, &t.worktree, explicit_nested)
            .await?;
        // A durable uncertainty marker prevents replay after a crash between Git and publication.
        t.phase = Phase::Checkpointing;
        t.change()?;
        locked.save()?;
        git::fast_forward_converted_admitted(
            root,
            &landing.destination,
            &landing.source,
            &landing.destination_branch,
            admission.as_deref(),
            nested_landing.as_mut(),
        )
        .await?;
        if git::head(root).await? != landing.source
            || git::branch(root).await? != landing.destination_branch
        {
            return Err("The destination changed during landing. Work and preservation refs were retained; inspect it before recovery.".into());
        }
        if let Some(nested) = &mut nested_landing {
            nested.finish(root).await?;
        }
        git::preserve(root, id, "landed", &landing.source).await?;
        let t = locked.project.as_mut().unwrap().thread_mut(id)?;
        t.phase = Phase::Ready;
        t.landing.as_mut().unwrap().applied = true;
        t.change()?;
        let result = t.clone();
        locked.save()?;
        Ok(result)
    }
}
async fn check_thread(t: &Thread) -> Result<()> {
    t.worktree_identity
        .as_ref()
        .ok_or("This thread's worktree was never admitted. Inspect it before recovering.")?
        .check()?;
    if git::repository(&t.worktree).await? != t.repository
        || t.git_dir.as_ref() != Some(&git::administration(&t.worktree).await?)
    {
        return Err(
            "The worktree Git directory or repository changed. No work was dispatched.".into(),
        );
    }
    if git::branch(&t.worktree).await? != format!("refs/heads/{}", t.branch) {
        return Err("The thread worktree is now on another branch; no command was sent.".into());
    }
    Ok(())
}
async fn ancestor(root: &Path, before: &str, after: &str) -> Result<()> {
    git::run(root, &["merge-base", "--is-ancestor", before, after])
        .await
        .map(|_| ())
}

fn truncate_title(title: &str) -> &str {
    let mut end = title.len().min(192);
    while !title.is_char_boundary(end) {
        end -= 1;
    }
    &title[..end]
}
