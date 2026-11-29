//! `autumn.settings.get`: the extension's own settings, from the snapshot
//! taken when the call started (#267, #307).

use std::sync::{Arc, Mutex, PoisonError};

use mlua::{Lua, Table, Value};

use super::{Builder, HostError, Kind};
use crate::settings::{SettingValue, SettingsSnapshot, Snapshot};

const NAME: &str = "autumn.settings.get";

/// One VM's settings for the call in progress.
#[derive(Debug, Default)]
pub(crate) struct CallSettings {
    snapshot: Mutex<SettingsSnapshot>,
}

impl CallSettings {
    /// Replaces what `get` reads, at the start of a call.
    pub(crate) fn begin_call(&self, snapshot: SettingsSnapshot) {
        *self.snapshot.lock().unwrap_or_else(PoisonError::into_inner) = snapshot;
    }

    /// `autumn.settings`.
    pub(super) fn module(self: &Arc<Self>, build: &Builder<'_>) -> mlua::Result<Table> {
        let settings = Arc::clone(self);
        build.table([(
            "get",
            build.function(NAME, move |lua: &Lua, key: String| settings.get(lua, &key))?,
        )])
    }

    fn get(&self, lua: &Lua, key: &str) -> Result<Value, HostError> {
        let snapshot = self.snapshot.lock().unwrap_or_else(PoisonError::into_inner);
        match snapshot.get(key) {
            None => Err(HostError::invalid(format!(
                "no setting named {key:?} is declared in the manifest"
            ))),
            Some(Snapshot::Unset) => Ok(Value::Nil),
            Some(Snapshot::Unreadable(message)) => Err(HostError::new(Kind::Keychain, message)),
            Some(Snapshot::Value(SettingValue::Bool(value))) => Ok(Value::Boolean(*value)),
            Some(Snapshot::Value(SettingValue::Number(value))) => Ok(Value::Number(*value)),
            Some(Snapshot::Value(SettingValue::Text(value))) => {
                Ok(Value::String(lua.create_string(value)?))
            }
        }
    }
}
