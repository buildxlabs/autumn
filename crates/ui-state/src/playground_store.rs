//! Session state for editing, validating and running a scratch provider.

use std::{collections::BTreeMap, future::Future, path::PathBuf, sync::Arc};

use domain::{ExtensionId, ExternalId};
use engine::{EngineServices, ScratchReport};
use futures::future::{Either, select};
use gpui_kit::{ClipboardItem, Context, Task};

use crate::{
    SettingFieldView, SettingValueView, bridge,
    entry_store::call,
    extensions_store::{kind_view, setting_value_engine},
};

/// A minimal inline torrent-provider package.
pub const SCRATCH_TEMPLATE: &str = r#"{
  "id": "scratch",
  "name": "Scratch",
  "version": "0.1.0",
  "api_version": 1,
  "type": "torrent-provider",
  "runtime": "luau",
  "author": "you",
  "permissions": { "hosts": [] },
  "settings": [],
  "payload": "return { search = function(request)\n  return {}\nend }"
}"#;

/// Request fields retained as typed, including unfinished numeric edits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlaygroundQuery {
    /// The provider's keyword.
    pub keyword: String,
    /// Comma-separated title variants for structured searches.
    pub titles: String,
    /// Season number.
    pub season: String,
    /// Episode number within the season.
    pub episode: String,
    /// Episode number from the first season.
    pub absolute_episode: String,
    /// AniDB anime id.
    pub anidb_aid: String,
    /// AniDB episode id.
    pub anidb_eid: String,
    /// An explicit session-only LAN host exception.
    pub lan_host: String,
}

impl PlaygroundQuery {
    fn provider_request(&self) -> Result<extensions::ProviderRequest, String> {
        let number = |value: &str, label: &str| {
            let value = value.trim();
            if value.is_empty() {
                Ok(None)
            } else {
                value
                    .parse::<u32>()
                    .map(Some)
                    .map_err(|_| format!("{label} must be a whole number."))
            }
        };
        let titles: Vec<String> = self
            .titles
            .split(',')
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(str::to_owned)
            .collect();
        let keyword = nonempty(&self.keyword)
            .or_else(|| titles.first().cloned())
            .ok_or_else(|| "Enter a keyword or fill in the titles.".to_owned())?;
        let mut request = extensions::ProviderRequest::keyword(keyword);
        request.absolute_episode = number(&self.absolute_episode, "Absolute episode")?;
        request.anidb_aid = number(&self.anidb_aid, "AniDB anime id")?;
        request.anidb_eid = number(&self.anidb_eid, "AniDB episode id")?;
        let season = number(&self.season, "Season")?;
        let episode = number(&self.episode, "Episode")?;
        if season.is_some() || episode.is_some() {
            let (Some(season @ 1..), Some(episode)) = (season, episode) else {
                return Err(
                    "Enter a season of at least 1 and an episode for a structured run.".to_owned(),
                );
            };
            request.episode = Some(extensions::EpisodeQuery {
                titles: std::iter::once(request.keyword.clone())
                    .chain(titles.into_iter().filter(|title| title != &request.keyword))
                    .collect(),
                season,
                episode,
            });
        }
        Ok(request)
    }
}

fn nonempty(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// Validated manifest fields and the scratch settings schema.
#[derive(Debug)]
pub struct PlaygroundManifest {
    /// Package identity and runtime.
    pub metadata: String,
    /// Hosts declared in the scratch manifest.
    pub hosts: Vec<String>,
    /// Fields from the scratch schema.
    pub settings: Vec<SettingFieldView>,
}

impl PlaygroundManifest {
    fn from_manifest(manifest: extensions::Manifest) -> Self {
        Self {
            metadata: format!(
                "{} · {} · {} · API {} · {} · {}",
                manifest.id.as_str(),
                manifest.name,
                manifest.version,
                manifest.api_version,
                manifest.kind.as_str(),
                manifest.payload.runtime()
            ),
            hosts: manifest.hosts.iter().map(ToString::to_string).collect(),
            settings: manifest
                .settings
                .into_iter()
                .map(|field| SettingFieldView {
                    key: field.key,
                    label: field.label,
                    description: field.description,
                    required: field.required,
                    kind: kind_view(field.kind),
                    value: SettingValueView::Unset,
                    secret_set: false,
                })
                .collect(),
        }
    }
}

/// A catalog or list entry that can fill the run form.
#[derive(Debug, Clone)]
pub struct PlaygroundMedia {
    /// Title displayed in the picker.
    pub title: String,
    aliases: Vec<String>,
    ids: Vec<ExternalId>,
}

/// Renderable output of a finished scratch run.
#[derive(Debug, Default)]
pub struct PlaygroundReport {
    /// Outcome, duration and resource consumption.
    pub metrics: String,
    /// Search-ready result rows.
    pub results: Vec<String>,
    /// Decoded provider rows as JSON, before search mapping.
    pub raw_json: String,
    /// Row and field diagnostics.
    pub issues: Vec<String>,
    /// Runtime failure, including its kind.
    pub error: Option<String>,
    /// Redacted traceback.
    pub traceback: Option<String>,
    /// HTTP observations, including guard refusals.
    pub http: Vec<String>,
}

/// One scratch draft and its transient test inputs and output.
pub struct PlaygroundStore {
    services: Option<Arc<dyn EngineServices>>,
    draft: String,
    manifest: Option<PlaygroundManifest>,
    manifest_task: Option<Task<()>>,
    query: PlaygroundQuery,
    values: BTreeMap<String, SettingValueView>,
    secrets: BTreeMap<String, String>,
    installed_secrets: BTreeMap<String, ExtensionId>,
    source_extension: Option<ExtensionId>,
    package_revision: u64,
    source_settings: Option<crate::ExtensionSettingsView>,
    load_installed_task: Option<Task<()>>,
    file_task: Option<Task<()>>,
    media: Vec<PlaygroundMedia>,
    media_task: Option<Task<()>>,
    run_worker: Option<Task<Result<(), bridge::BridgeError>>>,
    run_output: Option<Task<()>>,
    logs: Vec<String>,
    report: Option<PlaygroundReport>,
    message: Option<Result<&'static str, String>>,
}

impl std::fmt::Debug for PlaygroundStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PlaygroundStore")
            .finish_non_exhaustive()
    }
}

impl PlaygroundStore {
    /// Creates a session backed by the app's engine.
    pub(crate) fn new(services: Arc<dyn EngineServices>) -> Self {
        let mut store = Self::inert();
        store.manifest = services
            .validate_scratch(&store.draft)
            .ok()
            .map(PlaygroundManifest::from_manifest);
        store.services = Some(services);
        store
    }

    /// Starts with a minimal provider and no engine attached.
    #[must_use]
    pub fn inert() -> Self {
        Self {
            services: None,
            draft: SCRATCH_TEMPLATE.to_owned(),
            manifest: None,
            manifest_task: None,
            query: PlaygroundQuery::default(),
            values: BTreeMap::new(),
            secrets: BTreeMap::new(),
            installed_secrets: BTreeMap::new(),
            source_extension: None,
            package_revision: 0,
            source_settings: None,
            load_installed_task: None,
            file_task: None,
            media: Vec::new(),
            media_task: None,
            run_worker: None,
            run_output: None,
            logs: Vec::new(),
            report: None,
            message: None,
        }
    }

    /// The scratch manifest and payload as inline JSON.
    #[must_use]
    pub fn draft(&self) -> &str {
        &self.draft
    }

    /// The metadata and schema from the current validated draft.
    #[must_use]
    pub const fn manifest(&self) -> Option<&PlaygroundManifest> {
        self.manifest.as_ref()
    }

    /// Updates the draft and inspects its manifest outside the renderer.
    pub fn set_draft(&mut self, draft: String, cx: &mut Context<'_, Self>) {
        self.file_task = None;
        self.load_installed_task = None;
        self.refresh_manifest(draft, cx);
    }

    fn refresh_manifest(&mut self, draft: String, cx: &mut Context<'_, Self>) {
        self.draft = draft;
        self.message = None;
        cx.notify();
        let Some(services) = self.services.clone() else {
            return;
        };
        let draft = self.draft.clone();
        let task = bridge::run(cx, async move {
            services
                .validate_scratch(&draft)
                .ok()
                .map(PlaygroundManifest::from_manifest)
        });
        self.manifest_task = Some(cx.spawn(async move |store, cx| {
            let manifest = task.await.ok().flatten();
            let _ = store.update(cx, |store, cx| {
                store.manifest_task = None;
                store.manifest = manifest;
                cx.notify();
            });
        }));
    }

    /// Starts fresh with the minimal package and clears package-specific inputs.
    pub fn reset_draft(&mut self, cx: &mut Context<'_, Self>) {
        self.reset_settings();
        self.set_draft(SCRATCH_TEMPLATE.to_owned(), cx);
    }

    fn reset_settings(&mut self) {
        self.package_revision = self.package_revision.wrapping_add(1);
        self.source_extension = None;
        self.source_settings = None;
        self.values.clear();
        self.secrets.clear();
        self.installed_secrets.clear();
        self.query.lan_host.clear();
    }

    /// The current request form, including uncommitted text.
    #[must_use]
    pub const fn query(&self) -> &PlaygroundQuery {
        &self.query
    }

    /// Updates one or more run form fields.
    pub fn edit_query(
        &mut self,
        edit: impl FnOnce(&mut PlaygroundQuery),
        cx: &mut Context<'_, Self>,
    ) {
        edit(&mut self.query);
        cx.notify();
    }

    /// The author's scratch override, a copied value, or the manifest default.
    #[must_use]
    pub fn setting(&self, field: &SettingFieldView) -> SettingValueView {
        self.values
            .get(&field.key)
            .cloned()
            .or_else(|| {
                self.installed_field(field)
                    .map(|field| field.value.clone())
                    .filter(|value| field.accepts(value))
            })
            .unwrap_or_else(|| field.effective_value())
    }

    fn installed_field(&self, field: &SettingFieldView) -> Option<&SettingFieldView> {
        self.source_settings
            .as_ref()?
            .fields
            .iter()
            .find(|saved| saved.key == field.key)
    }

    /// Changes when the author loads a different package or resets the draft.
    #[must_use]
    pub const fn package_revision(&self) -> u64 {
        self.package_revision
    }

    /// Changes a scratch-only test value.
    pub fn set_setting(
        &mut self,
        key: String,
        value: SettingValueView,
        cx: &mut Context<'_, Self>,
    ) {
        self.values.insert(key, value);
        cx.notify();
    }

    /// Updates an ephemeral secret override. Its value is never exposed to rendering.
    pub fn set_secret(&mut self, key: String, value: String, cx: &mut Context<'_, Self>) {
        self.installed_secrets.remove(&key);
        if value.is_empty() {
            self.secrets.remove(&key);
        } else {
            self.secrets.insert(key, value);
        }
        cx.notify();
    }

    /// Whether an installed keychain value is available for the field.
    #[must_use]
    pub fn can_use_installed_secret(&self, field: &SettingFieldView) -> bool {
        self.installed_field(field)
            .is_some_and(|saved| saved.secret_set)
    }

    /// Whether the author selected the installed secret for a run.
    #[must_use]
    pub fn uses_installed_secret(&self, key: &str) -> bool {
        self.installed_secrets.contains_key(key)
    }

    /// Selects or clears an explicit installed keychain lookup.
    pub fn use_installed_secret(&mut self, key: &str, cx: &mut Context<'_, Self>) {
        if self.installed_secrets.remove(key).is_none()
            && let Some(id) = &self.source_extension
        {
            self.secrets.remove(key);
            self.installed_secrets.insert(key.to_owned(), id.clone());
        }
        cx.notify();
    }

    /// Existing LAN approvals from the copied extension.
    #[must_use]
    pub fn approved_lan_hosts(&self) -> &[String] {
        self.source_settings
            .as_ref()
            .map_or(&[], |view| &view.lan_hosts)
    }

    /// Bundled host API reference.
    #[must_use]
    pub fn autumn_d_luau(&self) -> Option<&'static str> {
        self.services
            .as_ref()
            .map(|services| services.autumn_d_luau())
    }

    /// Loads a scratch copy of an installed package and its non-secret settings.
    pub fn load_installed(&mut self, id: &ExtensionId, cx: &mut Context<'_, Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        self.file_task = None;
        let id = id.clone();
        let work_id = id.clone();
        let task = bridge::run(cx, async move {
            let draft = services
                .extension_package_json(work_id.clone())
                .await
                .map_err(|error| error.to_string())?
                .ok_or_else(|| "Extension is no longer installed.".to_owned())?;
            let settings = services
                .extension_settings(work_id)
                .await
                .ok()
                .flatten()
                .map(crate::ExtensionSettingsView::from_engine);
            Ok((draft, settings))
        });
        self.load_installed_task = Some(cx.spawn(async move |store, cx| {
            let result = task
                .await
                .map_err(|error| error.to_string())
                .and_then(std::convert::identity);
            let _ = store.update(cx, |store, cx| {
                store.load_installed_task = None;
                match result {
                    Ok((draft, settings)) => {
                        store.reset_settings();
                        store.source_extension = Some(id);
                        store.source_settings = settings;
                        store.refresh_manifest(draft, cx);
                    }
                    Err(error) => store.message = Some(Err(error)),
                }
                cx.notify();
            });
        }));
    }

    /// A prompt or operation result visible to the author.
    #[must_use]
    pub const fn message(&self) -> Option<&Result<&'static str, String>> {
        self.message.as_ref()
    }

    /// Validates and copies the inline package, excluding all test inputs.
    pub fn copy_json(&mut self, cx: &mut Context<'_, Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        let draft = self.draft.clone();
        let task = bridge::run(cx, async move { export_json(services.as_ref(), &draft) });
        self.file_task = Some(cx.spawn(async move |store, cx| {
            let result = task
                .await
                .map_err(|error| error.to_string())
                .and_then(std::convert::identity);
            let _ = store.update(cx, |store, cx| {
                store.file_task = None;
                store.message = Some(result.map(|json| {
                    cx.write_to_clipboard(ClipboardItem::new_string(json));
                    "Copied JSON"
                }));
                cx.notify();
            });
        }));
    }

    /// Writes the validated scratch package to the selected destination.
    pub fn export_json(
        &mut self,
        path: impl Future<Output = Result<Option<PathBuf>, String>> + 'static,
        cx: &mut Context<'_, Self>,
    ) {
        let draft = self.draft.clone();
        self.file_operation(
            path,
            move |services, path| {
                let json = export_json(services, &draft)?;
                std::fs::write(path, json).map_err(|error| error.to_string())
            },
            |_, (), _| "Exported JSON",
            cx,
        );
    }

    /// Loads a validated JSON file into the scratch draft.
    pub fn load_json(
        &mut self,
        path: impl Future<Output = Result<Option<PathBuf>, String>> + 'static,
        cx: &mut Context<'_, Self>,
    ) {
        self.load_installed_task = None;
        self.file_operation(
            path,
            |services, path| {
                let json = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
                services
                    .validate_scratch(&json)
                    .map_err(|error| error.to_string())?;
                Ok(json)
            },
            |store, json, cx| {
                store.reset_settings();
                store.refresh_manifest(json, cx);
                "Loaded JSON"
            },
            cx,
        );
    }

    fn file_operation<T: Send + 'static>(
        &mut self,
        path: impl Future<Output = Result<Option<PathBuf>, String>> + 'static,
        work: impl FnOnce(&dyn EngineServices, PathBuf) -> Result<T, String> + Send + 'static,
        on_success: impl FnOnce(&mut Self, T, &mut Context<'_, Self>) -> &'static str + 'static,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(services) = self.services.clone() else {
            return;
        };
        self.file_task = Some(cx.spawn(async move |store, cx| {
            let result = match path.await {
                Ok(None) => Ok(None),
                Err(error) => Err(error),
                Ok(Some(path)) => cx
                    .update(|cx| {
                        bridge::run(cx, async move {
                            tokio::task::spawn_blocking(move || work(services.as_ref(), path))
                                .await
                                .map_err(|error| error.to_string())?
                        })
                    })
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(std::convert::identity)
                    .map(Some),
            };
            let _ = store.update(cx, |store, cx| {
                store.file_task = None;
                store.message = result
                    .transpose()
                    .map(|result| result.map(|value| on_success(store, value, cx)));
                cx.notify();
            });
        }));
    }

    /// Current media picker matches.
    #[must_use]
    pub fn media(&self) -> &[PlaygroundMedia] {
        &self.media
    }

    /// Finds catalog and user-list entries matching the title.
    pub fn search_media(&mut self, query: &str, cx: &mut Context<'_, Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        let Some(query) = nonempty(query) else {
            return;
        };
        self.media.clear();
        cx.notify();
        self.media_task = Some(cx.spawn(async move |store, cx| {
            let needle = query.to_lowercase();
            let result = call(cx, services.incoming_search_media(query)).await;
            let _ = store.update(cx, |store, cx| {
                store.media_task = None;
                match result {
                    Ok(rows) => {
                        store.media = rows
                            .into_iter()
                            .filter(|row| {
                                std::iter::once(&row.title)
                                    .chain(&row.aliases)
                                    .any(|title| title.to_lowercase().contains(&needle))
                            })
                            .take(12)
                            .map(|row| PlaygroundMedia {
                                title: row.title,
                                aliases: row.aliases,
                                ids: row.external_ids,
                            })
                            .collect();
                    }
                    Err(error) => store.message = Some(Err(error)),
                }
                cx.notify();
            });
        }));
    }

    /// Fills the search titles and AniDB ids for the selected entry.
    pub fn fill_media(&mut self, entry: PlaygroundMedia, cx: &mut Context<'_, Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        let episode = self.query.episode.parse::<u32>().unwrap_or(1);
        let task = bridge::run(cx, async move {
            let anilist = entry.ids.iter().find_map(|id| match id {
                ExternalId::AniList(id) => Some(*id),
                _ => None,
            });
            let mut titles = std::iter::once(entry.title)
                .chain(entry.aliases)
                .collect::<Vec<_>>();
            let aid = entry.ids.iter().find_map(|id| match id {
                ExternalId::AniDb(id) => Some(*id),
                _ => None,
            });
            let meta = match anilist {
                Some(id) => services.episode_metadata(id).await.ok().flatten(),
                None => None,
            };
            if let Some(meta) = &meta {
                for title in meta.titles.values() {
                    if !titles.contains(title) {
                        titles.push(title.clone());
                    }
                }
            }
            let aid = aid.or_else(|| meta.as_ref()?.mappings.as_ref()?.anidb_id);
            let eid = meta.as_ref().and_then(|meta| {
                meta.entries(metadata::EntryKind::Regular)
                    .find(|entry| entry.number() == Some(episode))
                    .and_then(|entry| entry.anidb_eid)
            });
            (titles, aid, eid)
        });
        self.media_task = Some(cx.spawn(async move |store, cx| {
            let result = task.await;
            let _ = store.update(cx, |store, cx| {
                store.media_task = None;
                match result {
                    Ok((titles, aid, eid)) => {
                        store.query.keyword = titles.first().cloned().unwrap_or_default();
                        store.query.titles = titles.join(", ");
                        store.query.anidb_aid = aid.map_or_else(String::new, |id| id.to_string());
                        store.query.anidb_eid = eid.map_or_else(String::new, |id| id.to_string());
                        store.message = Some(Ok("Filled from media"));
                    }
                    Err(error) => store.message = Some(Err(error.to_string())),
                }
                cx.notify();
            });
        }));
    }

    /// Whether a run is in flight.
    #[must_use]
    pub const fn running(&self) -> bool {
        self.run_worker.is_some()
    }

    /// The latest run report.
    #[must_use]
    pub const fn report(&self) -> Option<&PlaygroundReport> {
        self.report.as_ref()
    }

    /// Redacted logs, including lines from a run still in progress.
    #[must_use]
    pub fn logs(&self) -> &[String] {
        &self.logs
    }

    /// Stops the worker and leaves its output task alive for the cancellation report.
    pub fn cancel(&mut self, cx: &mut Context<'_, Self>) {
        self.run_worker = None;
        self.message = Some(Ok("Run cancelled"));
        cx.notify();
    }

    /// Runs the current request and package in an isolated scratch worker.
    pub fn run(&mut self, cx: &mut Context<'_, Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        let request = match self.query.provider_request() {
            Ok(request) => request,
            Err(error) => {
                self.message = Some(Err(error));
                cx.notify();
                return;
            }
        };
        let draft = self.draft.clone();
        let lan_host = nonempty(&self.query.lan_host);
        let values = self.values.clone();
        let secrets = self.secrets.clone();
        let installed = self.installed_secrets.clone();
        let source = self.source_settings.clone();
        let (logs, incoming) = flume::unbounded();
        let (report, finished) = tokio::sync::oneshot::channel();
        let (completed, completion) = flume::bounded(1);
        self.run_output = None;
        self.run_worker = Some(bridge::run(cx, async move {
            let result = async {
                let manifest = services
                    .validate_scratch(&draft)
                    .map_err(|error| error.to_string())?;
                let values =
                    scratch_values(&manifest, values, secrets, installed, source.as_ref())?;
                let input = engine::ScratchInput {
                    manifest,
                    request,
                    settings: engine::ScratchSettings { values, lan_host },
                };
                services
                    .run_scratch_with_report(input, logs, report)
                    .await
                    .map_err(|error| error.to_string())
            }
            .await;
            let _ = completed.send(result);
        }));
        self.logs.clear();
        self.report = None;
        self.message = None;
        self.run_output = Some(cx.spawn(async move |store, cx| {
            let result = loop {
                match select(
                    Box::pin(completion.recv_async()),
                    Box::pin(incoming.recv_async()),
                )
                .await
                {
                    Either::Left((finished, _)) => break finished,
                    Either::Right((Ok(line), _)) => {
                        let _ = store.update(cx, |store, cx| {
                            store.logs.push(log_line(&line));
                            cx.notify();
                        });
                    }
                    Either::Right((Err(_), completion)) => break completion.await,
                }
            };
            // A closed completion channel can mean Cancel dropped the worker.
            // Once started, the engine still sends its partial report.
            let outcome = match result {
                Ok(Err(error)) => Err(error),
                _ => finished
                    .await
                    .map_err(|_| "Scratch worker ended without a report.".to_owned()),
            };
            let _ = store.update(cx, |store, cx| {
                let cancelled = store.run_worker.take().is_none();
                store.run_output = None;
                match outcome {
                    Ok(report) => {
                        store.logs = report.logs.iter().map(log_line).collect();
                        store.report = Some(map_report(&report));
                    }
                    Err(error) => {
                        store
                            .logs
                            .extend(incoming.drain().map(|line| log_line(&line)));
                        if !cancelled {
                            store.message = Some(Err(error));
                        }
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

fn export_json(services: &dyn EngineServices, draft: &str) -> Result<String, String> {
    let manifest = services
        .validate_scratch(draft)
        .map_err(|error| error.to_string())?;
    services
        .export_scratch(&manifest)
        .map_err(|error| error.to_string())
}

fn scratch_values(
    manifest: &extensions::Manifest,
    mut values: BTreeMap<String, SettingValueView>,
    mut secrets: BTreeMap<String, String>,
    mut installed: BTreeMap<String, ExtensionId>,
    source: Option<&crate::ExtensionSettingsView>,
) -> Result<BTreeMap<String, engine::ScratchSetting>, String> {
    let mut result = BTreeMap::new();
    for field in &manifest.settings {
        let key = &field.key;
        let choice = if matches!(field.kind, extensions::SettingKind::Secret) {
            secrets
                .remove(key)
                .map(|value| engine::ScratchSetting::Value(extensions::SettingValue::Text(value)))
                .or_else(|| {
                    installed
                        .remove(key)
                        .map(engine::ScratchSetting::InstalledSecret)
                })
        } else {
            let explicit = values.remove(key).map(|value| match (value, &field.kind) {
                (SettingValueView::Text(text), extensions::SettingKind::Number { .. }) => text
                    .trim()
                    .parse()
                    .map_or(SettingValueView::Text(text), SettingValueView::Number),
                (value, _) => value,
            });
            let rule = SettingFieldView::new(
                key.clone(),
                field.label.clone(),
                kind_view(field.kind.clone()),
                SettingValueView::Unset,
            );
            if explicit.as_ref().is_some_and(|value| !rule.accepts(value)) {
                return Err(format!("Enter a valid test value for {}.", field.label));
            }
            explicit
                .or_else(|| {
                    source.and_then(|view| {
                        view.fields
                            .iter()
                            .find(|setting| &setting.key == key && rule.accepts(&setting.value))
                            .map(|setting| setting.value.clone())
                    })
                })
                .and_then(setting_value_engine)
                .map(engine::ScratchSetting::Value)
        };
        if let Some(choice) = choice {
            result.insert(key.clone(), choice);
        }
    }
    Ok(result)
}

fn log_line(line: &extensions::LogLine) -> String {
    let level = match line.level {
        extensions::LogLevel::Debug => "debug",
        extensions::LogLevel::Info => "info",
        extensions::LogLevel::Warn => "warn",
        extensions::LogLevel::Error => "error",
        _ => "log",
    };
    format!("{level}: {}", line.message)
}

fn map_report(report: &ScratchReport) -> PlaygroundReport {
    let error = report
        .outcome
        .as_ref()
        .err()
        .map(|error| format!("{} · {error}", failure_kind(error)));
    let mib = |bytes| bytes / (1024 * 1024);
    let memory = report.peak_memory_bytes.map_or_else(
        || "—".to_owned(),
        |bytes| {
            format!(
                "{} KiB / {} MiB",
                bytes / 1024,
                mib(ScratchReport::MEMORY_LIMIT_BYTES)
            )
        },
    );
    let outcome = report.outcome.as_ref().map_or_else(
        |error| failure_kind(error).to_owned(),
        |rows| format!("Ok · {} results", rows.len()),
    );
    let warning = if report.would_time_out_in_search {
        " · would time out in Search"
    } else {
        ""
    };
    let metrics = format!(
        "{outcome} · Wall {} ms · CPU {} / {} ms · Memory {memory} · {} / {} requests{warning}",
        report.wall_ms,
        report.cpu_ms,
        ScratchReport::CPU_LIMIT_MS,
        report.http_count,
        ScratchReport::HTTP_LIMIT
    );
    let results = report
        .outcome
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|row| {
            let number =
                |value: Option<u64>| value.map_or_else(|| "—".to_owned(), |n| n.to_string());
            format!(
                "{}\n{} · {} bytes · {} seeders · {} leechers · Published {}{}\n{}",
                row.name,
                row.infohash,
                number(row.size),
                number(row.seeders.map(u64::from)),
                number(row.leechers.map(u64::from)),
                number(row.published),
                if row.is_batch { " · Batch" } else { "" },
                [row.torrent_url.as_deref(), row.magnet_url.as_deref()]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        })
        .collect();
    PlaygroundReport {
        metrics,
        results,
        raw_json: raw_json(&report.raw_rows),
        issues: report
            .issues
            .iter()
            .map(|issue| {
                let field = issue
                    .field
                    .as_deref()
                    .map_or_else(String::new, |field| format!(".{field}"));
                format!("Row {}{field} · {}", issue.row, issue.reason)
            })
            .collect(),
        error,
        traceback: report.traceback.clone(),
        http: report.http.iter().map(http_line).collect(),
    }
}

fn http_line(trace: &extensions::HttpTrace) -> String {
    let method = trace.method.map_or_else(
        || "HTTP".to_owned(),
        |method| format!("{method:?}").to_uppercase(),
    );
    let status = trace
        .status
        .map_or_else(|| "No response".to_owned(), |status| status.to_string());
    let error = trace
        .error
        .as_ref()
        .map_or_else(String::new, |error| format!(" · {error}"));
    let reason = trace
        .block_reason
        .as_ref()
        .map_or_else(String::new, |reason| format!(" · {reason}"));
    format!(
        "{method} {}{} · {status} · {} ms · {} bytes · {} redirects{error}{reason}",
        trace.host, trace.path, trace.duration_ms, trace.response_bytes, trace.redirect_hops
    )
}

fn raw_json(rows: &[extensions::ProviderTorrent]) -> String {
    let raw: Vec<_> = rows.iter().map(|row| serde_json::json!({
        "name": row.name, "infohash": row.infohash, "magnet_url": row.magnet_url,
        "torrent_url": row.torrent_url, "size": row.size, "seeders": row.seeders, "leechers": row.leechers,
        "downloads": row.downloads, "published": row.published, "is_batch": row.is_batch,
        "anidb_aid": row.anidb_aid, "anidb_eid": row.anidb_eid, "num_files": row.num_files, "files": row.files
    })).collect();
    serde_json::to_string_pretty(&raw).unwrap_or_default()
}

fn failure_kind(error: &extensions::ExtensionError) -> &'static str {
    match error {
        extensions::ExtensionError::CpuLimit => "CPU limit",
        extensions::ExtensionError::WallTimeout => "Wall timeout",
        extensions::ExtensionError::MemoryLimit => "Memory limit",
        extensions::ExtensionError::RequestLimit => "Request limit",
        extensions::ExtensionError::Runtime { .. } => "Runtime error",
        extensions::ExtensionError::InvalidResult(_) => "Invalid result",
        extensions::ExtensionError::NetworkBlocked(_) => "Network blocked",
        extensions::ExtensionError::Cancelled => "Cancelled",
        _ => "Provider error",
    }
}
