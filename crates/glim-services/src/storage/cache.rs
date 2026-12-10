//! Durable reader previews in the application database.
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, types::ToSqlOutput};
use sha2::{Digest, Sha256};
use std::{fs, io, path::Path, time::Duration};

const CACHE_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS cache_entries(
    kind TEXT NOT NULL, key BLOB NOT NULL, payload BLOB NOT NULL,
    checksum BLOB NOT NULL, PRIMARY KEY(kind,key)
) WITHOUT ROWID;";

pub(super) fn migrate_legacy(db: &mut Connection, directory: &Path) -> Result<()> {
    // Keep the additive cache table compatible with older builds used for app recovery.
    db.execute_batch(CACHE_SCHEMA)?;
    let path = directory.join("glim-cache.sqlite3");
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        metadata.is_file(),
        "Legacy cache path is not a regular file"
    );
    let mut source = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    source.busy_timeout(Duration::ZERO)?;
    source.execute_batch("PRAGMA locking_mode=EXCLUSIVE;")?;
    let snapshot = source.transaction_with_behavior(TransactionBehavior::Exclusive)?;
    let version: i64 = snapshot.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version == 1 {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut select =
                snapshot.prepare("SELECT kind,key,payload,checksum FROM cache_entries")?;
            let mut rows = select.query([])?;
            let mut insert = tx.prepare(
                "INSERT INTO cache_entries(kind,key,payload,checksum) VALUES(?1,?2,?3,?4)
                 ON CONFLICT(kind,key) DO NOTHING",
            )?;
            while let Some(row) = rows.next()? {
                insert.execute([
                    ToSqlOutput::Borrowed(row.get_ref(0)?),
                    ToSqlOutput::Borrowed(row.get_ref(1)?),
                    ToSqlOutput::Borrowed(row.get_ref(2)?),
                    ToSqlOutput::Borrowed(row.get_ref(3)?),
                ])?;
            }
        }
        tx.commit()?;
    } else {
        let has_schema: bool =
            snapshot.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema)", [], |row| {
                row.get(0)
            })?;
        ensure!(
            version == 0 && !has_schema,
            "Unrecognized legacy cache schema"
        );
    }
    snapshot.commit()?;
    // Leaving WAL mode lets SQLite checkpoint committed frames and retire the journal.
    let mode: String = source.query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))?;
    ensure!(
        mode == "delete",
        "Cannot checkpoint the legacy cache database"
    );
    source.close().map_err(|(_, error)| error)?;
    // Exclusive WAL access does not map an existing shared-memory file.
    match fs::remove_file(directory.join("glim-cache.sqlite3-shm")) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    fs::remove_file(path)?;
    Ok(())
}

pub(crate) struct CacheStore {
    db: Connection,
}

impl CacheStore {
    pub(crate) fn open() -> Result<Self> {
        Self::open_at(&crate::storage::directory()?)
    }

    pub(crate) fn open_at(directory: &Path) -> Result<Self> {
        let db = super::open_at(directory)?;
        db.busy_timeout(Duration::from_millis(
            crate::limits::SQLITE_BUSY_MILLISECONDS as u64,
        ))?;
        db.execute_batch(CACHE_SCHEMA)?;
        Ok(Self { db })
    }

    /// The consumer reads a verified payload while the SQLite row is alive.
    /// Keep this work bounded and synchronous because it holds a WAL read snapshot.
    pub(crate) fn load<T>(
        &self,
        kind: &str,
        key: &[u8],
        maximum: usize,
        consume: impl FnOnce(&[u8]) -> T,
    ) -> Result<Option<T>> {
        let mut statement = self.db.prepare(
            "SELECT payload,checksum FROM cache_entries
             WHERE kind=?1 AND key=?2 AND length(payload)<=?3 AND length(checksum)=32",
        )?;
        let mut rows = statement.query((kind, key, i64::try_from(maximum)?))?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let payload = row
            .get_ref(0)?
            .as_blob()
            .context("Invalid cache payload column")?;
        let checksum = row
            .get_ref(1)?
            .as_blob()
            .context("Invalid cache checksum column")?;
        Ok((Sha256::digest(payload).as_slice() == checksum).then(|| consume(payload)))
    }

    pub(crate) fn remember(&self, kind: &str, key: &[u8], payload: &[u8]) -> Result<()> {
        let checksum = Sha256::digest(payload);
        self.db.execute(
            "INSERT INTO cache_entries(kind,key,payload,checksum) VALUES(?1,?2,?3,?4)
             ON CONFLICT(kind,key) DO UPDATE SET payload=excluded.payload,checksum=excluded.checksum",
            (kind, key, payload, checksum.as_slice()),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_committed_wal_entries_without_replacing_current_cache() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("glim-cache.sqlite3");
        let source = Connection::open(&path)?;
        source.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
            true,
        )?;
        source.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")?;
        source.execute_batch(CACHE_SCHEMA)?;
        source.pragma_update(None, "user_version", 1)?;
        let legacy = CacheStore { db: source };
        legacy.remember("diagram", b"wal-only", b"legacy")?;
        legacy.remember("diagram", b"shared", b"stale")?;

        let cache = CacheStore::open_at(directory.path())?;
        cache.remember("diagram", b"shared", b"current")?;
        let mut main = super::super::open_at(directory.path())?;
        assert!(migrate_legacy(&mut main, directory.path()).is_err());
        assert!(path.is_file());
        drop(legacy);
        assert!(directory.path().join("glim-cache.sqlite3-wal").is_file());

        migrate_legacy(&mut main, directory.path())?;
        migrate_legacy(&mut main, directory.path())?;
        for suffix in ["", "-wal", "-shm"] {
            assert!(
                !directory
                    .path()
                    .join(format!("glim-cache.sqlite3{suffix}"))
                    .exists()
            );
        }
        for (key, expected) in [
            (b"wal-only".as_slice(), b"legacy".as_slice()),
            (b"shared", b"current"),
        ] {
            assert_eq!(
                cache.load("diagram", key, 16, <[u8]>::to_vec)?.as_deref(),
                Some(expected)
            );
        }
        Ok(())
    }

    #[test]
    fn reopening_preserves_all_entries_and_checks_each_payload() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let cache = CacheStore::open_at(directory.path())?;
        cache.remember("image", b"a", b"first")?;
        cache.remember("image", b"b", b"second")?;
        cache.remember("diagram", b"a", b"third")?;
        drop(cache);
        let cache = CacheStore::open_at(directory.path())?;
        assert_eq!(
            cache.load("image", b"a", 5, <[u8]>::to_vec)?.as_deref(),
            Some(&b"first"[..])
        );
        assert_eq!(
            cache.load("image", b"b", 6, <[u8]>::to_vec)?.as_deref(),
            Some(&b"second"[..])
        );
        assert_eq!(
            cache.load("diagram", b"a", 5, <[u8]>::to_vec)?.as_deref(),
            Some(&b"third"[..])
        );
        assert!(cache.load("image", b"a", 4, |_| unreachable!())?.is_none());
        cache.db.execute(
            "UPDATE cache_entries SET payload=x'00' WHERE kind='image' AND key=x'61'",
            [],
        )?;
        assert!(cache.load("image", b"a", 5, |_| unreachable!())?.is_none());
        cache.remember("image", b"a", b"fixed")?;
        assert_eq!(
            cache.load("image", b"a", 5, <[u8]>::to_vec)?.as_deref(),
            Some(&b"fixed"[..])
        );
        Ok(())
    }
}
