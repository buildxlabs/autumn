//! Per-extension settings, `secret` values in the OS keychain, and LAN host
//! exceptions (#307, ADR 0012, #265 §3, #270).
//!
//! What an extension author can expect:
//!
//! - The user fills in the fields the manifest's `settings` declares. Each
//!   value is checked on save: `text` takes any string; `number` a finite
//!   number within `min`/`max`, whole when `integer` is set; `toggle` a
//!   boolean; `select` one of its option values; `secret` a non-empty string.
//!   A `required` field can't be cleared.
//! - While any `required` field has no value (and no default), the extension
//!   is in **needs configuration** and gets no search calls.
//! - `secret` values are kept only in the OS keychain (service
//!   `dev.buildxlabs.autumn`, account `ext:<id>:<key>`), never in
//!   `autumn.db` or logs. With no usable keychain, saving a secret is refused
//!   and the extension stays in needs configuration.
//! - A script reads values with `autumn.settings.get(key)`, from a snapshot
//!   taken when the call starts: a save during a call changes the next call
//!   only. Secret values of 4 or more characters are replaced with
//!   `<redacted>` in anything the script logs.
//! - LAN host exceptions let the user allow one extension to reach exact
//!   private hosts (`nas.local`, `192.168.1.5:9117`). The script never sees
//!   the list.
//! - On update, values migrate by `(key, type)`: see [`plan_migration`].
//! - Uninstalling deletes the values, the exceptions and every keychain entry
//!   of the extension.

use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    future::Future,
    mem,
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
};

use db::Db;
use domain::ExtensionId;
use net::LanHostException;
use serde::{Deserialize, Serialize};

use crate::{
    manifest::{Manifest, SettingField, SettingKind},
    package::PackageError,
};

/// The keychain service every Autumn secret is stored under (ADR 0002).
pub const KEYCHAIN_SERVICE: &str = "dev.buildxlabs.autumn";

/// The keychain account of one extension's `secret` setting:
/// `ext:<id>:<key>`.
#[must_use]
pub fn keychain_account(id: &ExtensionId, key: &str) -> String {
    format!("ext:{id}:{key}")
}

/// One setting's value, as saved and as `autumn.settings.get` returns it.
///
/// `text`, `select` and `secret` settings hold [`Self::Text`], `number`
/// settings [`Self::Number`] and `toggle` settings [`Self::Bool`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
#[non_exhaustive]
pub enum SettingValue {
    /// A `toggle` value.
    Bool(bool),
    /// A `number` value.
    Number(f64),
    /// A `text`, `select` or `secret` value.
    Text(String),
}

/// One edit in a settings save.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum SettingChange {
    /// Sets the value, after checking it against the field.
    Set(SettingValue),
    /// Removes the value, so the default (or nothing) applies. Refused for a
    /// `required` field.
    Clear,
}

/// What the settings form shows for one field. A secret's value is never
/// read back, only whether it is set.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum SettingState {
    /// No value is saved; the field's default, if any, applies.
    Unset,
    /// The saved value of a non-secret field.
    Value(SettingValue),
    /// A secret is saved in the keychain.
    SecretSet,
}

/// An extension's settings form: each declared field with its state, and the
/// LAN host exceptions.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct SettingsView {
    /// The manifest's fields, in order, with what is saved for each.
    pub fields: Vec<(SettingField, SettingState)>,
    /// The LAN host exceptions, sorted.
    pub lan_hosts: Vec<String>,
    /// Whether a `required` field has no value, so the extension can't run.
    pub needs_configuration: bool,
}

impl SettingsView {
    /// Builds a form view; primarily for tests and UI construction.
    #[must_use]
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "a single needs-configuration flag"
    )]
    pub fn new(
        fields: Vec<(SettingField, SettingState)>,
        lan_hosts: Vec<String>,
        needs_configuration: bool,
    ) -> Self {
        Self {
            fields,
            lan_hosts,
            needs_configuration,
        }
    }

    /// The display labels of required fields that have neither a value nor a default.
    pub fn missing_required_labels(&self) -> impl Iterator<Item = &str> {
        self.fields
            .iter()
            .filter(|(field, state)| unset(field, state))
            .map(|(field, _)| field.label.as_str())
    }
}

/// Why reading or saving settings failed. Each message names the setting or
/// the cause.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SettingsError {
    /// The manifest declares no setting with this key.
    #[error("{0}: no setting with this key is declared in the manifest")]
    UnknownKey(String),
    /// The value breaks the field's rules.
    #[error("{key}: {reason}")]
    Invalid {
        /// The setting's key, or `lan_hosts`.
        key: String,
        /// What is wrong, for example `must be at most 10`.
        reason: String,
    },
    /// The OS keychain refused to store or delete a secret.
    #[error("{key}: {error}")]
    Keychain {
        /// The secret setting's key.
        key: String,
        /// The keychain's error.
        error: KeychainError,
    },
    /// The extension isn't installed, its stored manifest can't be read, or
    /// the database failed.
    #[error("{0}")]
    Package(String),
}

impl From<PackageError> for SettingsError {
    fn from(error: PackageError) -> Self {
        Self::Package(error.to_string())
    }
}

impl From<db::DbError> for SettingsError {
    fn from(error: db::DbError) -> Self {
        PackageError::from(error).into()
    }
}

/// Why the OS keychain could not serve a request. The message never holds a
/// secret value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the OS keychain failed: {0}")]
pub struct KeychainError(pub String);

/// Where `secret` setting values are kept: the OS keychain, or a fake in
/// tests and the playground.
pub trait SecretStore: fmt::Debug + Send + Sync {
    /// The secret under `account`, or `None` when there is no entry.
    ///
    /// # Errors
    ///
    /// [`KeychainError`] when the keychain can't be reached or read.
    fn get(&self, account: &str) -> Result<Option<String>, KeychainError>;

    /// Stores or replaces the secret under `account`.
    ///
    /// # Errors
    ///
    /// [`KeychainError`] when the keychain refuses the write.
    fn set(&self, account: &str, secret: &str) -> Result<(), KeychainError>;

    /// Deletes the entry under `account`; deleting an absent one succeeds.
    ///
    /// # Errors
    ///
    /// [`KeychainError`] when the keychain refuses the delete.
    fn delete(&self, account: &str) -> Result<(), KeychainError>;
}

/// The platform's keychain through `keyring`: Keychain Services, Credential
/// Manager or Secret Service.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsKeychain;

impl SecretStore for OsKeychain {
    fn get(&self, account: &str) -> Result<Option<String>, KeychainError> {
        match entry(account)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::v1::Error::NoEntry) => Ok(None),
            Err(error) => Err(KeychainError(error.to_string())),
        }
    }

    fn set(&self, account: &str, secret: &str) -> Result<(), KeychainError> {
        entry(account)?
            .set_password(secret)
            .map_err(|error| KeychainError(error.to_string()))
    }

    fn delete(&self, account: &str) -> Result<(), KeychainError> {
        match entry(account)?.delete_credential() {
            Ok(()) | Err(keyring::v1::Error::NoEntry) => Ok(()),
            Err(error) => Err(KeychainError(error.to_string())),
        }
    }
}

fn entry(account: &str) -> Result<keyring::v1::Entry, KeychainError> {
    keyring::v1::Entry::new(KEYCHAIN_SERVICE, account)
        .map_err(|error| KeychainError(error.to_string()))
}

/// An in-memory [`SecretStore`], for tests and the playground. A broken one
/// fails every request, like a machine without a keychain.
#[derive(Debug, Default)]
pub struct MemoryKeychain {
    entries: Mutex<BTreeMap<String, String>>,
    broken: bool,
}

impl MemoryKeychain {
    /// A keychain that refuses every request.
    #[must_use]
    pub fn broken() -> Self {
        Self {
            entries: Mutex::default(),
            broken: true,
        }
    }

    /// Every stored account, for checking what reached the keychain.
    #[must_use]
    pub fn accounts(&self) -> Vec<String> {
        self.lock().keys().cloned().collect()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, String>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn check(&self) -> Result<(), KeychainError> {
        if self.broken {
            return Err(KeychainError("no keychain is available".to_owned()));
        }
        Ok(())
    }
}

impl SecretStore for MemoryKeychain {
    fn get(&self, account: &str) -> Result<Option<String>, KeychainError> {
        self.check()?;
        Ok(self.lock().get(account).cloned())
    }

    fn set(&self, account: &str, secret: &str) -> Result<(), KeychainError> {
        self.check()?;
        self.lock().insert(account.to_owned(), secret.to_owned());
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<(), KeychainError> {
        self.check()?;
        self.lock().remove(account);
        Ok(())
    }
}

/// What one call reads through `autumn.settings.get`, taken when the call
/// starts.
#[derive(Clone, Default)]
pub struct SettingsSnapshot {
    values: HashMap<String, Snapshot>,
    secrets: Vec<String>,
    lan: Vec<LanHostException>,
}

/// One declared key in a snapshot.
#[derive(Debug, Clone)]
pub(crate) enum Snapshot {
    Value(SettingValue),
    Unset,
    /// A secret the keychain could not read; `get` raises `keychain`.
    Unreadable(String),
}

impl fmt::Debug for SettingsSnapshot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SettingsSnapshot")
            .finish_non_exhaustive()
    }
}

impl SettingsSnapshot {
    /// What a call reads before the user saved anything: each declared
    /// field's default, or `nil`.
    #[must_use]
    pub fn defaults(fields: &[SettingField]) -> Self {
        let values = fields
            .iter()
            .map(|field| {
                let value = default(&field.kind).map_or(Snapshot::Unset, Snapshot::Value);
                (field.key.clone(), value)
            })
            .collect();
        Self {
            values,
            ..Self::default()
        }
    }

    /// Builds an in-memory settings snapshot from manifest defaults and test inputs.
    ///
    /// # Errors
    ///
    /// Returns the first undeclared key or invalid value. Absent values use
    /// the manifest default, or read as `nil` during the run.
    pub fn for_scratch(
        fields: &[SettingField],
        values: BTreeMap<String, SettingValue>,
        lan_host: Option<LanHostException>,
    ) -> Result<Self, SettingsError> {
        let mut snapshot = Self::defaults(fields);
        snapshot.lan.extend(lan_host);
        for (key, value) in values {
            let field = fields
                .iter()
                .find(|field| field.key == key)
                .ok_or_else(|| SettingsError::UnknownKey(key.clone()))?;
            validate(field, &value).map_err(|reason| SettingsError::Invalid {
                key: key.clone(),
                reason,
            })?;
            if matches!(field.kind, SettingKind::Secret)
                && let SettingValue::Text(secret) = &value
            {
                snapshot.secrets.push(secret.clone());
            }
            snapshot.values.insert(key, Snapshot::Value(value));
        }
        Ok(snapshot)
    }

    /// The value of a declared key, or `None` for an undeclared one.
    pub(crate) fn get(&self, key: &str) -> Option<&Snapshot> {
        self.values.get(key)
    }

    /// Every set value as the text a declarative `{{ settings.<key> }}`
    /// renders: strings as is, numbers in their shortest form, toggles as
    /// `true` or `false`. Unset keys and unreadable secrets are left out, so
    /// a template's `default` filter applies.
    pub(crate) fn template_values(&self) -> BTreeMap<String, String> {
        self.values
            .iter()
            .filter_map(|(key, value)| {
                let text = match value {
                    Snapshot::Value(SettingValue::Text(text)) => text.clone(),
                    Snapshot::Value(SettingValue::Number(number)) => number.to_string(),
                    Snapshot::Value(SettingValue::Bool(flag)) => flag.to_string(),
                    Snapshot::Unset | Snapshot::Unreadable(_) => return None,
                };
                Some((key.clone(), text))
            })
            .collect()
    }

    /// The secret values this call can read, for log redaction.
    pub(crate) fn secrets(&self) -> Vec<String> {
        self.secrets.clone()
    }

    /// The LAN host exceptions for this call's requests.
    pub(crate) fn lan(&self) -> Vec<LanHostException> {
        self.lan.clone()
    }
}

/// What the host asks for at the start of each call.
pub trait SettingsSource: fmt::Debug + Send + Sync {
    /// The settings snapshot for one call of `id`.
    ///
    /// # Errors
    ///
    /// A message when the settings can't be read at all; the call then fails
    /// before the script runs.
    fn snapshot(
        &self,
        id: &ExtensionId,
    ) -> Pin<Box<dyn Future<Output = Result<SettingsSnapshot, String>> + Send + 'static>>;
}

/// A source with no settings, for hosts started without a database.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoSettings;

impl SettingsSource for NoSettings {
    fn snapshot(
        &self,
        _id: &ExtensionId,
    ) -> Pin<Box<dyn Future<Output = Result<SettingsSnapshot, String>> + Send + 'static>> {
        Box::pin(async { Ok(SettingsSnapshot::default()) })
    }
}

/// The installed extensions' settings: values in `autumn.db`, secrets in a
/// [`SecretStore`]. Cloning is cheap and shares both.
#[derive(Debug, Clone)]
pub struct ExtensionSettings {
    db: Db,
    secrets: Arc<dyn SecretStore>,
}

impl ExtensionSettings {
    /// Settings stored in `db`, with secrets in `secrets`.
    #[must_use]
    pub fn new(db: Db, secrets: Arc<dyn SecretStore>) -> Self {
        Self { db, secrets }
    }

    /// The settings form of `id`.
    ///
    /// # Errors
    ///
    /// [`SettingsError::Package`] when `id` isn't installed or the database
    /// fails.
    pub async fn view(&self, id: &ExtensionId) -> Result<SettingsView, SettingsError> {
        let fields = self.fields(id).await?;
        let values = self.values(id, &fields).await?;
        let mut shown = Vec::with_capacity(fields.len());
        for field in fields {
            let state = if matches!(field.kind, SettingKind::Secret) {
                match self.secret(id, &field.key).await {
                    Ok(Some(_)) => SettingState::SecretSet,
                    Ok(None) | Err(_) => SettingState::Unset,
                }
            } else {
                values
                    .get(&field.key)
                    .cloned()
                    .map_or(SettingState::Unset, SettingState::Value)
            };
            shown.push((field, state));
        }
        let needs_configuration = shown.iter().any(|(field, state)| unset(field, state));
        Ok(SettingsView {
            fields: shown,
            lan_hosts: self.db.extension_settings().lan_hosts(id).await?,
            needs_configuration,
        })
    }

    /// Whether `id` has a `required` field with no value and no default.
    /// A secret the keychain can't read counts as missing.
    ///
    /// # Errors
    ///
    /// As [`Self::view`].
    pub async fn needs_configuration(&self, id: &ExtensionId) -> Result<bool, SettingsError> {
        Ok(self.view(id).await?.needs_configuration)
    }

    /// Checks every change against the manifest, then saves them: secrets to
    /// the keychain first, then the other values in one transaction. Nothing
    /// is saved when a change is refused.
    ///
    /// # Errors
    ///
    /// - [`SettingsError::UnknownKey`] for a key the manifest doesn't declare.
    /// - [`SettingsError::Invalid`] for a value that breaks its field's rules,
    ///   or a clear of a `required` field.
    /// - [`SettingsError::Keychain`] when the keychain refuses a secret. Other
    ///   secrets in the same save may already be stored.
    /// - [`SettingsError::Package`] as for [`Self::view`].
    pub async fn save(
        &self,
        id: &ExtensionId,
        changes: Vec<(String, SettingChange)>,
    ) -> Result<(), SettingsError> {
        let fields = self.fields(id).await?;
        for (key, change) in &changes {
            let field = fields
                .iter()
                .find(|field| &field.key == key)
                .ok_or_else(|| SettingsError::UnknownKey(key.clone()))?;
            match change {
                SettingChange::Set(value) => {
                    validate(field, value).map_err(|reason| SettingsError::Invalid {
                        key: key.clone(),
                        reason,
                    })?;
                }
                SettingChange::Clear if field.required => {
                    return Err(SettingsError::Invalid {
                        key: key.clone(),
                        reason: "is required and can't be cleared".to_owned(),
                    });
                }
                SettingChange::Clear => {}
            }
        }
        let mut values = self.values(id, &fields).await?;
        for (key, change) in changes {
            let secret = fields
                .iter()
                .any(|field| field.key == key && matches!(field.kind, SettingKind::Secret));
            match (secret, change) {
                (true, SettingChange::Set(SettingValue::Text(secret))) => {
                    self.keychain(id, &key, move |store, account| store.set(account, &secret))
                        .await?;
                }
                (true, _) => {
                    self.keychain(id, &key, |store, account| store.delete(account))
                        .await?;
                }
                (false, SettingChange::Set(value)) => {
                    values.insert(key, value);
                }
                (false, SettingChange::Clear) => {
                    values.remove(&key);
                }
            }
        }
        self.store(id, &values).await
    }

    /// Adds a LAN host exception: an exact host, IP literal or `host:port`.
    ///
    /// # Errors
    ///
    /// [`SettingsError::Invalid`] (key `lan_hosts`) for a malformed host, or
    /// [`SettingsError::Package`] as for [`Self::view`].
    pub async fn add_lan_host(&self, id: &ExtensionId, host: &str) -> Result<(), SettingsError> {
        let host = host.trim();
        LanHostException::parse(host).map_err(|error| SettingsError::Invalid {
            key: "lan_hosts".to_owned(),
            reason: error.to_string(),
        })?;
        Ok(self.db.extension_settings().add_lan_host(id, host).await?)
    }

    /// Removes a LAN host exception; removing an absent one succeeds.
    ///
    /// # Errors
    ///
    /// [`SettingsError::Package`] when the database fails.
    pub async fn remove_lan_host(&self, id: &ExtensionId, host: &str) -> Result<(), SettingsError> {
        self.db
            .extension_settings()
            .remove_lan_host(id, host.trim())
            .await?;
        Ok(())
    }

    /// Deletes every keychain entry of `id`, before it is uninstalled; its
    /// rows go with the extension. A keychain failure is logged and skipped,
    /// so it never blocks the uninstall.
    ///
    /// # Errors
    ///
    /// [`SettingsError::Package`] as for [`Self::view`].
    pub async fn forget(&self, id: &ExtensionId) -> Result<(), SettingsError> {
        for field in self.fields(id).await? {
            if matches!(field.kind, SettingKind::Secret)
                && let Err(error) = self
                    .keychain(id, &field.key, |store, account| store.delete(account))
                    .await
            {
                tracing::warn!(extension = %id, %error, "a secret setting was not deleted from the keychain");
            }
        }
        Ok(())
    }

    /// Moves `id`'s saved values from the `old` schema to the `new` one, for
    /// the update and rollback flows. See [`plan_migration`].
    ///
    /// # Errors
    ///
    /// [`SettingsError::Keychain`] when a pruned secret can't be deleted, or
    /// [`SettingsError::Package`] when the database fails.
    pub async fn migrate(
        &self,
        id: &ExtensionId,
        old: &[SettingField],
        new: &[SettingField],
    ) -> Result<(), SettingsError> {
        let values = self.values(id, old).await?;
        let plan = plan_migration(old, new, values);
        for key in &plan.delete_secrets {
            self.keychain(id, key, |store, account| store.delete(account))
                .await?;
        }
        self.store(id, &plan.values).await
    }

    /// The non-secret rows `id` keeps when its schema moves from `old` to
    /// `new`, encoded for storage, and the secret keys to delete after the
    /// update commits.
    pub(crate) async fn migration_rows(
        &self,
        id: &ExtensionId,
        old: &[SettingField],
        new: &[SettingField],
    ) -> Result<(BTreeMap<String, String>, Vec<String>), SettingsError> {
        let plan = plan_migration(old, new, self.values(id, old).await?);
        let rows = plan
            .values
            .iter()
            .filter_map(|(key, value)| {
                serde_json::to_string(value)
                    .ok()
                    .map(|text| (key.clone(), text))
            })
            .collect();
        Ok((rows, plan.delete_secrets))
    }

    /// Deletes one secret's keychain entry.
    pub(crate) async fn delete_secret(
        &self,
        id: &ExtensionId,
        key: &str,
    ) -> Result<(), SettingsError> {
        self.keychain(id, key, |store, account| store.delete(account))
            .await
    }

    /// The snapshot one call of `id` reads.
    async fn take_snapshot(&self, id: &ExtensionId) -> Result<SettingsSnapshot, SettingsError> {
        let fields = self.fields(id).await?;
        let mut stored = self.values(id, &fields).await?;
        let mut snapshot = SettingsSnapshot::default();
        for field in fields {
            let value = if matches!(field.kind, SettingKind::Secret) {
                match self.secret(id, &field.key).await {
                    Ok(Some(secret)) => {
                        snapshot.secrets.push(secret.clone());
                        Snapshot::Value(SettingValue::Text(secret))
                    }
                    Ok(None) => Snapshot::Unset,
                    Err(error) => Snapshot::Unreadable(error.to_string()),
                }
            } else {
                stored
                    .remove(&field.key)
                    .or_else(|| default(&field.kind))
                    .map_or(Snapshot::Unset, Snapshot::Value)
            };
            snapshot.values.insert(field.key, value);
        }
        for host in self.db.extension_settings().lan_hosts(id).await? {
            match LanHostException::parse(&host) {
                Ok(exception) => snapshot.lan.push(exception),
                Err(error) => {
                    tracing::warn!(extension = %id, %error, "ignoring a stored LAN host exception");
                }
            }
        }
        Ok(snapshot)
    }

    /// The manifest's setting fields.
    async fn fields(&self, id: &ExtensionId) -> Result<Vec<SettingField>, SettingsError> {
        let row = self
            .db
            .extensions()
            .get(id)
            .await?
            .ok_or_else(|| PackageError::NotInstalled(id.clone()))?;
        let manifest = Manifest::from_stored(&row.package.manifest_json, &row.package.payload)
            .map_err(PackageError::from)?;
        Ok(manifest.settings)
    }

    /// The saved non-secret values that still fit `fields`.
    async fn values(
        &self,
        id: &ExtensionId,
        fields: &[SettingField],
    ) -> Result<BTreeMap<String, SettingValue>, SettingsError> {
        let stored = self.db.extension_settings().values(id).await?;
        Ok(stored
            .into_iter()
            .filter_map(|(key, text)| {
                let value: SettingValue = serde_json::from_str(&text).ok()?;
                let field = fields.iter().find(|field| field.key == key)?;
                validate(field, &value).ok()?;
                Some((key, value))
            })
            .collect())
    }

    async fn store(
        &self,
        id: &ExtensionId,
        values: &BTreeMap<String, SettingValue>,
    ) -> Result<(), SettingsError> {
        let encoded = values
            .iter()
            .filter_map(|(key, value)| {
                serde_json::to_string(value)
                    .ok()
                    .map(|text| (key.clone(), text))
            })
            .collect();
        Ok(self
            .db
            .extension_settings()
            .replace_values(id, &encoded)
            .await?)
    }

    /// Reads one explicitly selected installed secret for a scratch settings snapshot.
    ///
    /// # Errors
    ///
    /// The extension must be installed, declare this key as a secret and
    /// have a readable value saved in the keychain.
    pub async fn scratch_secret(
        &self,
        id: &ExtensionId,
        key: &str,
    ) -> Result<SettingValue, SettingsError> {
        let invalid = |reason: &str| SettingsError::Invalid {
            key: key.to_owned(),
            reason: reason.to_owned(),
        };
        let fields = self.fields(id).await?;
        if !fields
            .iter()
            .any(|field| field.key == key && matches!(field.kind, SettingKind::Secret))
        {
            return Err(invalid(
                "the installed extension does not declare this secret",
            ));
        }
        self.secret(id, key)
            .await
            .map_err(|error| SettingsError::Keychain {
                key: key.to_owned(),
                error,
            })?
            .map(SettingValue::Text)
            .ok_or_else(|| invalid("the installed extension has no saved secret"))
    }

    async fn secret(&self, id: &ExtensionId, key: &str) -> Result<Option<String>, KeychainError> {
        let store = Arc::clone(&self.secrets);
        let account = keychain_account(id, key);
        tokio::task::spawn_blocking(move || store.get(&account))
            .await
            .unwrap_or_else(|error| Err(KeychainError(error.to_string())))
            .map(|secret| secret.filter(|secret| !secret.is_empty()))
    }

    /// Runs one keychain write for `key` off the async threads.
    async fn keychain(
        &self,
        id: &ExtensionId,
        key: &str,
        write: impl FnOnce(&dyn SecretStore, &str) -> Result<(), KeychainError> + Send + 'static,
    ) -> Result<(), SettingsError> {
        let store = Arc::clone(&self.secrets);
        let account = keychain_account(id, key);
        tokio::task::spawn_blocking(move || write(store.as_ref(), &account))
            .await
            .unwrap_or_else(|error| Err(KeychainError(error.to_string())))
            .map_err(|error| SettingsError::Keychain {
                key: key.to_owned(),
                error,
            })
    }
}

impl SettingsSource for ExtensionSettings {
    fn snapshot(
        &self,
        id: &ExtensionId,
    ) -> Pin<Box<dyn Future<Output = Result<SettingsSnapshot, String>> + Send + 'static>> {
        let settings = self.clone();
        let id = id.clone();
        Box::pin(async move {
            settings
                .take_snapshot(&id)
                .await
                .map_err(|error| format!("the settings could not be read: {error}"))
        })
    }
}

/// Whether a field the form shows as `state` leaves the extension needing
/// configuration.
fn unset(field: &SettingField, state: &SettingState) -> bool {
    matches!(state, SettingState::Unset) && needs_input(field)
}

/// Whether a required field still needs input from the user: a valid default
/// on the field counts as input until it is overridden (#265 §3).
#[must_use]
pub fn needs_input(field: &SettingField) -> bool {
    field.required && default(&field.kind).is_none()
}

/// The value an unset field reads as.
fn default(kind: &SettingKind) -> Option<SettingValue> {
    match kind {
        SettingKind::Text { default } | SettingKind::Select { default, .. } => {
            default.clone().map(SettingValue::Text)
        }
        SettingKind::Number { default, .. } => default.map(SettingValue::Number),
        SettingKind::Toggle { default } => default.map(SettingValue::Bool),
        _ => None,
    }
}

/// Checks `value` against `field`'s type and rules. The error is the reason,
/// without the key.
///
/// # Errors
///
/// A reason such as `expected a number` or `must be one of fast, slow`.
pub fn validate(field: &SettingField, value: &SettingValue) -> Result<(), String> {
    match (&field.kind, value) {
        (SettingKind::Secret, SettingValue::Text(secret)) if secret.is_empty() => {
            Err("must not be empty".to_owned())
        }
        (SettingKind::Text { .. } | SettingKind::Secret, SettingValue::Text(_))
        | (SettingKind::Toggle { .. }, SettingValue::Bool(_)) => Ok(()),
        (
            SettingKind::Number {
                min, max, integer, ..
            },
            SettingValue::Number(number),
        ) => {
            if !number.is_finite() {
                return Err("must be a finite number".to_owned());
            }
            if *integer && number.fract() != 0.0 {
                return Err("must be a whole number".to_owned());
            }
            if let Some(min) = min
                && number < min
            {
                return Err(format!("must be at least {min}"));
            }
            if let Some(max) = max
                && number > max
            {
                return Err(format!("must be at most {max}"));
            }
            Ok(())
        }
        (SettingKind::Select { options, .. }, SettingValue::Text(choice)) => {
            if options.iter().any(|option| &option.value == choice) {
                Ok(())
            } else {
                let values: Vec<&str> =
                    options.iter().map(|option| option.value.as_str()).collect();
                Err(format!("must be one of {}", values.join(", ")))
            }
        }
        (kind, _) => Err(format!("expected {}", expected(kind))),
    }
}

fn expected(kind: &SettingKind) -> &'static str {
    match kind {
        SettingKind::Number { .. } => "a number",
        SettingKind::Toggle { .. } => "true or false",
        _ => "a string",
    }
}

/// What migrating saved values to a new schema keeps and deletes.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Migration {
    /// The non-secret values to keep under the new schema.
    pub values: BTreeMap<String, SettingValue>,
    /// The secret keys whose keychain entries must be deleted.
    pub delete_secrets: Vec<String>,
}

/// Migrates saved settings from the `old` schema to the `new` one by
/// `(key, type)` (#265 §3):
///
/// - a key with the same type in both keeps its value while the new field
///   still accepts it (a `select` value must still be an option, a number
///   within the new bounds), and is cleared otherwise;
/// - a key whose type changed is cleared;
/// - a key the new schema drops is pruned;
/// - a secret that is cleared or pruned has its keychain entry deleted;
/// - a new key reads as its default until set, and a new `required` key
///   without one leaves the extension in needs configuration.
#[must_use]
pub fn plan_migration(
    old: &[SettingField],
    new: &[SettingField],
    values: BTreeMap<String, SettingValue>,
) -> Migration {
    let mut delete_secrets = Vec::new();
    for field in old {
        let kept = new.iter().find(|next| {
            next.key == field.key && mem::discriminant(&next.kind) == mem::discriminant(&field.kind)
        });
        if matches!(field.kind, SettingKind::Secret) && kept.is_none() {
            delete_secrets.push(field.key.clone());
        }
    }
    let values = values
        .into_iter()
        .filter(|(key, value)| {
            let old_kind = old
                .iter()
                .find(|field| &field.key == key)
                .map(|field| &field.kind);
            new.iter().any(|field| {
                &field.key == key
                    && old_kind.is_some_and(|kind| {
                        mem::discriminant(kind) == mem::discriminant(&field.kind)
                    })
                    && validate(field, value).is_ok()
            })
        })
        .collect();
    Migration {
        values,
        delete_secrets,
    }
}

#[cfg(test)]
mod tests;
