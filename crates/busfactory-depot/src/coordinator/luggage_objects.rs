use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use busfactory_depot_core::api::{LuggageNeeds, StageResponse};
use busfactory_depot_core::luggage::{
    plan, verify, EntryKind, LuggageLimits, LuggageManifest, Segment,
};
use busfactory_depot_core::resources::parse_bytes;
use busfactory_depot_core::{DepotError, ErrorCode};
use rusqlite::{params, Connection, OptionalExtension, Transaction};

use super::{grant_luggage, lock, luggage_known, luggage_owned, Coordinator};
use crate::store::{int, internal};

fn io(e: std::io::Error) -> DepotError {
    DepotError::new(ErrorCode::Internal, format!("storing the luggage: {e}"))
}

impl Coordinator {
    pub fn object_path(&self, sha256: &str) -> PathBuf {
        self.config()
            .server
            .blob_dir()
            .join("luggage")
            .join("objects")
            .join(&sha256[..2])
            .join(format!("{sha256}.zst"))
    }

    pub fn luggage_needs(
        &self,
        principal: &str,
        digest: &str,
        manifest: &LuggageManifest,
    ) -> Result<LuggageNeeds, DepotError> {
        let limits = LuggageLimits {
            max_bytes: parse_bytes(&self.config().limits.max_luggage)?,
            ..LuggageLimits::default()
        };
        if manifest.digest() != digest {
            return Err(DepotError::new(
                ErrorCode::LuggageInvalid,
                "the manifest does not have the digest it was sent under",
            ));
        }
        manifest.check(&limits)?;
        let files: BTreeMap<&str, u64> = manifest
            .entries
            .iter()
            .filter_map(|entry| match &entry.kind {
                EntryKind::File { size, sha256, .. } => Some((sha256.as_str(), *size)),
                EntryKind::Symlink { .. } => None,
            })
            .collect();
        let now = int(self.clock.now_ms());
        let present = |known: bool| LuggageNeeds {
            missing: Vec::new(),
            staged: Some(StageResponse {
                digest: digest.to_string(),
                already_present: known,
            }),
        };
        let mut missing = Vec::new();
        {
            let reader = self.readers.get()?;
            if luggage_owned(&reader, principal, digest)? {
                drop(reader);
                lock(&self.db)
                    .execute(
                        "UPDATE luggage SET created_ms = ?2 WHERE digest = ?1",
                        params![digest, now],
                    )
                    .map_err(internal)?;
                return Ok(present(true));
            }
            let mut stored = reader
                .prepare(
                    "SELECT size, bytes,
                        EXISTS (SELECT 1 FROM luggage_object_owners w
                                WHERE w.sha256 = luggage_objects.sha256 AND w.principal = ?2)
                     FROM luggage_objects WHERE sha256 = ?1",
                )
                .map_err(internal)?;
            for (sha256, size) in &files {
                let row = stored
                    .query_row(params![sha256, principal], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, bool>(2)?,
                        ))
                    })
                    .optional()
                    .map_err(internal)?;
                let intact = match row {
                    Some((_, _, false)) => false,
                    Some((stored_size, _, _)) if stored_size != int(*size) => {
                        return Err(DepotError::new(
                            ErrorCode::LuggageInvalid,
                            format!("the stored object {sha256} is not the size in the manifest"),
                        ))
                    }
                    Some((_, bytes, _)) => std::fs::metadata(self.object_path(sha256))
                        .is_ok_and(|file| file.len() == u64::try_from(bytes).unwrap_or(0)),
                    None => false,
                };
                if !intact {
                    missing.push((*sha256).to_string());
                }
            }
        }
        if !missing.is_empty() {
            return Ok(LuggageNeeds {
                missing,
                staged: None,
            });
        }
        let mut db = lock(&self.db);
        if luggage_known(&db, digest)? {
            grant_luggage(&db, principal, digest)?;
            return Ok(present(false));
        }
        let json = serde_json::to_vec(manifest).map_err(internal)?;
        let dir = self.config().server.blob_dir().join("luggage");
        std::fs::write(dir.join(format!("{digest}.json")), &json).map_err(io)?;
        let tx = db.transaction().map_err(internal)?;
        let refs: Vec<u8> = files
            .keys()
            .flat_map(|sha256| {
                (0..32).map(|at| u8::from_str_radix(&sha256[at * 2..at * 2 + 2], 16).unwrap_or(0))
            })
            .collect();
        tx.execute(
            "INSERT INTO luggage (digest, bytes, created_ms) VALUES (?1, ?2, ?3)",
            params![digest, int(json.len() as u64), now],
        )
        .map_err(internal)?;
        tx.execute(
            "INSERT INTO luggage_object_refs (digest, shas) VALUES (?1, ?2)",
            params![digest, refs],
        )
        .map_err(internal)?;
        grant_luggage(&tx, principal, digest)?;
        {
            let mut hold = tx
                .prepare(
                    "UPDATE luggage_objects SET refs = refs + 1, touched_ms = ?2 WHERE sha256 = ?1",
                )
                .map_err(internal)?;
            for sha256 in files.keys() {
                if hold.execute(params![sha256, now]).map_err(internal)? == 0 {
                    return Ok(LuggageNeeds {
                        missing: vec![(*sha256).to_string()],
                        staged: None,
                    });
                }
            }
        }
        tx.commit().map_err(internal)?;
        Ok(present(false))
    }

    pub fn verify_object(&self, sha256: &str, frame: &Path) -> Result<u64, DepotError> {
        let max = parse_bytes(&self.config().limits.max_luggage)?;
        verify(std::fs::File::open(frame).map_err(io)?, sha256, max)
    }

    pub fn store_objects(
        &self,
        principal: &str,
        batch: &[(String, PathBuf, u64)],
    ) -> Result<(), DepotError> {
        let now = int(self.clock.now_ms());
        let mut db = lock(&self.db);
        let tx = db.transaction().map_err(internal)?;
        for (sha256, frame, size) in batch {
            let target = self.object_path(sha256);
            let bytes = std::fs::metadata(frame).map_err(io)?.len();
            let stored: Option<i64> = tx
                .query_row(
                    "SELECT bytes FROM luggage_objects WHERE sha256 = ?1",
                    [sha256],
                    |r| r.get(0),
                )
                .optional()
                .map_err(internal)?;
            let intact = stored.is_some_and(|held| {
                std::fs::metadata(&target)
                    .is_ok_and(|file| file.len() == u64::try_from(held).unwrap_or(0))
            });
            if intact {
                let _ = std::fs::remove_file(frame);
                tx.execute(
                    "UPDATE luggage_objects SET touched_ms = ?2 WHERE sha256 = ?1",
                    params![sha256, now],
                )
                .map_err(internal)?;
                tx.execute(
                    "INSERT OR IGNORE INTO luggage_object_owners (sha256, principal) VALUES (?1, ?2)",
                    params![sha256, principal],
                )
                .map_err(internal)?;
                continue;
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(io)?;
            }
            std::fs::rename(frame, &target).map_err(io)?;
            tx.execute(
                "INSERT INTO luggage_objects (sha256, size, bytes, refs, touched_ms) VALUES (?1, ?2, ?3, 0, ?4)
                 ON CONFLICT (sha256) DO UPDATE SET size = excluded.size, bytes = excluded.bytes, touched_ms = excluded.touched_ms",
                params![sha256, int(*size), int(bytes), now],
            )
            .map_err(internal)?;
            tx.execute(
                "INSERT OR IGNORE INTO luggage_object_owners (sha256, principal) VALUES (?1, ?2)",
                params![sha256, principal],
            )
            .map_err(internal)?;
        }
        tx.commit().map_err(internal)
    }

    pub fn luggage_segments(&self, digest: &str) -> Result<Vec<Segment>, DepotError> {
        let json = self
            .config()
            .server
            .blob_dir()
            .join("luggage")
            .join(format!("{digest}.json"));
        let text = std::fs::read(json).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                DepotError::new(ErrorCode::NotFound, "that file cannot be read: not found")
            }
            _ => io(e),
        })?;
        let manifest: LuggageManifest = serde_json::from_slice(&text).map_err(internal)?;
        let mut lengths = BTreeMap::new();
        plan(&manifest, |sha256| {
            if let Some(len) = lengths.get(sha256) {
                return Ok(*len);
            }
            let len = std::fs::metadata(self.object_path(sha256))
                .map_err(|e| {
                    DepotError::new(
                        ErrorCode::Internal,
                        format!("the object {sha256} of this luggage cannot be read: {e}"),
                    )
                })?
                .len();
            lengths.insert(sha256.to_string(), len);
            Ok(len)
        })
    }

    pub(super) fn held_refs(&self, db: &Connection, digest: &str) -> Vec<String> {
        let blob: Option<Vec<u8>> = db
            .query_row(
                "SELECT shas FROM luggage_object_refs WHERE digest = ?1",
                [digest],
                |r| r.get(0),
            )
            .optional()
            .unwrap_or(None);
        blob.unwrap_or_default()
            .chunks_exact(32)
            .map(|sha| sha.iter().map(|b| format!("{b:02x}")).collect())
            .collect()
    }

    pub(super) fn release_objects(&self, db: &Connection, digest: &str) -> Result<(), DepotError> {
        let shas = self.held_refs(db, digest);
        let tx = db.unchecked_transaction().map_err(internal)?;
        let mut gone = Vec::new();
        {
            let mut release = tx
                .prepare(
                    "UPDATE luggage_objects SET refs = refs - 1 WHERE sha256 = ?1 AND refs > 0",
                )
                .map_err(internal)?;
            let mut unnamed = tx
                .prepare("SELECT refs = 0 FROM luggage_objects WHERE sha256 = ?1")
                .map_err(internal)?;
            for sha256 in &shas {
                release.execute([sha256]).map_err(internal)?;
                if unnamed
                    .query_row([sha256], |r| r.get::<_, bool>(0))
                    .unwrap_or(false)
                {
                    gone.push(sha256.clone());
                }
            }
        }
        tx.execute(
            "DELETE FROM luggage_object_refs WHERE digest = ?1",
            [digest],
        )
        .map_err(internal)?;
        tx.execute("DELETE FROM luggage WHERE digest = ?1", [digest])
            .map_err(internal)?;
        tx.execute("DELETE FROM luggage_owners WHERE digest = ?1", [digest])
            .map_err(internal)?;
        self.free_objects(tx, &gone)
    }

    pub(super) fn sweep_unnamed_objects(
        &self,
        db: &Connection,
        before_ms: u64,
    ) -> Result<(), DepotError> {
        let tx = db.unchecked_transaction().map_err(internal)?;
        let gone: Vec<String> = tx
            .prepare("SELECT sha256 FROM luggage_objects WHERE refs = 0 AND touched_ms <= ?1")
            .map_err(internal)?
            .query_map([int(before_ms)], |r| r.get(0))
            .map_err(internal)?
            .collect::<Result<_, _>>()
            .map_err(internal)?;
        self.free_objects(tx, &gone)
    }

    fn free_objects(&self, tx: Transaction<'_>, gone: &[String]) -> Result<(), DepotError> {
        for sha256 in gone {
            tx.execute("DELETE FROM luggage_objects WHERE sha256 = ?1", [sha256])
                .map_err(internal)?;
            tx.execute(
                "DELETE FROM luggage_object_owners WHERE sha256 = ?1",
                [sha256],
            )
            .map_err(internal)?;
        }
        tx.commit().map_err(internal)?;
        for sha256 in gone {
            if let Err(e) = std::fs::remove_file(self.object_path(sha256)) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(%sha256, error = %e, "a freed object file could not be removed");
                }
            }
        }
        Ok(())
    }
}
