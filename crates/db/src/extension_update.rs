//! Updating installed extensions: the one-slot rollback, the skipped
//! version, and the update transaction (ADR 0013, #266 §4).

use std::{
    collections::BTreeMap,
    time::{SystemTime, UNIX_EPOCH},
};

use domain::ExtensionId;
use sqlx::SqlitePool;

use crate::{DbError, NewExtension};

/// What an update does with the package it replaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Rollback<'a> {
    /// Keep it as the rollback snapshot (an update or replace).
    Snapshot {
        /// Provenance of the incoming package, or none for a manifest URL.
        repository: Option<&'a str>,
    },
    /// Drop the snapshot (a rollback, which consumes it).
    Clear,
}

/// Storage for extension updates.
#[derive(Debug, Clone, Copy)]
pub struct ExtensionUpdateRepo<'a> {
    pool: &'a SqlitePool,
}

impl<'a> ExtensionUpdateRepo<'a> {
    pub(crate) fn new(pool: &'a SqlitePool) -> Self {
        Self { pool }
    }

    /// Replaces `package.id`'s package and its non-secret settings in one
    /// transaction with the repository-install marker. Clears `auto_disabled`, `last_error` and
    /// `skipped_version`; keeps `enabled`. Nothing changes on failure.
    ///
    /// # Errors
    ///
    /// [`DbError::UnknownExtension`] when nothing has the id, or
    /// [`DbError::Sqlx`] when a query fails.
    pub async fn apply(
        &self,
        package: &NewExtension,
        settings: &BTreeMap<String, String>,
        rollback: Rollback<'_>,
        now: SystemTime,
    ) -> Result<(), DbError> {
        let id = package.id.as_str();
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        // SQLite evaluates every right-hand side against the old row, so the
        // snapshot copies the package being replaced.
        let restored_repository: Option<String> = match rollback {
            Rollback::Snapshot { .. } => None,
            Rollback::Clear => {
                sqlx::query_scalar("SELECT rollback_repository_url FROM extensions WHERE id = ?")
                    .bind(id)
                    .fetch_optional(&mut *tx)
                    .await?
                    .flatten()
            }
        };
        let repository = match rollback {
            Rollback::Snapshot { repository } => repository,
            Rollback::Clear => restored_repository.as_deref(),
        };
        let update = match rollback {
            Rollback::Snapshot { .. } => sqlx::query(
                "UPDATE extensions SET
                 rollback_repository_url = (
                    SELECT repository_url FROM repository_installs WHERE extension_id = extensions.id
                 ),
                 rollback_origin_url = origin_url, rollback_version = version,
                 rollback_type = type, rollback_runtime = runtime,
                 rollback_manifest_json = manifest_json, rollback_payload = payload,
                 origin_url = ?, version = ?, type = ?, runtime = ?, manifest_json = ?,
                 payload = ?, auto_disabled = 0, last_error = NULL, skipped_version = NULL,
                 updated_at = ?
                 WHERE id = ?",
            ),
            Rollback::Clear => sqlx::query(
                "UPDATE extensions SET
                 rollback_repository_url = NULL,
                 rollback_origin_url = NULL, rollback_version = NULL, rollback_type = NULL,
                 rollback_runtime = NULL, rollback_manifest_json = NULL, rollback_payload = NULL,
                 origin_url = ?, version = ?, type = ?, runtime = ?, manifest_json = ?,
                 payload = ?, auto_disabled = 0, last_error = NULL, skipped_version = NULL,
                 updated_at = ?
                 WHERE id = ?",
            ),
        };
        let changed = update
            .bind(&package.origin_url)
            .bind(&package.version)
            .bind(&package.kind)
            .bind(&package.runtime)
            .bind(&package.manifest_json)
            .bind(&package.payload)
            .bind(seconds(now))
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        if changed == 0 {
            return Err(DbError::UnknownExtension(package.id.clone()));
        }
        sqlx::query("DELETE FROM extension_settings WHERE extension_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        for (key, value) in settings {
            sqlx::query(
                "INSERT INTO extension_settings (extension_id, key, value) VALUES (?, ?, ?)",
            )
            .bind(id)
            .bind(key)
            .bind(value)
            .execute(&mut *tx)
            .await?;
        }
        if let Some(repository) = repository {
            sqlx::query(
                "INSERT INTO repository_installs (extension_id, repository_url) VALUES (?, ?)
                 ON CONFLICT(extension_id) DO UPDATE SET repository_url = excluded.repository_url",
            )
            .bind(id)
            .bind(repository)
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query("DELETE FROM repository_installs WHERE extension_id = ?")
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// The package an update replaced, if a rollback is possible.
    ///
    /// # Errors
    ///
    /// [`DbError::Sqlx`] when the query fails.
    pub async fn rollback_slot(&self, id: &ExtensionId) -> Result<Option<NewExtension>, DbError> {
        type Slot = (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let slot: Option<Slot> = sqlx::query_as(
            "SELECT rollback_origin_url, rollback_version, rollback_type, rollback_runtime,
                    rollback_manifest_json, rollback_payload
             FROM extensions WHERE id = ?",
        )
        .bind(id.as_str())
        .fetch_optional(self.pool)
        .await?;
        Ok(match slot {
            Some((
                Some(origin_url),
                Some(version),
                Some(kind),
                Some(runtime),
                Some(manifest_json),
                Some(payload),
            )) => Some(NewExtension {
                id: id.clone(),
                origin_url,
                version,
                kind,
                runtime,
                manifest_json,
                payload,
            }),
            _ => None,
        })
    }

    /// The version the user skipped, if any.
    ///
    /// # Errors
    ///
    /// [`DbError::Sqlx`] when the query fails.
    pub async fn skipped(&self, id: &ExtensionId) -> Result<Option<String>, DbError> {
        let skipped: Option<Option<String>> =
            sqlx::query_scalar("SELECT skipped_version FROM extensions WHERE id = ?")
                .bind(id.as_str())
                .fetch_optional(self.pool)
                .await?;
        Ok(skipped.flatten())
    }

    /// Stores the skipped version.
    ///
    /// # Errors
    ///
    /// [`DbError::UnknownExtension`] when nothing has `id`, or
    /// [`DbError::Sqlx`] when the query fails.
    pub async fn skip(&self, id: &ExtensionId, version: &str) -> Result<(), DbError> {
        let changed = sqlx::query("UPDATE extensions SET skipped_version = ? WHERE id = ?")
            .bind(version)
            .bind(id.as_str())
            .execute(self.pool)
            .await?
            .rows_affected();
        if changed == 0 {
            return Err(DbError::UnknownExtension(id.clone()));
        }
        Ok(())
    }
}

fn seconds(at: SystemTime) -> i64 {
    let elapsed = at.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    i64::try_from(elapsed).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::{Db, StoredHealth};

    fn package(version: &str) -> NewExtension {
        NewExtension {
            id: ExtensionId::new("my-ext"),
            origin_url: "https://example.org/index.json".to_owned(),
            version: version.to_owned(),
            kind: "torrent-provider".to_owned(),
            runtime: "luau".to_owned(),
            manifest_json: format!("{{\"v\":\"{version}\"}}"),
            payload: format!("-- {version}"),
        }
    }

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    #[tokio::test]
    async fn migration_0026_drops_a_stale_repository_marker() {
        use sqlx::sqlite::SqliteConnectOptions;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pre-0026.db");
        let options = SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true)
            .foreign_keys(true);
        let pool = SqlitePool::connect_with(options).await.unwrap();
        sqlx::migrate!().run_to(25, &pool).await.unwrap();

        // A manifest-URL install replaced a repository install without
        // clearing the old marker. The slot must not inherit that repository.
        let id = ExtensionId::new("stale-ext");
        sqlx::query(
            "INSERT INTO extensions (id, origin_url, version, type, runtime,
                                     manifest_json, payload, installed_at, updated_at)
             VALUES (?, ?, '1.0.0', 'torrent-provider', 'luau', '{}', '-- old', 1, 1)",
        )
        .bind(id.as_str())
        .bind("https://manifest.example/m.json")
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO repository_installs (extension_id, repository_url) VALUES (?, ?)")
            .bind(id.as_str())
            .bind("https://repo.example/index.json")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::migrate!().run(&pool).await.unwrap();
        let markers: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM repository_installs WHERE extension_id = ?")
                .bind(id.as_str())
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(markers, 0, "the stale marker was dropped");
        drop(pool);

        let db = Db::open(&path).await.unwrap();
        let mut next = package("2.0.0");
        next.id = id.clone();
        next.origin_url = "https://manifest.example/m.json".to_owned();
        db.extension_updates()
            .apply(
                &next,
                &BTreeMap::new(),
                Rollback::Snapshot { repository: None },
                at(3),
            )
            .await
            .unwrap();
        let slot_repository: Option<String> =
            sqlx::query_scalar("SELECT rollback_repository_url FROM extensions WHERE id = ?")
                .bind(id.as_str())
                .fetch_optional(db.extension_updates().pool)
                .await
                .unwrap()
                .flatten();
        assert_eq!(
            slot_repository, None,
            "the slot has no repository provenance"
        );
    }

    #[tokio::test]
    async fn an_update_snapshots_the_old_package_and_a_rollback_consumes_it() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("autumn.db")).await.unwrap();
        let id = ExtensionId::new("my-ext");
        db.extensions()
            .install(&package("1.0.0"), at(1))
            .await
            .unwrap();
        let failing = StoredHealth {
            auto_disabled: true,
            last_error: Some("boom"),
        };
        db.extensions()
            .set_health(&id, failing, at(2))
            .await
            .unwrap();
        let updates = db.extension_updates();
        updates.skip(&id, "1.5.0").await.unwrap();
        assert_eq!(updates.rollback_slot(&id).await.unwrap(), None);

        let settings = BTreeMap::from([("mode".to_owned(), "\"b\"".to_owned())]);
        updates
            .apply(
                &package("2.0.0"),
                &settings,
                Rollback::Snapshot { repository: None },
                at(3),
            )
            .await
            .unwrap();
        let row = db.extensions().get(&id).await.unwrap().unwrap();
        assert_eq!(row.package, package("2.0.0"));
        assert!(
            !row.auto_disabled && row.last_error.is_none(),
            "health is reset"
        );
        assert_eq!(updates.skipped(&id).await.unwrap(), None);
        assert_eq!(db.extension_settings().values(&id).await.unwrap(), settings);
        assert_eq!(
            updates.rollback_slot(&id).await.unwrap(),
            Some(package("1.0.0"))
        );

        updates
            .apply(&package("1.0.0"), &BTreeMap::new(), Rollback::Clear, at(4))
            .await
            .unwrap();
        assert_eq!(
            db.extensions().get(&id).await.unwrap().unwrap().package,
            package("1.0.0")
        );
        assert_eq!(updates.rollback_slot(&id).await.unwrap(), None);
    }
    #[tokio::test]
    async fn a_failed_marker_restore_keeps_the_package_settings_and_slot() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("autumn.db")).await.unwrap();
        let previous = package("1.0.0");
        let replacement = package("2.0.0");
        let id = &previous.id;
        db.extensions().install(&previous, at(1)).await.unwrap();
        db.repositories()
            .record_install(id, &previous.origin_url)
            .await
            .unwrap();
        let settings = BTreeMap::from([("mode".to_owned(), "\"new\"".to_owned())]);
        let updates = db.extension_updates();
        updates
            .apply(
                &replacement,
                &settings,
                Rollback::Snapshot { repository: None },
                at(2),
            )
            .await
            .unwrap();
        assert!(
            db.repositories().installs().await.unwrap().is_empty(),
            "a manifest URL update clears the old repository marker"
        );
        sqlx::query(
            "CREATE TRIGGER refuse_marker BEFORE INSERT ON repository_installs
             BEGIN SELECT RAISE(ABORT, 'refused'); END",
        )
        .execute(updates.pool)
        .await
        .unwrap();

        assert!(
            updates
                .apply(&previous, &BTreeMap::new(), Rollback::Clear, at(3))
                .await
                .is_err()
        );
        assert_eq!(
            db.extensions().get(id).await.unwrap().unwrap().package,
            replacement
        );
        assert_eq!(db.extension_settings().values(id).await.unwrap(), settings);
        assert_eq!(updates.rollback_slot(id).await.unwrap(), Some(previous));
    }
}
