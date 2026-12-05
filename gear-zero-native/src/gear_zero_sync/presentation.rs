use super::*;
use std::io::Read;

pub const LANGUAGES: &[&str] = &["zh", "en", "zh-Hant", "es", "ja", "ko"];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Content {
    pub language: String,
    #[serde(default)]
    pub supported_languages: Vec<String>,
    pub english_entry: String,
}
impl Content {
    pub fn validate(&self) -> Result<()> {
        if !LANGUAGES.contains(&self.language.as_str())
            || self.supported_languages.len() > LANGUAGES.len()
            || self
                .supported_languages
                .iter()
                .any(|l| !LANGUAGES.contains(&l.as_str()))
            || !["auto", "none", "index.html", "en/index.html"]
                .contains(&self.english_entry.as_str())
        {
            return Err(fail("LANGUAGE", "内容语言或英文入口配置无效。"));
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Cover {
    pub mode: String,
    pub language: Option<String>,
}
impl Default for Cover {
    fn default() -> Self {
        Self {
            mode: "preserve".into(),
            language: None,
        }
    }
}
impl Cover {
    pub fn validate(&self) -> Result<()> {
        if !["preserve", "generate", "screenshot"].contains(&self.mode.as_str())
            || self
                .language
                .as_ref()
                .is_some_and(|l| !LANGUAGES.contains(&l.as_str()))
        {
            return Err(fail("COVER", "封面选项无效。"));
        }
        Ok(())
    }
}

impl Router {
    pub(super) async fn localize_presentation(
        &self,
        server: &str,
        params: &Value,
        generation: u64,
    ) -> Result<Value> {
        let mut preview = Presentation {
            title: text(params, "title")?.into(),
            language: "zh".into(),
            description: match params.get("description") {
                None => String::new(),
                Some(Value::String(value)) => value.clone(),
                _ => return Err(fail("PRESENTATION", "玩法简介无效。")),
            },
            localized_titles: BTreeMap::new(),
            supported_languages: vec![],
            detected_from: None,
        };
        preview.validate()?;
        let token = self.secret(server, "token");
        let result = self
            .api(
                server,
                "POST",
                "/presentation/localize",
                Some(json!({"title":preview.title,"description":preview.description})),
                true,
            )
            .await?;
        self.check_generation(generation)?;
        if self.server()? != server || self.secret(server, "token") != token {
            return Err(fail(
                "ACCOUNT_CHANGED",
                "账号或环境已变化，请重新检查项目后重试。",
            ));
        }
        preview.localized_titles = serde_json::from_value(result["localizedTitles"].clone())
            .map_err(|_| fail("SERVER_RESPONSE", "生成的名称无效，请重试。"))?;
        if preview.localized_titles.len() != LANGUAGES.len()
            || LANGUAGES
                .iter()
                .any(|language| !preview.localized_titles.contains_key(*language))
        {
            return Err(fail("SERVER_RESPONSE", "生成的名称不完整，请重试。"));
        }
        preview.validate()?;
        Ok(json!({"localizedTitles":preview.localized_titles}))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Presentation {
    pub title: String,
    pub language: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub localized_titles: BTreeMap<String, String>,
    #[serde(default)]
    pub supported_languages: Vec<String>,
    #[serde(default)]
    pub detected_from: Option<String>,
}

impl Presentation {
    /// Detection hints are local UI metadata, not part of the cloud sync contract.
    pub fn cloud_value(&self) -> Value {
        json!({"title":self.title,"language":self.language,"description":self.description,"localizedTitles":self.localized_titles})
    }

    pub fn rename(&mut self, title: String) {
        for name in self.localized_titles.values_mut() {
            if name == &self.title {
                *name = title.clone();
            }
        }
        self.title = title;
        self.detected_from = None;
    }
    pub fn validate(&mut self) -> Result<()> {
        self.title = self.title.trim().into();
        self.description = self.description.trim().into();
        if self.title.is_empty()
            || self.title.chars().count() > 40
            || !LANGUAGES.contains(&self.language.as_str())
            || self.description.chars().count() > 2000
        {
            return Err(fail(
                "PRESENTATION",
                "请填写正式名称（最多 40 字）、语言和玩法简介（最多 2000 字）。",
            ));
        }
        for (language, title) in &mut self.localized_titles {
            *title = title.trim().into();
            if !LANGUAGES.contains(&language.as_str())
                || title.is_empty()
                || title.chars().count() > 40
            {
                return Err(fail("PRESENTATION", "本地化名称或语言无效。"));
            }
        }
        self.localized_titles
            .insert(self.language.clone(), self.title.clone());
        for language in LANGUAGES {
            self.localized_titles
                .entry((*language).into())
                .or_insert_with(|| self.title.clone());
        }
        if self
            .supported_languages
            .iter()
            .any(|lang| !LANGUAGES.contains(&lang.as_str()))
            || self.detected_from.as_deref().is_some_and(|source| {
                !["project.godot", "index.html", "package.json", "README.md"].contains(&source)
            })
        {
            return Err(fail("PRESENTATION", "项目识别信息无效。"));
        }
        Ok(())
    }
}

fn read(root: &Path, name: &str) -> String {
    let Ok(path) = project::contained(root, name) else {
        return String::new();
    };
    let mut value = String::new();
    if let Ok(file) = std::fs::File::open(path) {
        let _ = file.take(128 * 1024).read_to_string(&mut value);
    }
    value
}

fn language(title: &str) -> &'static str {
    if title
        .chars()
        .any(|c| ('\u{3040}'..='\u{30ff}').contains(&c))
    {
        "ja"
    } else if title
        .chars()
        .any(|c| ('\u{ac00}'..='\u{d7af}').contains(&c))
    {
        "ko"
    } else if title
        .chars()
        .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
    {
        "zh"
    } else {
        "en"
    }
}

pub fn detect(root: &Path) -> Presentation {
    let godot = read(root, "project.godot");
    let mut detected_from = None;
    let mut title = godot
        .lines()
        .filter_map(|line| line.trim().split_once('='))
        .find(|(key, _)| key.trim() == "config/name")
        .and_then(|(_, value)| serde_json::from_str::<String>(value.trim()).ok())
        .unwrap_or_default()
        .trim()
        .to_owned();
    if !title.is_empty() {
        detected_from = Some("project.godot".into());
    }
    if title.is_empty() {
        let html = read(root, "index.html");
        let lower = html.to_ascii_lowercase();
        if let Some(start) = lower.find("<title") {
            if let Some(end) = lower[start..].find("</title>") {
                if let Some(open) = lower[start..start + end].find('>') {
                    title = html[start + open + 1..start + end]
                        .trim()
                        .replace("&amp;", "&")
                        .replace("&quot;", "\"")
                        .replace("&#39;", "'")
                        .replace("&lt;", "<")
                        .replace("&gt;", ">");
                    detected_from = Some("index.html".into());
                }
            }
        }
    }
    let package: Value = serde_json::from_str(&read(root, "package.json")).unwrap_or(Value::Null);
    if title.is_empty() {
        title = package["productName"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| package["name"].as_str())
            .unwrap_or_default()
            .trim()
            .into();
        if !title.is_empty() {
            detected_from = Some("package.json".into());
        }
    }
    let readme = read(root, "README.md");
    let heading = readme
        .lines()
        .find_map(|line| line.strip_prefix("# "))
        .unwrap_or_default();
    let names: Vec<&str> = heading
        .split(['·', '|'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if title.is_empty() {
        title = names.first().copied().unwrap_or_default().into();
        if !title.is_empty() {
            detected_from = Some("README.md".into());
        }
    }
    title = title.chars().take(40).collect();
    let mut localized_titles = BTreeMap::new();
    // A bilingual heading is an explicit known name, not an automatic translation.
    if names.contains(&title.as_str()) {
        for name in names {
            if name.chars().count() <= 40 {
                localized_titles.insert(language(name).into(), name.into());
            }
        }
    }
    let description = readme
        .split("\n\n")
        .map(str::trim)
        .find(|p| !p.is_empty() && !p.starts_with(['#', '!', '-', '`', '|', '<']))
        .unwrap_or_else(|| package["description"].as_str().unwrap_or_default())
        .chars()
        .take(2000)
        .collect();
    if !title.is_empty() {
        localized_titles.insert(language(&title).into(), title.clone());
        for language in LANGUAGES {
            localized_titles
                .entry((*language).into())
                .or_insert_with(|| title.clone());
        }
    }
    let supported_languages = detect_languages(root);
    Presentation {
        language: language(&title).into(),
        title,
        description,
        localized_titles,
        supported_languages,
        detected_from,
    }
}

fn detect_languages(root: &Path) -> Vec<String> {
    let catalog = read(root, "locales/catalog.json");
    let Ok(value) = serde_json::from_str::<Value>(&catalog) else {
        return vec![];
    };
    let Some(entries) = value.as_object() else {
        return vec![];
    };
    LANGUAGES
        .iter()
        .filter(|language| {
            entries
                .values()
                .any(|entry| entry.get(**language).is_some())
        })
        .map(|language| (*language).into())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::ServicePlugin;
    use cadre_archive::{ArchiveError, HttpResponse};

    struct NoSessions;
    impl crate::asset_studio::SessionWorkspaces for NoSessions {
        fn cwd_of(&self, _: &str) -> Option<String> {
            None
        }
    }
    struct PreviewHttp {
        status: u16,
        value: Value,
        calls: Mutex<Vec<HttpRequest>>,
    }
    #[async_trait::async_trait]
    impl HttpTransport for PreviewHttp {
        async fn send(
            &self,
            request: HttpRequest,
        ) -> std::result::Result<HttpResponse, ArchiveError> {
            self.calls.lock().unwrap().push(request);
            Ok(HttpResponse {
                status: self.status,
                body: serde_json::to_vec(&self.value).unwrap(),
            })
        }
    }
    fn preview_fixture(root: &Path, status: u16, value: Value) -> (Router, Arc<PreviewHttp>) {
        let authorizer = StudioAuthorizer::new(
            Arc::new(NoSessions),
            Arc::new(cadre_fs::FsAuthorizer::new(
                cadre_fs::FsRootSources::new().build(),
                Arc::new(|_| Some(Role::Owner)),
            )),
        );
        let mut router = Router::new(authorizer, root.to_owned());
        let http = Arc::new(PreviewHttp {
            status,
            value,
            calls: Mutex::new(vec![]),
        });
        Arc::get_mut(&mut router.0).unwrap().http = http.clone();
        router.set_enabled(true);
        router
            .put_secret(
                &router.server().unwrap(),
                "token",
                Some("device-token".into()),
            )
            .unwrap();
        (router, http)
    }
    fn names() -> Value {
        json!({"localizedTitles":{"zh":"模型中文","en":"Pond Kitchen","zh-Hant":"魚塘小館","ja":"池の食堂","ko":"연못 식당","es":"Cocina del estanque"}})
    }
    #[tokio::test]
    async fn preview_forwards_device_auth_without_saving_a_project() {
        let dir = tempfile::tempdir().unwrap();
        let (router, http) = preview_fixture(dir.path(), 200, names());
        let server = router.server().unwrap();
        let result = router
            .localize_presentation(
                &server,
                &json!({"title":" 鱼塘小馆 ","description":" 钓鱼、做菜。 "}),
                router.generation(),
            )
            .await
            .unwrap();
        assert_eq!(result["localizedTitles"]["zh"], "鱼塘小馆");
        assert_eq!(result["localizedTitles"]["en"], "Pond Kitchen");
        let calls = http.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].method, "POST");
        assert_eq!(
            calls[0].url,
            format!("{server}/api/desktop/presentation/localize")
        );
        assert!(calls[0]
            .headers
            .contains(&("authorization".into(), "Bearer device-token".into())));
        assert_eq!(
            serde_json::from_slice::<Value>(calls[0].body.as_ref().unwrap()).unwrap(),
            json!({"title":"鱼塘小馆","description":"钓鱼、做菜。"})
        );
        assert!(!dir.path().join(PLUGIN_ID).exists());
        assert!(METHODS.contains(&"presentation.localize"));
    }
    #[tokio::test]
    async fn preview_rejects_invalid_input_partial_output_and_old_servers() {
        let dir = tempfile::tempdir().unwrap();
        let (router, http) = preview_fixture(dir.path(), 200, names());
        for params in [
            json!({"title":" "}),
            json!({"title":"字".repeat(41)}),
            json!({"title":"鱼塘","description":false}),
            json!({"title":"鱼塘","description":"字".repeat(2001)}),
        ] {
            assert!(router
                .localize_presentation(&router.server().unwrap(), &params, router.generation())
                .await
                .is_err());
        }
        assert!(http.calls.lock().unwrap().is_empty());
        let mut too_long = names();
        too_long["localizedTitles"]["ja"] = json!("字".repeat(41));
        for value in [json!({"localizedTitles":{"en":"Partial"}}), too_long] {
            let (router, _) = preview_fixture(dir.path(), 200, value);
            assert!(router
                .localize_presentation(
                    &router.server().unwrap(),
                    &json!({"title":"鱼塘"}),
                    router.generation()
                )
                .await
                .is_err());
        }
        let (router, _) = preview_fixture(dir.path(), 404, Value::Null);
        let error = router
            .localize_presentation(
                &router.server().unwrap(),
                &json!({"title":"鱼塘"}),
                router.generation(),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code, "SERVER_UPDATE_REQUIRED");
        router
            .put_secret(&router.server().unwrap(), "token", None)
            .unwrap();
        let error = router
            .localize_presentation(
                &router.server().unwrap(),
                &json!({"title":"鱼塘"}),
                router.generation(),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code, "LOGIN_REQUIRED");
    }
    #[test]
    fn official_godot_and_bilingual_names_win_over_folder() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("project.godot"),
            "[application]\nconfig/name=\"鱼塘小馆\"\n",
        )
        .unwrap();
        std::fs::write(
            root.path().join("README.md"),
            "# 鱼塘小馆 · Pond & Plate\n\n钓鱼、做菜。\n",
        )
        .unwrap();
        let p = detect(root.path());
        assert_eq!(p.title, "鱼塘小馆");
        assert_eq!(p.localized_titles["en"], "Pond & Plate");
        assert_eq!(p.description, "钓鱼、做菜。");
    }
    #[test]
    fn graveyard_title_and_six_languages_keep_source_names() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("project.godot"),
            "[application]\nconfig/name=\"GRAVEYARD SHIFT\"\n",
        )
        .unwrap();
        std::fs::create_dir(root.path().join("locales")).unwrap();
        std::fs::write(root.path().join("locales/catalog.json"), r#"{"start":{"zh":"开始","en":"Start","zh-Hant":"開始","es":"Inicio","ja":"開始","ko":"시작"}}"#).unwrap();
        let p = detect(root.path());
        assert_eq!(p.title, "GRAVEYARD SHIFT");
        assert_eq!(p.detected_from.as_deref(), Some("project.godot"));
        assert_eq!(p.supported_languages.len(), 6);
        assert_eq!(p.localized_titles.len(), 6);
        assert!(p
            .localized_titles
            .values()
            .all(|name| name == "GRAVEYARD SHIFT"));
        assert!(p.cloud_value().get("detectedFrom").is_none());
        assert!(p.cloud_value().get("supportedLanguages").is_none());
    }
    #[test]
    fn web_application_title_and_missing_name() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(detect(root.path()).title, "");
        std::fs::write(
            root.path().join("index.html"),
            "<TITLE data-app='yes'>Pond &amp; Plate</TITLE>",
        )
        .unwrap();
        assert_eq!(detect(root.path()).title, "Pond & Plate");
    }
}
