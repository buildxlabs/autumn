//! Installed extensions' non-secret settings and LAN host exceptions
//! (ADR 0012, #265 §3, #270).
//!
//! Values are stored as opaque text that `extensions` encodes and checks
//! against the manifest. `secret` values never come here. Rows are deleted
//! with their extension.

use std::collections::BTreeMap;

use domain::ExtensionId;
use sqlx::SqlitePool;

use crate::DbError;

/// Storage for extension settings.
#[derive(Debug, Clone, Copy)]
pub struct ExtensionSettingsRepo<'a> {
    pool: &'a SqlitePool,
}

impl<'a> ExtensionSettingsRepo<'a> {
    pub(crate) fn new(pool: &'a SqlitePool) -> Self {
        Self { pool }
    }

    /// The extension's stored values, by key.
    ///
    /// # Errors
    ///
    /// [`DbError::Sqlx`] when the query fails.
    pub async fn values(&self, id: &ExtensionId) -> Result<BTreeMap<String, String>, DbError> {
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT key, value FROM extension_settings WHERE extension_id = ?")
                .bind(id.as_str())
                .fetch_all(self.pool)
                .await?;
        Ok(rows.into_iter().collect())
    }

    /// Replaces every stored value of the extension with `values`, in one
    /// transaction.
    ///
    /// # Errors
    ///
    /// [`DbError::UnknownExtension`] when nothing has `id`, or
    /// [`DbError::Sqlx`] when a query fails.
    pub async fn replace_values(
        &self,
        id: &ExtensionId,
        values: &BTreeMap<String, String>,
    ) -> Result<(), DbError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let known: Option<i64> = sqlx::query_scalar("SELECT 1 FROM extensions WHERE id = ?")
            .bind(id.as_str())
            .fetch_optional(&mut *tx)
            .await?;
        if known.is_none() {
            return Err(DbError::UnknownExtension(id.clone()));
        }
        sqlx::query("DELETE FROM extension_settings WHERE extension_id = ?")
            .bind(id.as_str())
            .execute(&mut *tx)
            .await?;
        for (key, value) in values {
            sqlx::query(
                "INSERT INTO extension_settings (extension_id, key, value) VALUES (?, ?, ?)",
            )
            .bind(id.as_str())
            .bind(key)
            .bind(value)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// The extension's LAN host exceptions, sorted.
    ///
    /// # Errors
    ///
    /// [`DbError::Sqlx`] when the query fails.
    pub async fn lan_hosts(&self, id: &ExtensionId) -> Result<Vec<String>, DbError> {
        Ok(sqlx::query_scalar(
            "SELECT host FROM extension_lan_hosts WHERE extension_id = ? ORDER BY host",
        )
        .bind(id.as_str())
        .fetch_all(self.pool)
        .await?)
    }

    /// Adds a LAN host exception; adding one twice keeps one.
    ///
    /// # Errors
    ///
    /// [`DbError::UnknownExtension`] when nothing has `id`, or
    /// [`DbError::Sqlx`] when the query fails.
    pub async fn add_lan_host(&self, id: &ExtensionId, host: &str) -> Result<(), DbError> {
        let added = sqlx::query(
            "INSERT OR IGNORE INTO extension_lan_hosts (extension_id, host)
             SELECT id, ? FROM extensions WHERE id = ?",
        )
        .bind(host)
        .bind(id.as_str())
        .execute(self.pool)
        .await?
        .rows_affected();
        if added == 0
            && self
                .lan_hosts(id)
                .await?
                .iter()
                .all(|stored| stored != host)
        {
            return Err(DbError::UnknownExtension(id.clone()));
        }
        Ok(())
    }

    /// Removes a LAN host exception. Returns whether it was there.
    ///
    /// # Errors
    ///
    /// [`DbError::Sqlx`] when the query fails.
    pub async fn remove_lan_host(&self, id: &ExtensionId, host: &str) -> Result<bool, DbError> {
        let removed =
            sqlx::query("DELETE FROM extension_lan_hosts WHERE extension_id = ? AND host = ?")
                .bind(id.as_str())
                .bind(host)
                .execute(self.pool)
                .await?
                .rows_affected();
        Ok(removed > 0)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;
    use crate::{Db, NewExtension};

    async fn db() -> (tempfile::TempDir, Db) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("autumn.db")).await.unwrap();
        let package = NewExtension {
            id: ExtensionId::new("my-ext"),
            origin_url: "https://example.org/index.json".to_owned(),
            version: "1.0.0".to_owned(),
            kind: "torrent-provider".to_owned(),
            runtime: "luau".to_owned(),
            manifest_json: "{}".to_owned(),
            payload: "return {}".to_owned(),
        };
        db.extensions()
            .install(&package, UNIX_EPOCH + Duration::from_secs(1))
            .await
            .unwrap();
        (dir, db)
    }

    #[tokio::test]
    async fn values_replace_and_go_with_the_extension() {
        let (_dir, db) = db().await;
        let id = ExtensionId::new("my-ext");
        let repo = db.extension_settings();
        let values = BTreeMap::from([("a".to_owned(), "1".to_owned())]);
        repo.replace_values(&id, &values).await.unwrap();
        let values = BTreeMap::from([("b".to_owned(), "\"x\"".to_owned())]);
        repo.replace_values(&id, &values).await.unwrap();
        assert_eq!(repo.values(&id).await.unwrap(), values);

        repo.add_lan_host(&id, "nas.local:8080").await.unwrap();
        repo.add_lan_host(&id, "nas.local:8080").await.unwrap();
        assert_eq!(repo.lan_hosts(&id).await.unwrap(), ["nas.local:8080"]);

        db.extensions().uninstall(&id).await.unwrap();
        assert_eq!(repo.values(&id).await.unwrap(), BTreeMap::new());
        assert_eq!(repo.lan_hosts(&id).await.unwrap(), Vec::<String>::new());
    }

    #[tokio::test]
    async fn unknown_extensions_are_errors() {
        let (_dir, db) = db().await;
        let id = ExtensionId::new("missing");
        let repo = db.extension_settings();
        let error = repo
            .replace_values(&id, &BTreeMap::new())
            .await
            .unwrap_err();
        assert!(matches!(error, DbError::UnknownExtension(_)), "{error:?}");
        let error = repo.add_lan_host(&id, "nas.local").await.unwrap_err();
        assert!(matches!(error, DbError::UnknownExtension(_)), "{error:?}");
        assert!(!repo.remove_lan_host(&id, "nas.local").await.unwrap());
    }
}
