//! Gear Zero desktop HTTP, credentials and device authorization. No project state.
use crate::asset_studio::StudioError;
use cadre_archive::{HttpRequest, HttpTransport};
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};
type Result<T> = std::result::Result<T, StudioError>;
// The shared credential namespace: Gear Zero Sync's secrets file, which the asset library and Help
// read too. The namespaced id, because `migrate_plugin_ids` moved that file onto it.
const PLUGIN_ID: &str = crate::gear_zero_sync::PLUGIN_ID;
fn fail(code: &str, message: &str) -> StudioError {
    StudioError::new(code, message)
}
fn io(error: std::io::Error) -> StudioError {
    fail("PROJECT_IO", &error.to_string())
}
pub(crate) fn digest(bytes: &[u8]) -> String {
    crate::node_runtime::sha256_hex(bytes)
}
#[derive(Clone)]
pub(crate) struct Client {
    pub state_dir: PathBuf,
    pub plugin_id: &'static str,
    pub http: Arc<dyn HttpTransport>,
    #[allow(clippy::type_complexity)] // read in place; an alias would name a one-use type
    pub account_change_allowed: Arc<dyn Fn(&str) -> Result<()> + Send + Sync>,
}
impl Client {
    pub(crate) fn server_for(&self, params: &Value) -> Result<String> {
        let config = crate::paths::read_plugin_config(&self.state_dir, self.plugin_id);
        let selected = params
            .get("environment")
            .and_then(Value::as_str)
            .or_else(|| config.get("server").and_then(Value::as_str))
            .unwrap_or("https://zero-staging.alayalab.ai");
        let server = if selected == "preview" {
            config
                .get("previewUrl")
                .and_then(Value::as_str)
                .unwrap_or("")
        } else {
            selected
        }
        .trim()
        .trim_end_matches('/');
        // Only tagged revisions of our actual Preview service, never arbitrary run.app hosts.
        let preview = server
            .strip_prefix("https://pv-")
            .and_then(|value| {
                value.strip_suffix("---gear-zero-frontend-preview-pdmzyriria-an.a.run.app")
            })
            .is_some_and(|tag| {
                !tag.is_empty()
                    && tag.len() <= 60
                    && tag.as_bytes()[0].is_ascii_alphanumeric()
                    && tag.as_bytes()[tag.len() - 1].is_ascii_alphanumeric()
                    && tag
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            });
        if !matches!(
            server,
            "https://zero-staging.alayalab.ai"
                | "https://zero.alayalab.ai"
                | "https://gearzero.ai"
                | "http://127.0.0.1:8082"
        ) && !preview
        {
            return Err(fail(
                "SERVER_INVALID",
                "请选择 Staging、Production、本地测试环境，或填写当前 PR 的 Gear Zero Preview 地址。",
            ));
        }
        Ok(server.into())
    }
    pub(crate) fn server(&self) -> Result<String> {
        self.server_for(&Value::Null)
    }
    pub(crate) fn secret_key(server: &str, kind: &str) -> String {
        format!("{kind}-{}", digest(server.as_bytes()))
    }
    fn scoped_key(&self, server: &str, kind: &str) -> String {
        // The literal flat name, not the plugin id: this is a key *inside* the secrets file, which
        // the id rename does not rewrite, so a stored device login keeps answering to it.
        let kind = if kind == "device" && self.plugin_id == crate::gear_zero_assets::PLUGIN_ID {
            "device-gear-zero-assets".to_owned()
        } else {
            kind.to_owned()
        };
        Self::secret_key(server, &kind)
    }
    pub(crate) fn secret(&self, server: &str, kind: &str) -> Option<String> {
        crate::paths::plugin_secret(&self.state_dir, PLUGIN_ID, &self.scoped_key(server, kind))
    }
    pub(crate) fn put_secret(&self, server: &str, kind: &str, value: Option<String>) -> Result<()> {
        crate::paths::write_plugin_secrets(
            &self.state_dir,
            PLUGIN_ID,
            &BTreeMap::from([(self.scoped_key(server, kind), value)]),
        )
        .map_err(io)
    }
    pub(crate) async fn bytes(
        &self,
        server: &str,
        method: &'static str,
        path: &str,
        body: Option<Vec<u8>>,
        json_body: bool,
        auth: bool,
    ) -> Result<Vec<u8>> {
        let headers = vec![(
            "content-type".into(),
            if json_body {
                "application/json"
            } else {
                "application/octet-stream"
            }
            .into(),
        )];
        self.request(server, method, path, body, headers, auth)
            .await
    }

    pub(crate) async fn upload_chunk(
        &self,
        server: &str,
        path: &str,
        body: Vec<u8>,
        gzip: bool,
    ) -> Result<Vec<u8>> {
        let mut headers = vec![("content-type".into(), "application/octet-stream".into())];
        if gzip {
            headers.push(("content-encoding".into(), "gzip".into()));
        }
        self.request(server, "PUT", path, Some(body), headers, true)
            .await
    }

    async fn request(
        &self,
        server: &str,
        method: &'static str,
        path: &str,
        body: Option<Vec<u8>>,
        mut headers: Vec<(String, String)>,
        auth: bool,
    ) -> Result<Vec<u8>> {
        if auth {
            headers.push((
                "authorization".into(),
                format!(
                    "Bearer {}",
                    self.secret(server, "token")
                        .ok_or_else(|| fail("LOGIN_REQUIRED", "请先连接 Gear Zero。"))?
                ),
            ));
        }
        let request = HttpRequest {
            method,
            url: format!("{server}/api/desktop{path}"),
            headers,
            body,
        };
        let source = crate::gear_zero_sync::source::is_snapshot_request(method, path);
        let asset_file = path.starts_with("/generated-assets/")
            && ["/content", "/download", "/thumbnail"]
                .iter()
                .any(|suffix| path.ends_with(suffix));
        let response = if source {
            self.http
                .send_with_timeout(request, crate::gear_zero_sync::source::TIMEOUT)
                .await
        } else if asset_file {
            self.http.send_bounded(request, 32 * 1024 * 1024).await
        } else {
            self.http.send(request).await
        }
        .map_err(|error| {
            if source && matches!(error, cadre_archive::ArchiveError::Timeout) {
                return fail(
                    "SOURCE_TIMEOUT",
                    &format!(
                        "读取云端源码超过 {} 秒，可继续重试。",
                        crate::gear_zero_sync::source::TIMEOUT.as_secs()
                    ),
                );
            }
            if asset_file && matches!(error, cadre_archive::ArchiveError::ResponseTooLarge) {
                return fail("TOO_LARGE", "资产超过 32 MiB 下载上限。");
            }
            if asset_file && matches!(error, cadre_archive::ArchiveError::Timeout) {
                return fail(
                    "DOWNLOAD_TIMEOUT",
                    "资产下载超过 180 秒，请检查网络后重试。",
                );
            }
            fail(
                "NETWORK",
                if self.plugin_id == crate::gear_zero_assets::PLUGIN_ID {
                    "无法连接 Gear Zero，请稍后重试。"
                } else {
                    "无法连接 Gear Zero，请稍后重试。已上传的版本不会重复创建。"
                },
            )
        })?;
        if !response.ok() {
            if auth
                && response.status == 401
                && self.plugin_id == crate::gear_zero_assets::PLUGIN_ID
            {
                return Err(fail(
                    "LOGIN_REQUIRED",
                    "桌面登录已失效，请重新连接 Gear Zero。",
                ));
            }
            let value: Value = serde_json::from_slice(&response.body).unwrap_or(Value::Null);
            // This import limit is checked after idempotent operation lookup;
            // callers must distinguish proven absence from an uncertain timeout.
            if response.status == 429
                && method == "POST"
                && path.starts_with("/games/")
                && path.ends_with("/imports")
                && value["error"]["code"] == "too_many_imports"
            {
                return Err(fail(
                    "too_many_imports",
                    value["error"]["message"]
                        .as_str()
                        .unwrap_or("请先取消或完成其他待上传任务。"),
                ));
            }
            if response.status == 429 || response.status >= 500 {
                return Err(fail(
                    "NETWORK",
                    value["error"]["message"]
                        .as_str()
                        .unwrap_or("云端暂时无法响应，请稍后重试。"),
                ));
            }
            if path == "/presentation/localize" && response.status == 404 {
                return Err(fail(
                    "SERVER_UPDATE_REQUIRED",
                    "当前 Gear Zero 环境尚未支持名称生成，请更新服务端后重试。",
                ));
            }
            if path == "/games" && response.status == 404 {
                return Err(fail(
                    "SERVER_UPDATE_REQUIRED",
                    "当前 Gear Zero 环境尚未支持游戏列表，请更新服务端后重试。",
                ));
            }
            return Err(fail(
                value["error"]["code"].as_str().unwrap_or("GEAR_ZERO_ERROR"),
                value["error"]["message"]
                    .as_str()
                    .unwrap_or("Gear Zero 请求失败。"),
            ));
        }
        Ok(response.body)
    }
    pub(crate) async fn api(
        &self,
        server: &str,
        method: &'static str,
        path: &str,
        body: Option<Value>,
        auth: bool,
    ) -> Result<Value> {
        let bytes = self
            .bytes(
                server,
                method,
                path,
                body.map(|v| serde_json::to_vec(&v).unwrap()),
                true,
                auth,
            )
            .await?;
        serde_json::from_slice(&bytes)
            .map_err(|_| fail("SERVER_RESPONSE", "Gear Zero 返回了无效响应。"))
    }

    pub async fn start_login(&self, server: &str) -> Result<Value> {
        let verifier = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let result = self
            .api(
                server,
                "POST",
                "/devices",
                Some(json!({"name":"Gear Cadre on Mac", "challenge":digest(verifier.as_bytes())})),
                false,
            )
            .await?;
        Ok(
            json!({"deviceCode":result["deviceCode"],"verifier":verifier,"userCode":result["userCode"],"expiresIn":result["expiresIn"]}),
        )
    }
    pub fn save_login(&self, server: &str, result: &Value) -> Result<Value> {
        self.put_secret(
            server,
            "device",
            Some(
                json!({"deviceCode":result["deviceCode"],"verifier":result["verifier"]})
                    .to_string(),
            ),
        )?;
        let mut browser = cadre_process::command("/usr/bin/open")
            .arg(format!("{server}/desktop/connect"))
            .spawn()
            .map_err(io)?;
        std::thread::spawn(move || {
            let _ = browser.wait();
        });
        Ok(json!({"userCode":result["userCode"],"expiresIn":result["expiresIn"]}))
    }
    pub async fn poll_login(&self, server: &str) -> Result<Value> {
        let pending = self
            .secret(server, "device")
            .ok_or_else(|| fail("LOGIN_REQUIRED", "请重新开始连接。"))?;
        self.api(
            server,
            "POST",
            "/devices/poll",
            Some(
                serde_json::from_str(&pending)
                    .map_err(|_| fail("LOGIN_REQUIRED", "请重新开始连接。"))?,
            ),
            false,
        )
        .await
    }
    pub fn accept_login(&self, server: &str, result: &Value) -> Result<()> {
        let token = result["token"]
            .as_str()
            .filter(|t| t.starts_with("gzdesktop_"))
            .ok_or_else(|| fail("SERVER_RESPONSE", "登录响应无效。"))?;
        self.put_secret(server, "token", Some(token.into()))?;
        self.put_secret(server, "device", None)
    }
}
