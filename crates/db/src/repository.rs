//! Extension repositories and which repository each install came from
//! (ADR 0013, #266).
//!
//! This module stores rows; `extensions` normalizes URLs and parses the
//! cached index.

use std::{
    collections::BTreeMap,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use domain::ExtensionId;
use sqlx::{FromRow, SqlitePool};

use crate::DbError;

/// One added repository.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RepositoryRow {
    /// The normalized index URL.
    pub url: String,
    /// The index's `name`, once a fetch succeeded.
    pub name: Option<String>,
    /// Whether the user hid its entries from the Marketplace.
    pub hidden: bool,
    /// The last index body that parsed.
    pub index_json: Option<String>,
    /// When the cached index was last successfully refreshed, if known.
    pub refreshed_at: Option<SystemTime>,
    /// When the last refresh was attempted, whether it succeeded or failed.
    pub last_attempted_at: Option<SystemTime>,
    /// Why the last refresh failed, if it did.
    pub last_error: Option<String>,
    /// When the user added it.
    pub added_at: SystemTime,
}

#[derive(FromRow)]
struct Row {
    url: String,
    name: Option<String>,
    hidden: i64,
    index_json: Option<String>,
    refreshed_at: Option<i64>,
    last_attempted_at: Option<i64>,
    last_error: Option<String>,
    added_at: i64,
}

impl Row {
    fn into_row(self) -> Result<RepositoryRow, DbError> {
        Ok(RepositoryRow {
            url: self.url,
            name: self.name,
            hidden: self.hidden != 0,
            index_json: self.index_json,
            refreshed_at: self
                .refreshed_at
                .map(|at| time(at, "repositories.refreshed_at"))
                .transpose()?,
            last_attempted_at: self
                .last_attempted_at
                .map(|at| time(at, "repositories.last_attempted_at"))
                .transpose()?,
            last_error: self.last_error,
            added_at: time(self.added_at, "repositories.added_at")?,
        })
    }
}

/// Storage for repositories.
#[derive(Debug, Clone, Copy)]
pub struct RepositoryRepo<'a> {
    pool: &'a SqlitePool,
}

impl<'a> RepositoryRepo<'a> {
    pub(crate) fn new(pool: &'a SqlitePool) -> Self {
        Self { pool }
    }

    /// Adds a repository, shown. Returns `false` when the URL is already
    /// added, leaving it as it was.
    ///
    /// # Errors
    ///
    /// [`DbError::Sqlx`] when the query fails.
    pub async fn add(&self, url: &str, now: SystemTime) -> Result<bool, DbError> {
        let added = sqlx::query("INSERT OR IGNORE INTO repositories (url, added_at) VALUES (?, ?)")
            .bind(url)
            .bind(seconds(now))
            .execute(self.pool)
            .await?
            .rows_affected();
        Ok(added > 0)
    }

    /// Every repository, by URL.
    ///
    /// # Errors
    ///
    /// [`DbError::Sqlx`] when the query fails, or [`DbError::InvalidRow`]
    /// when a stored time is negative.
    pub async fn list(&self) -> Result<Vec<RepositoryRow>, DbError> {
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT url, name, hidden, index_json, refreshed_at, last_attempted_at, last_error, added_at
                 FROM repositories ORDER BY url",
        )
        .fetch_all(self.pool)
        .await?;
        rows.into_iter().map(Row::into_row).collect()
    }

    /// One repository, if added.
    ///
    /// # Errors
    ///
    /// As [`Self::list`].
    pub async fn get(&self, url: &str) -> Result<Option<RepositoryRow>, DbError> {
        let row: Option<Row> = sqlx::query_as(
            "SELECT url, name, hidden, index_json, refreshed_at, last_attempted_at, last_error, added_at
                 FROM repositories WHERE url = ?",
        )
        .bind(url)
        .fetch_optional(self.pool)
        .await?;
        row.map(Row::into_row).transpose()
    }

    /// Deletes the repository and its cached index. Returns whether it was
    /// there. Its installs keep their `repository_installs` rows.
    ///
    /// # Errors
    ///
    /// [`DbError::Sqlx`] when the query fails.
    pub async fn remove(&self, url: &str) -> Result<bool, DbError> {
        let removed = sqlx::query("DELETE FROM repositories WHERE url = ?")
            .bind(url)
            .execute(self.pool)
            .await?
            .rows_affected();
        Ok(removed > 0)
    }

    /// Shows or hides the repository's entries. Returns whether it exists.
    ///
    /// # Errors
    ///
    /// [`DbError::Sqlx`] when the query fails.
    pub async fn set_hidden(&self, url: &str, hidden: Visibility) -> Result<bool, DbError> {
        let changed = sqlx::query("UPDATE repositories SET hidden = ? WHERE url = ?")
            .bind(i64::from(hidden == Visibility::Hidden))
            .bind(url)
            .execute(self.pool)
            .await?
            .rows_affected();
        Ok(changed > 0)
    }

    /// Records a successful refresh: the index body and its name, clearing
    /// the last error.
    ///
    /// # Errors
    ///
    /// [`DbError::Sqlx`] when the query fails.
    pub async fn store_index(
        &self,
        url: &str,
        name: &str,
        index_json: &str,
        now: SystemTime,
    ) -> Result<(), DbError> {
        sqlx::query(
            "UPDATE repositories SET name = ?, index_json = ?, refreshed_at = ?3,
             last_attempted_at = ?3, last_error = NULL
             WHERE url = ?4",
        )
        .bind(name)
        .bind(index_json)
        .bind(seconds(now))
        .bind(url)
        .execute(self.pool)
        .await?;
        Ok(())
    }

    /// Records a failed refresh, keeping the cached index.
    ///
    /// # Errors
    ///
    /// [`DbError::Sqlx`] when the query fails.
    pub async fn store_error(
        &self,
        url: &str,
        error: &str,
        now: SystemTime,
    ) -> Result<(), DbError> {
        sqlx::query("UPDATE repositories SET last_error = ?, last_attempted_at = ? WHERE url = ?")
            .bind(error)
            .bind(seconds(now))
            .bind(url)
            .execute(self.pool)
            .await?;
        Ok(())
    }

    /// Records that extension `id` was installed from `url`.
    ///
    /// # Errors
    ///
    /// [`DbError::Sqlx`] when the query fails.
    pub async fn record_install(&self, id: &ExtensionId, url: &str) -> Result<(), DbError> {
        sqlx::query(
            "INSERT INTO repository_installs (extension_id, repository_url) VALUES (?, ?)
             ON CONFLICT (extension_id) DO UPDATE SET repository_url = excluded.repository_url",
        )
        .bind(id.as_str())
        .bind(url)
        .execute(self.pool)
        .await?;
        Ok(())
    }

    /// Forgets which repository `id` came from, when a replace installs it
    /// from a direct manifest URL instead.
    ///
    /// # Errors
    ///
    /// [`DbError::Sqlx`] when the query fails.
    pub async fn forget_install(&self, id: &ExtensionId) -> Result<(), DbError> {
        sqlx::query("DELETE FROM repository_installs WHERE extension_id = ?")
            .bind(id.as_str())
            .execute(self.pool)
            .await?;
        Ok(())
    }

    /// Each installed extension that came from a repository, with that
    /// repository's URL.
    ///
    /// # Errors
    ///
    /// [`DbError::Sqlx`] when the query fails.
    pub async fn installs(&self) -> Result<BTreeMap<ExtensionId, String>, DbError> {
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT extension_id, repository_url FROM repository_installs")
                .fetch_all(self.pool)
                .await?;
        Ok(rows
            .into_iter()
            .map(|(id, url)| (ExtensionId::new(id), url))
            .collect())
    }
}

/// Whether a repository's entries show in the Marketplace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Visibility {
    /// Its entries are listed.
    Shown,
    /// Its entries are left out.
    Hidden,
}

fn seconds(at: SystemTime) -> i64 {
    let elapsed = at.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    i64::try_from(elapsed).unwrap_or(i64::MAX)
}

fn time(seconds: i64, column: &'static str) -> Result<SystemTime, DbError> {
    let seconds = u64::try_from(seconds).map_err(|_| DbError::InvalidRow(column))?;
    Ok(UNIX_EPOCH + Duration::from_secs(seconds))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Db, NewExtension};

    const URL: &str = "https://example.org/index.json";

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    async fn db() -> (tempfile::TempDir, Db) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("autumn.db")).await.unwrap();
        (dir, db)
    }

    #[tokio::test]
    async fn add_refresh_hide_and_remove() {
        let (_dir, db) = db().await;
        let repo = db.repositories();
        assert!(repo.add(URL, at(1)).await.unwrap());
        assert!(
            !repo.add(URL, at(2)).await.unwrap(),
            "a duplicate is ignored"
        );

        repo.store_index(URL, "Example", "{}", at(10))
            .await
            .unwrap();
        repo.store_error(URL, "timed out", at(20)).await.unwrap();
        let row = repo.get(URL).await.unwrap().unwrap();
        assert_eq!(row.name.as_deref(), Some("Example"));
        assert_eq!(row.index_json.as_deref(), Some("{}"), "kept on failure");
        assert_eq!(row.last_error.as_deref(), Some("timed out"));
        assert_eq!(row.refreshed_at, Some(at(10)));
        assert_eq!(row.last_attempted_at, Some(at(20)));
        assert_eq!(row.added_at, at(1));

        assert!(repo.set_hidden(URL, Visibility::Hidden).await.unwrap());
        assert!(repo.get(URL).await.unwrap().unwrap().hidden);
        assert!(repo.remove(URL).await.unwrap());
        assert_eq!(repo.list().await.unwrap(), Vec::new());
    }

    #[tokio::test]
    async fn installs_outlive_their_repository_but_not_their_extension() {
        let (_dir, db) = db().await;
        let id = ExtensionId::new("my-ext");
        let package = NewExtension {
            id: id.clone(),
            origin_url: URL.to_owned(),
            version: "1.0.0".to_owned(),
            kind: "torrent-provider".to_owned(),
            runtime: "luau".to_owned(),
            manifest_json: "{}".to_owned(),
            payload: "return {}".to_owned(),
        };
        db.extensions().install(&package, at(1)).await.unwrap();
        let repo = db.repositories();
        repo.add(URL, at(1)).await.unwrap();
        repo.record_install(&id, URL).await.unwrap();

        repo.remove(URL).await.unwrap();
        assert_eq!(
            repo.installs().await.unwrap(),
            BTreeMap::from([(id.clone(), URL.to_owned())])
        );
        db.extensions().uninstall(&id).await.unwrap();
        assert_eq!(repo.installs().await.unwrap(), BTreeMap::new());
    }
}
