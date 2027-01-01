use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use busfactory_depot_core::api::{LuggageNeeds, StageResponse};
use busfactory_depot_core::luggage::{
    plan, verify, EntryKind, LuggageLimits, LuggageManifest, Segment,
};
use busfactory_depot_core::resources::parse_bytes;
use busfactory_depot_core::{DepotError, ErrorCode};
use rusqlite::{params, Connection};

use super::{lock, luggage_known, Coordinator};
use crate::store::{int, internal};

fn io(e: std::io::Error) -> DepotError {
    DepotError::new(ErrorCode::Internal, format!("storing the luggage: {e}"))
}

fn distinct_files(manifest: &LuggageManifest) -> BTreeMap<&str, u64> {
    manifest
        .entries
        .iter()
        .filter_map(|entry| match &entry.kind {
            EntryKind::File { size, sha256, .. } => Some((sha256.as_str(), *size)),
            EntryKind::Symlink { .. } => None,
        })
        .collect()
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
        let json = serde_json::to_vec(manifest).map_err(internal)?;
        let files = distinct_files(manifest);
        let now = int(self.clock.now_ms());
        let mut db = lock(&self.db);
        if luggage_known(&db, digest)? {
            db.execute(
                "UPDATE luggage SET created_ms = ?2 WHERE digest = ?1",
                params![digest, now],
            )
            .map_err(internal)?;
            return Ok(LuggageNeeds {
                missing: Vec::new(),
                staged: Some(StageResponse {
                    digest: digest.to_string(),
                    already_present: true,
                }),
            });
        }
        let mut missing = Vec::new();
        {
            let mut known = db
                .prepare("SELECT size FROM luggage_objects WHERE sha256 = ?1")
                .map_err(internal)?;
            for (sha256, size) in &files {
                match known.query_row([sha256], |r| r.get::<_, i64>(0)) {
                    Ok(stored) if stored == int(*size) => {}
                    Ok(_) => {
                        return Err(DepotError::new(
                            ErrorCode::LuggageInvalid,
                            format!("the stored object {sha256} is not the size in the manifest"),
                        ))
                    }
                    Err(rusqlite::Error::QueryReturnedNoRows) => {
                        missing.push((*sha256).to_string())
                    }
                    Err(e) => return Err(internal(e)),
                }
            }
        }
        if !missing.is_empty() {
            return Ok(LuggageNeeds {
                missing,
                staged: None,
            });
        }
        let dir = self.config().server.blob_dir().join("luggage");
        std::fs::write(dir.join(format!("{digest}.json")), &json).map_err(io)?;
        let tx = db.transaction().map_err(internal)?;
        tx.execute(
            "INSERT INTO luggage (digest, bytes, created_ms, deduped) VALUES (?1, ?2, ?3, 1)",
            params![digest, int(json.len() as u64), now],
        )
        .map_err(internal)?;
        {
            let mut hold = tx
                .prepare(
                    "UPDATE luggage_objects SET refs = refs + 1, touched_ms = ?2 WHERE sha256 = ?1",
                )
                .map_err(internal)?;
            for sha256 in files.keys() {
                hold.execute(params![sha256, now]).map_err(internal)?;
            }
        }
        tx.commit().map_err(internal)?;
        Ok(LuggageNeeds {
            missing,
            staged: Some(StageResponse {
                digest: digest.to_string(),
                already_present: false,
            }),
        })
    }

    pub fn store_object(&self, sha256: &str, frame: &Path) -> Result<(), DepotError> {
        let max = parse_bytes(&self.config().limits.max_luggage)?;
        let size = verify(std::fs::File::open(frame).map_err(io)?, sha256, max)?;
        let bytes = std::fs::metadata(frame).map_err(io)?.len();
        let target = self.object_path(sha256);
        let db = lock(&self.db);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(io)?;
        }
        std::fs::rename(frame, &target).map_err(io)?;
        db.execute(
            "INSERT INTO luggage_objects (sha256, size, bytes, refs, touched_ms) VALUES (?1, ?2, ?3, 0, ?4)
             ON CONFLICT (sha256) DO UPDATE SET touched_ms = excluded.touched_ms",
            params![sha256, int(size), int(bytes), int(self.clock.now_ms())],
        )
        .map_err(internal)?;
        Ok(())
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

    pub(super) fn object_bytes(&self, db: &Connection) -> Result<u64, DepotError> {
        db.query_row(
            "SELECT COALESCE(SUM(bytes), 0) FROM luggage_objects",
            [],
            |r| r.get::<_, i64>(0),
        )
        .map(|bytes| u64::try_from(bytes).unwrap_or(0))
        .map_err(internal)
    }

    pub(super) fn exclusive_object_bytes(&self, db: &Connection, digest: &str) -> u64 {
        let Some(manifest) = self.held_manifest(digest) else {
            return 0;
        };
        let Ok(mut alone) =
            db.prepare("SELECT bytes FROM luggage_objects WHERE sha256 = ?1 AND refs <= 1")
        else {
            return 0;
        };
        distinct_files(&manifest)
            .keys()
            .filter_map(|sha256| alone.query_row([sha256], |r| r.get::<_, i64>(0)).ok())
            .map(|bytes| u64::try_from(bytes).unwrap_or(0))
            .sum()
    }

    pub(super) fn release_objects(&self, db: &Connection, digest: &str) -> Result<(), DepotError> {
        let Some(manifest) = self.held_manifest(digest) else {
            tracing::warn!(%digest, "the manifest of this luggage cannot be read, so its files stay counted");
            return Ok(());
        };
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
            for sha256 in distinct_files(&manifest).keys() {
                release.execute([sha256]).map_err(internal)?;
                if unnamed
                    .query_row([sha256], |r| r.get::<_, bool>(0))
                    .unwrap_or(false)
                {
                    gone.push((*sha256).to_string());
                }
            }
        }
        self.drop_objects(&tx, &gone)?;
        tx.commit().map_err(internal)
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
        self.drop_objects(&tx, &gone)?;
        tx.commit().map_err(internal)
    }

    fn drop_objects(&self, db: &Connection, gone: &[String]) -> Result<(), DepotError> {
        for sha256 in gone {
            db.execute("DELETE FROM luggage_objects WHERE sha256 = ?1", [sha256])
                .map_err(internal)?;
            match std::fs::remove_file(self.object_path(sha256)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(e)),
                _ => {}
            }
        }
        Ok(())
    }

    fn held_manifest(&self, digest: &str) -> Option<LuggageManifest> {
        let json = self
            .config()
            .server
            .blob_dir()
            .join("luggage")
            .join(format!("{digest}.json"));
        serde_json::from_slice(&std::fs::read(json).ok()?).ok()
    }
}
