use super::sfm_identity::{bytes, check, features, file_hash, open, sql};
use crate::{
    error::{Result, SplatError},
    project::manager::atomic_write_json,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
struct Entry {
    generation: Uuid,
    bytes: u64,
    sha256: String,
}

pub(super) struct Cache {
    manifest: PathBuf,
    index: PathBuf,
    generation: Uuid,
    hit: bool,
    // Owned exclusively by this invocation, and never supplied by the manifest.
    temp: Option<PathBuf>,
}

fn plain(path: &Path, directory: bool) -> Result<bool> {
    let m = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    #[cfg(windows)]
    let redirect = std::os::windows::fs::MetadataExt::file_attributes(&m) & 0x400 != 0;
    #[cfg(not(windows))]
    let redirect = false;
    if redirect
        || m.file_type().is_symlink()
        || (directory && !m.is_dir())
        || (!directory && !m.is_file())
    {
        return Err(SplatError::InvalidPath(path.to_path_buf()));
    }
    Ok(true)
}

impl Cache {
    pub(super) fn prepare(
        db: &Path,
        exe: &Path,
        names: &[String],
        cancel: &CancellationToken,
    ) -> Result<Self> {
        let conn = open(db)?;
        let tx = conn.unchecked_transaction().map_err(sql)?;
        let mut h = Sha256::new();
        bytes(
            &mut h,
            b"restricted-index-v1:default-index-threads:max-num-features=-1",
        );
        bytes(&mut h, super::vocabulary::verified_sha().as_bytes());
        bytes(&mut h, file_hash(exe, cancel)?.as_bytes());
        bytes(&mut h, features(&tx, names, cancel)?.as_bytes());
        tx.commit().map_err(sql)?;
        let key = format!("{:x}", h.finalize());
        let root = db.with_file_name("retrieval-index-v1");
        if !plain(&root, true)? {
            fs::create_dir(&root)?;
        }
        let manifest = root.join(format!("{key}.json"));
        if plain(&manifest, false)? && fs::metadata(&manifest)?.len() <= 1024 {
            if let Ok(entry) = serde_json::from_slice::<Entry>(&fs::read(&manifest)?) {
                let index = root.join(format!("{key}-{}.index", entry.generation));
                if plain(&index, false)?
                    && entry.bytes > 0
                    && fs::metadata(&index)?.len() == entry.bytes
                    && file_hash(&index, cancel)? == entry.sha256
                {
                    return Ok(Self {
                        manifest,
                        index,
                        generation: entry.generation,
                        hit: true,
                        temp: None,
                    });
                }
            }
        }
        check(cancel)?;
        let generation = Uuid::new_v4();
        let index = root.join(format!("{key}-{generation}.index"));
        let temp = root.join(format!("{key}-{generation}.pending"));
        fs::File::create_new(&temp)?;
        Ok(Self {
            manifest,
            index,
            generation,
            hit: false,
            temp: Some(temp),
        })
    }

    pub(super) fn input<'a>(&'a self, vocab: &'a Path) -> &'a Path {
        if self.hit {
            &self.index
        } else {
            vocab
        }
    }
    pub(super) fn output(&self) -> Option<&Path> {
        self.temp.as_deref()
    }
    pub(super) async fn commit(mut self, cancel: CancellationToken) -> Result<()> {
        let Some(temp) = self.temp.clone() else {
            return Ok(());
        };
        let generation = self.generation;
        let publish_cancel = cancel.clone();
        let entry = tokio::task::spawn_blocking(move || -> Result<Entry> {
            check(&cancel)?;
            let file = fs::OpenOptions::new().write(true).open(&temp)?;
            let size = file.metadata()?.len();
            if size == 0 {
                return Err(SplatError::Process(
                    "COLMAP returned an empty retrieval index".into(),
                ));
            }
            file.sync_all()?;
            drop(file);
            Ok(Entry {
                generation,
                bytes: size,
                sha256: file_hash(&temp, &cancel)?,
            })
        })
        .await
        .map_err(|e| SplatError::Process(e.to_string()))??;
        check(&publish_cancel)?;
        tokio::fs::rename(self.temp.as_ref().unwrap(), &self.index).await?;
        self.temp = None;
        // An unreferenced generation is never a cache hit.
        check(&publish_cancel)?;
        atomic_write_json(&self.manifest, &entry).await
    }
}
impl Drop for Cache {
    fn drop(&mut self) {
        if let Some(temp) = &self.temp {
            let _ = fs::remove_file(temp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::time::Instant;

    #[tokio::test]
    async fn sfm_speed_cache_binds_only_indexed_features_and_validates_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("database.db");
        let exe = dir.path().join("engine");
        fs::write(&exe, b"version A").unwrap();
        let c = Connection::open(&db).unwrap();
        c.execute_batch(
            "CREATE TABLE images(image_id INTEGER PRIMARY KEY,name TEXT);
          CREATE TABLE keypoints(image_id INTEGER PRIMARY KEY, data BLOB);
          CREATE TABLE descriptors(image_id INTEGER PRIMARY KEY, type INTEGER,data BLOB);
          CREATE TABLE matches(pair_id INTEGER PRIMARY KEY);
          INSERT INTO images VALUES (1,'a'),(2,'b');
          INSERT INTO keypoints VALUES (1,X'01'),(2,X'02');
          INSERT INTO descriptors VALUES (1,0,X'01'),(2,0,X'02');",
        )
        .unwrap();
        let token = CancellationToken::new();
        let prepare = || Cache::prepare(&db, &exe, &["a".into()], &token).unwrap();
        let cold = prepare();
        let cached = cold.index.clone();
        fs::write(cold.output().unwrap(), b"real index stand-in").unwrap();
        cold.commit(token.clone()).await.unwrap();
        c.execute_batch(
            "UPDATE descriptors SET data=X'03' WHERE image_id=2; INSERT INTO matches VALUES(123)",
        )
        .unwrap();
        assert!(prepare().output().is_none());
        c.execute_batch("UPDATE keypoints SET data=X'05' WHERE image_id=1")
            .unwrap();
        assert!(prepare().output().is_some());
        c.execute_batch("UPDATE keypoints SET data=X'01' WHERE image_id=1")
            .unwrap();
        fs::write(&cached, b"fake index stand-in").unwrap(); // equal file size
        let rebuilding = prepare();
        assert!(rebuilding.output().is_some());
        let unfinished = rebuilding.output().unwrap().to_owned();
        drop(rebuilding);
        assert!(!unfinished.exists());
        assert!(prepare().output().is_some());
        token.cancel();
        assert!(matches!(
            Cache::prepare(&db, &exe, &["a".into()], &token),
            Err(SplatError::Cancelled)
        ));
    }

    // Replay the two exact source/query shapes on the same indexed subset.
    // Never hand the source database to COLMAP, including on a cache hit.
    #[tokio::test]
    #[ignore = "requires the historical 349-frame project, real locked COLMAP and a fresh output directory"]
    async fn sfm_speed_native_349() {
        let env_path = |s| PathBuf::from(std::env::var_os(s).unwrap());
        let project = env_path("OOOSPLAT_SFM_349");
        let out = env_path("OOOSPLAT_SFM_OUT").join("retrieval-349");
        fs::create_dir(&out).unwrap();
        let original = project.join("work/colmap/database.db");
        for suffix in ["-wal", "-journal"] {
            let sidecar = original.with_file_name(format!("database.db{suffix}"));
            assert!(!sidecar.exists() || fs::metadata(sidecar).unwrap().len() == 0);
        }
        let cancel = CancellationToken::new();
        let sha = file_hash(&original, &cancel).unwrap();
        let db = out.join("database.db");
        fs::copy(&original, &db).unwrap();
        assert_eq!(file_hash(&db, &cancel).unwrap(), sha);
        let group = |n| {
            fs::read_to_string(project.join(format!("work/colmap/source-{n}-group-0.txt")))
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let (bank, loop_queries) = super::super::sequential_loop_query_names(&group(0));
        let cross_queries = group(1);
        assert_eq!((bank.len(), cross_queries.len()), (203, 146));
        let manager = crate::process::ProcessManager::new();
        let exe = env_path("OOOSPLAT_SFM_COLMAP");
        let mut reference = Vec::new();
        let mut runs = Vec::new();
        for cache in [false, true] {
            for (i, (queries, k, neighbor)) in
                [(&loop_queries, 50, true), (&cross_queries, 30, false)]
                    .into_iter()
                    .enumerate()
            {
                let log = out.join(format!("retriever-{cache}-{i}.log"));
                let start = Instant::now();
                let pairs = super::super::retrieve_restricted_pairs(
                    &exe,
                    &db,
                    &bank,
                    queries,
                    k,
                    neighbor,
                    cache,
                    log.clone(),
                    &manager,
                    None,
                )
                .await
                .unwrap();
                let seconds = start.elapsed().as_secs_f64();
                let pair_sha = format!("{:x}", Sha256::digest(serde_json::to_vec(&pairs).unwrap()));
                if cache {
                    assert_eq!(
                        &reference[i], &pair_sha,
                        "ordered directed candidates changed"
                    );
                    let logs = fs::read_to_string(log).unwrap();
                    assert!(logs.contains(if i == 0 {
                        "retrieval index build"
                    } else {
                        "retrieval index hit"
                    }));
                } else {
                    reference.push(pair_sha.clone());
                }
                runs.push(serde_json::json!({"cache":cache,"query":i,"seconds":seconds,"pairs":pairs.len(),"sha256":pair_sha}));
                atomic_write_json(&out.join("runs.json"), &runs)
                    .await
                    .unwrap();
            }
        }
        let sizes: Vec<_> = fs::read_dir(out.join("retrieval-index-v1"))
            .unwrap()
            .map(|e| e.unwrap())
            .filter(|e| e.path().extension().is_some_and(|s| s == "index"))
            .map(|e| e.metadata().unwrap().len())
            .collect();
        assert_eq!(sizes.len(), 1);
        atomic_write_json(
            &out.join("result.json"),
            &serde_json::json!({"runs":runs,"index_bytes":sizes[0],"original_db_sha256":sha}),
        )
        .await
        .unwrap();
        assert_eq!(file_hash(&original, &cancel).unwrap(), sha);
    }
}
