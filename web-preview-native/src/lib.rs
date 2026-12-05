//! Shared native library for `cadre-plugin-game-preview` and `cadre-plugin-phone-check`.

pub mod environment {
    pub mod json_edit;
}

#[cfg(any(target_os = "macos", windows))]
pub mod touch_controls;

#[cfg(any(target_os = "macos", windows))]
pub mod web_preview;

pub mod godot_play {
    pub use cadre_plugin_studio_common::godot_projects as projects;
    pub mod runtime {
        pub use cadre_plugin_studio_common::owned_child::OwnedChild;
    }
}

pub mod node_runtime {
    use std::path::PathBuf;
    use std::sync::Mutex;

    #[derive(Clone, Debug)]
    pub struct Located {
        pub path: PathBuf,
    }

    #[derive(Clone, Debug, Default)]
    pub struct Resolution {
        pub node: Option<Located>,
    }

    /// Cached Node runtime path populated from the kernel `cadre.runtime.node.resolve` service.
    #[derive(Default)]
    pub struct NodeRuntimeStore {
        cached: Mutex<Option<PathBuf>>,
    }

    impl NodeRuntimeStore {
        #[must_use]
        pub fn new() -> Self {
            Self::default()
        }

        pub fn set_path(&self, path: PathBuf) {
            *self.cached.lock().unwrap() = Some(path);
        }

        #[must_use]
        pub fn resolve(&self) -> Resolution {
            if let Some(over) = std::env::var_os("CADRE_PLUGIN_NODE").filter(|v| !v.is_empty()) {
                return Resolution {
                    node: Some(Located {
                        path: PathBuf::from(over),
                    }),
                };
            }
            let path = self.cached.lock().unwrap().clone();
            Resolution {
                node: path.map(|path| Located { path }),
            }
        }
    }
}

pub mod plugins {
    pub mod packages {
        use std::path::PathBuf;

        #[derive(Clone, Debug)]
        pub struct ServiceEntry {
            pub cwd: PathBuf,
            pub script: PathBuf,
        }
    }
}

pub mod asset_studio {
    #[cfg(any(target_os = "macos", windows))]
    use std::fs::File;

    use cadre_fs::{FsAccess, FsRequester};
    pub use cadre_plugin_studio_common::{StudioError, StudioResult};
    use cadre_protocol::generated::{PluginContextRef, Role};

    pub mod supervisor {
        use std::sync::Arc;
        pub type ServiceLocator =
            Arc<dyn Fn() -> Option<crate::plugins::packages::ServiceEntry> + Send + Sync>;
    }

    #[derive(Clone, Debug)]
    pub struct Workspace {
        pub root: String,
        pub role: Role,
    }

    impl Workspace {
        #[must_use]
        pub fn can_write(&self) -> bool {
            matches!(self.role, Role::Owner | Role::Collaborator)
        }
    }

    #[derive(Clone, Default)]
    pub struct StudioAuthorizer;

    impl StudioAuthorizer {
        pub fn role_of(&self, requester: &FsRequester) -> Option<Role> {
            match requester.connection_id.split_once("::role:") {
                Some((_, "owner")) => Some(Role::Owner),
                Some((_, "collaborator")) => Some(Role::Collaborator),
                Some((_, "observer")) => Some(Role::Observer),
                _ => None,
            }
        }

        pub async fn resolve_context(
            &self,
            context: &PluginContextRef,
            requester: &FsRequester,
            access: FsAccess,
        ) -> StudioResult<Workspace> {
            let role = self.role_of(requester).ok_or_else(|| {
                StudioError::denied("no-policy", "The caller has no role on this machine.")
            })?;
            if access == FsAccess::Write && role == Role::Observer {
                return Err(StudioError::denied(
                    "read-only",
                    "This session is read-only.",
                ));
            }
            let root = context
                .workspace_path
                .clone()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| StudioError::denied("no-workspace", "No authorized workspace."))?;
            Ok(Workspace { root, role })
        }

        #[cfg(any(target_os = "macos", windows))]
        pub async fn resolve_pinned_context(
            &self,
            context: &PluginContextRef,
            requester: &FsRequester,
            root: &File,
        ) -> StudioResult<Workspace> {
            let ws = self
                .resolve_context(context, requester, FsAccess::Read)
                .await?;
            let pinned = crate::web_preview::fs_ops::kernel_path(root).map_err(|err| {
                StudioError::recoverable("WORKSPACE_UNAVAILABLE", err.to_string())
            })?;
            let expected_dir =
                crate::web_preview::fs_ops::open_dir_nofollow(std::path::Path::new(&ws.root))
                    .map_err(|err| {
                        StudioError::recoverable("WORKSPACE_UNAVAILABLE", err.to_string())
                    })?;
            let expected =
                crate::web_preview::fs_ops::kernel_path(&expected_dir).map_err(|err| {
                    StudioError::recoverable("WORKSPACE_UNAVAILABLE", err.to_string())
                })?;
            if pinned != expected {
                return Err(StudioError::denied(
                    "workspace-moved",
                    "The authorized workspace changed.",
                ));
            }
            Ok(ws)
        }

        #[cfg(target_os = "macos")]
        pub async fn authorize_capture_entry(
            &self,
            requester: &FsRequester,
            root: &File,
            entry: std::os::fd::BorrowedFd<'_>,
        ) -> std::io::Result<()> {
            if self.role_of(requester) != Some(Role::Owner) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "Owner authority required.",
                ));
            }
            let check = crate::web_preview::snapshot::confined_entry_check(root)?;
            check(entry)
        }

        #[cfg(windows)]
        pub async fn authorize_capture_entry(
            &self,
            requester: &FsRequester,
            root: &File,
            entry: &File,
        ) -> std::io::Result<()> {
            if self.role_of(requester) != Some(Role::Owner) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "Owner authority required.",
                ));
            }
            let check = crate::web_preview::snapshot::confined_entry_check(root)?;
            check(entry)
        }
    }
}

fn canonical_connection_id(raw: &str) -> &str {
    let without_role = raw.split("::role:").next().unwrap_or(raw);
    without_role.strip_prefix("relay:").unwrap_or(without_role)
}

/// Match a stored role-tagged/relay-prefixed connection id against any raw or tagged form.
#[must_use]
pub fn same_connection(stored: &str, incoming: &str) -> bool {
    canonical_connection_id(stored) == canonical_connection_id(incoming)
}

/// Request sent over `cadre.phone-check.playtest@1` after a successful build in `cadre.game-preview`.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostbuildRequest {
    pub workspace: String,
    pub build_root: String,
    pub directory: String,
    pub entry: String,
    pub expected_revision: String,
    pub session_id: Option<String>,
    pub owner_id: Option<String>,
    pub exact_proof: Option<serde_json::Value>,
}

/// Abstract postbuild playtest hook backed by `cadre.phone-check.playtest@1` on the kernel `ServiceBus`.
#[async_trait::async_trait]
pub trait PostbuildHook: Send + Sync {
    async fn trigger_after_build(&self, req: PostbuildRequest) -> Result<(), String>;
}

/// Opaque exclusive-worktree guard held during preview builds and source-value saves.
pub type WorktreeGuard = Box<dyn Send + Sync>;

/// Abstract exclusive-worktree fence implemented via kernel `cadre.sessions.worktree.lock` / `unlock`.
#[async_trait::async_trait]
pub trait WorktreeLocker: Send + Sync {
    async fn exclusive_worktree(&self, path: &std::path::Path) -> Result<WorktreeGuard, String>;
}

/// Shared helper to construct an IPC `ReplyContext` + `PluginCall` from a v2 `CallRequest`.
pub mod ipc_shim {
    use cadre_fs::{CallerIdentity, ReplyContext};
    use cadre_plugin_sdk::CallRequest;
    use cadre_protocol::generated::{BinaryFrameHeader, DaemonEvent, PluginCall, PluginContextRef};

    pub struct IpcReplyContext {
        connection_id: String,
        identity: Option<CallerIdentity>,
        agent_session: Option<String>,
    }

    impl ReplyContext for IpcReplyContext {
        fn connection_id(&self) -> &str {
            &self.connection_id
        }

        fn identity(&self) -> Option<&CallerIdentity> {
            self.identity.as_ref()
        }

        fn agent_session(&self) -> Option<&str> {
            self.agent_session.as_deref()
        }

        fn reply(&self, _event: DaemonEvent) {}

        fn reply_binary(&self, _header: BinaryFrameHeader, _payload: &[u8]) {}
    }

    pub fn from_request(
        plugin_id: &str,
        default_contribution: &str,
        req: &CallRequest,
    ) -> (PluginCall, IpcReplyContext) {
        let raw_conn = req.caller.connection_id.as_deref().unwrap_or("local");
        let conn_prefix = if req.caller.is_relay && !raw_conn.starts_with("relay:") {
            format!("relay:{raw_conn}")
        } else {
            raw_conn.to_owned()
        };
        let effective_role = match req.caller.role.as_deref() {
            Some("owner") if req.can_write => "owner",
            Some("collaborator") if req.can_write => "collaborator",
            Some("observer") => "observer",
            Some("owner" | "collaborator") => "observer",
            _ => "none",
        };
        let connection_id = format!("{conn_prefix}::role:{effective_role}");
        let identity = req.caller.user_id.as_ref().map(|user_id| CallerIdentity {
            user_id: user_id.clone(),
            name: String::new(),
        });
        let ctx = IpcReplyContext {
            connection_id,
            identity,
            agent_session: req.caller.agent_session_id.clone(),
        };
        let contribution_id = req
            .caller
            .contribution_id
            .clone()
            .unwrap_or_else(|| default_contribution.to_owned());
        let call = PluginCall {
            r#type: PluginCall::TYPE.to_owned(),
            request_id: None,
            context: PluginContextRef {
                machine_id: std::env::var("CADRE_MACHINE_ID").unwrap_or_else(|_| "local".into()),
                session_id: req.caller.session_id.clone(),
                workspace_path: (!req.workspace.is_empty()).then(|| req.workspace.clone()),
            },
            plugin_id: plugin_id.to_owned(),
            contribution_id,
            instance_id: req.caller.instance_id.clone(),
            method: req.method.clone(),
            params: Some(req.params.clone()),
        };
        (call, ctx)
    }
}
