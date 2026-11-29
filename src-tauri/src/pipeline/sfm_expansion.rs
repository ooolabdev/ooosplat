//! Evidence for a *completed* first collection matcher. A final registration
//! count, or the mere presence of a pair-list file, is never sufficient.
use super::{InputCheckpoint, Quality};
use crate::{
    engines::colmap::sfm_identity as id,
    error::{Result, SplatError},
    project::manager::atomic_write_json,
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs,
    io::{BufRead, BufReader, ErrorKind},
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

const COVERAGE: &str = "initial-match-coverage-v1.json";
const FIRST: &str = "input-pairs.txt";
pub(super) type Pair = (String, String);

#[derive(Serialize, Deserialize, PartialEq)]
pub(super) struct Coverage {
    scope: String,
    graph: String,
    attempted: String,
}

pub(super) struct Graph {
    context: [u8; 32],
    edges: BTreeMap<i64, [u8; 32]>,
}
impl Graph {
    fn identity(&self) -> String {
        let mut h = Sha256::new();
        h.update(self.context);
        for (key, value) in &self.edges {
            h.update(key.to_le_bytes());
            h.update(value);
        }
        format!("{:x}", h.finalize())
    }
    pub(super) fn delta(&self, newer: &Self) -> Change {
        if self.context != newer.context {
            return Change::Unknown;
        }
        let mut keys = BTreeSet::new();
        for key in self.edges.keys().chain(newer.edges.keys()) {
            if self.edges.get(key) != newer.edges.get(key) {
                keys.insert(*key);
            }
        }
        Change::Verified(keys)
    }
}

pub(super) enum Change {
    Unknown,
    Verified(BTreeSet<i64>),
}
impl Change {
    pub(super) fn needs_mapper(&self) -> bool {
        !matches!(self,Self::Verified(pairs) if pairs.is_empty())
    }
}
pub(super) enum Plan {
    Legacy,
    Covered,
    Match(Vec<Pair>, Graph),
}

fn graph_tx(tx: &Connection, cancel: &CancellationToken) -> Result<Graph> {
    id::check(cancel)?;
    let mut context = Sha256::new();
    for table in [
        "images",
        "cameras",
        "frames",
        "frame_data",
        "rigs",
        "rig_sensors",
        "pose_priors",
        "keypoints",
        "descriptors",
    ] {
        id::bytes(&mut context, table.as_bytes());
        let has: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name=?1 AND type='table')",
                [table],
                |r| r.get(0),
            )
            .map_err(id::sql)?;
        context.update([u8::from(has)]);
        if !has {
            continue;
        }
        let cols = tx
            .prepare(&format!("SELECT * FROM {table} LIMIT 0"))
            .map_err(id::sql)?
            .column_count();
        let order = if matches!(table, "keypoints" | "descriptors") {
            "image_id".to_owned()
        } else {
            (1..=cols)
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join(",")
        };
        let mut st = tx
            .prepare(&format!("SELECT * FROM {table} ORDER BY {order}"))
            .map_err(id::sql)?;
        let mut rows = st.query([]).map_err(id::sql)?;
        while let Some(row) = rows.next().map_err(id::sql)? {
            id::check(cancel)?;
            id::row_hash(&mut context, row).map_err(id::sql)?;
        }
    }
    let mut edges = BTreeMap::new();
    let mut st = tx
        .prepare("SELECT * FROM two_view_geometries ORDER BY pair_id")
        .map_err(id::sql)?;
    let mut rows = st.query([]).map_err(id::sql)?;
    while let Some(row) = rows.next().map_err(id::sql)? {
        id::check(cancel)?;
        match row.get::<_, i64>("rows").map_err(id::sql)? {
            0 => continue,
            n if n < 0 => {
                return Err(SplatError::Process(
                    "Invalid COLMAP verified correspondence count".into(),
                ))
            }
            _ => {}
        }
        let mut h = Sha256::new();
        id::row_hash(&mut h, row).map_err(id::sql)?;
        edges.insert(row.get("pair_id").map_err(id::sql)?, h.finalize().into());
    }
    Ok(Graph {
        context: context.finalize().into(),
        edges,
    })
}

pub(super) async fn graph(db: PathBuf, cancel: CancellationToken) -> Result<Graph> {
    tokio::task::spawn_blocking(move || {
        let db = id::open(&db)?;
        let tx = db.unchecked_transaction().map_err(id::sql)?;
        graph_tx(&tx, &cancel)
    })
    .await
    .map_err(|e| SplatError::Process(e.to_string()))?
}

// Source order, grouping, loop settings, GPU/matcher and all indexed feature
// bytes form part of coverage. Checking never opens SQLite for writing.
fn configuration(c: &InputCheckpoint, quality: Quality, gpu: Option<u32>) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&(
        "collection-matcher-v1",
        crate::engines::colmap::retrieval_vocabulary_sha256(),
        &c.request,
        quality,
        gpu,
        quality.loop_detection_enabled(true),
        c.camera_grouping_policy_version,
        // Changing the seed/fixed cameras or explicitly taking the full
        // reconstruction fallback must never reuse a no-op decision.
        c.execution_plan.as_ref().map(|p| {
            (
                p.version,
                &p.reconstruction,
                p.matching,
                p.fallback.reconstruction_fallbacks_used,
            )
        }),
        c.sources
            .iter()
            .map(|s| (&s.id, &s.identity, s.video.is_some(), &s.names))
            .collect::<Vec<_>>(),
    ))?)
}

struct Inputs {
    db: PathBuf,
    exe: PathBuf,
    names: Vec<String>,
    config: Vec<u8>,
}
impl Inputs {
    fn new(
        db: &Path,
        exe: &Path,
        c: &InputCheckpoint,
        q: Quality,
        gpu: Option<u32>,
    ) -> Result<Self> {
        Ok(Self {
            db: db.to_owned(),
            exe: exe.to_owned(),
            config: configuration(c, q, gpu)?,
            names: c
                .sources
                .iter()
                .flat_map(|s| s.names.iter().cloned())
                .collect(),
        })
    }
    fn snapshot(&self, cancel: &CancellationToken) -> Result<(Coverage, Graph)> {
        let db = id::open(&self.db)?;
        let tx = db.unchecked_transaction().map_err(id::sql)?;
        let mut scope = Sha256::new();
        id::bytes(&mut scope, &self.config);
        id::bytes(&mut scope, id::file_hash(&self.exe, cancel)?.as_bytes());
        // A partially restored match database is not evidence of a completed
        // first pass. Raw matches matter here, but never constitute Mapper delta.
        {
            let mut stmt = tx
                .prepare("SELECT * FROM matches ORDER BY pair_id")
                .map_err(id::sql)?;
            let mut rows = stmt.query([]).map_err(id::sql)?;
            while let Some(row) = rows.next().map_err(id::sql)? {
                id::check(cancel)?;
                id::row_hash(&mut scope, row).map_err(id::sql)?;
            }
        }
        let graph = graph_tx(&tx, cancel)?;
        tx.commit().map_err(id::sql)?;
        let attempted = id::file_hash(&self.db.with_file_name(FIRST), cancel)?;
        Ok((
            Coverage {
                scope: format!("{:x}", scope.finalize()),
                graph: graph.identity(),
                attempted,
            },
            graph,
        ))
    }
}

pub(super) async fn record(
    db: &Path,
    exe: &Path,
    c: &InputCheckpoint,
    q: Quality,
    gpu: Option<u32>,
    cancel: CancellationToken,
) -> Result<()> {
    let inputs = Inputs::new(db, exe, c, q, gpu)?;
    let evidence =
        tokio::task::spawn_blocking(move || inputs.snapshot(&cancel).map(|(proof, _)| proof))
            .await
            .map_err(|e| SplatError::Process(e.to_string()))??;
    atomic_write_json(&db.with_file_name(COVERAGE), &evidence).await
}

pub(super) async fn verified(
    db: &Path,
    exe: &Path,
    c: &InputCheckpoint,
    q: Quality,
    gpu: Option<u32>,
    cancel: CancellationToken,
) -> Result<Option<Graph>> {
    let inputs = Inputs::new(db, exe, c, q, gpu)?;
    tokio::task::spawn_blocking(move || {
        // Old/missing proof or interrupted input list: use the pre-experiment route.
        let path = inputs.db.with_file_name(COVERAGE);
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if !meta.is_file() || meta.len() > 2048 {
            return Ok(None);
        }
        let Ok(saved) = serde_json::from_slice::<Coverage>(&fs::read(path)?) else {
            return Ok(None);
        };
        if !inputs.db.with_file_name(FIRST).try_exists()?
            || inputs
                .names
                .iter()
                .any(|n| n.chars().any(char::is_whitespace))
        {
            return Ok(None);
        }
        let (live, graph) = inputs.snapshot(&cancel)?;
        Ok((saved == live).then_some(graph))
    })
    .await
    .map_err(|e| SplatError::Process(e.to_string()))?
}

fn canonical(a: &str, b: &str) -> Pair {
    if a < b {
        (a.to_owned(), b.to_owned())
    } else {
        (b.to_owned(), a.to_owned())
    }
}

/// Mirror COLMAP's native short circuit exactly. A raw match without a
/// two-view record (or the reverse) must still go through verification.
pub(super) fn without_stored(
    db: &Path,
    pairs: Vec<Pair>,
    cancel: &CancellationToken,
) -> Result<Vec<Pair>> {
    if pairs.is_empty() {
        return Ok(pairs);
    }
    let conn = id::open(db)?;
    let tx = conn.unchecked_transaction().map_err(id::sql)?;
    let mut ids = tx
        .prepare("SELECT name,image_id FROM images")
        .map_err(id::sql)?;
    let ids = ids
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .map_err(id::sql)?
        .collect::<rusqlite::Result<std::collections::HashMap<_, _>>>()
        .map_err(id::sql)?;
    const BASE: i64 = 2_147_483_647;
    let image = |name: &str| {
        ids.get(name)
            .copied()
            .filter(|v| (0..BASE).contains(v))
            .ok_or_else(|| SplatError::Process("COLMAP retrieved an unknown image ID".into()))
    };
    let mut exists=tx.prepare("SELECT EXISTS(SELECT 1 FROM matches WHERE pair_id=?1) AND EXISTS(SELECT 1 FROM two_view_geometries WHERE pair_id=?1)").map_err(id::sql)?;
    let mut remaining = Vec::new();
    for pair in pairs {
        id::check(cancel)?;
        let (a, b) = (image(&pair.0)?, image(&pair.1)?);
        let done: bool = exists
            .query_row([a.min(b) * BASE + a.max(b)], |r| r.get(0))
            .map_err(id::sql)?;
        if !done {
            remaining.push(pair)
        }
    }
    Ok(remaining)
}

/// Memory proportional to the new retrieval, not to all exhaustive input pairs.
/// Subtract failed as well as successful attempts. Preserve COLMAP's original
/// direction/order for the first occurrence of every unseen candidate.
pub(super) fn unattempted(
    first: &Path,
    candidates: Vec<Pair>,
    cancel: &CancellationToken,
) -> Result<Vec<Pair>> {
    let mut remaining: HashSet<_> = candidates.iter().map(|(a, b)| canonical(a, b)).collect();
    for line in BufReader::new(fs::File::open(first)?).lines() {
        id::check(cancel)?;
        let line = line?;
        let Some((a, b)) = line.split_once(' ') else {
            return Err(SplatError::Process(
                "Malformed completed COLMAP pair list".into(),
            ));
        };
        remaining.remove(&canonical(a, b));
        if remaining.is_empty() {
            break;
        }
    }
    Ok(candidates
        .into_iter()
        .filter(|(a, b)| remaining.remove(&canonical(a, b)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sfm_speed_new_rank31_bridge_pair_survives_and_failed_or_reversed_attempts_do_not() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join(FIRST);
        fs::write(
            &first,
            (0..30).map(|n| format!("old{n} new\n")).collect::<String>(),
        )
        .unwrap();
        let mut second: Vec<_> = (0..31)
            .map(|n| ("new".to_owned(), format!("old{n}")))
            .collect();
        second.push(("old30".into(), "new".into()));
        assert_eq!(
            unattempted(&first, second, &CancellationToken::new()).unwrap(),
            vec![("new".into(), "old30".into())]
        );
    }

    #[tokio::test]
    async fn sfm_speed_verified_content_not_count_controls_rerun_and_errors_propagate() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("database.db");
        let conn = Connection::open(&db).unwrap();
        let token = CancellationToken::new();
        conn.execute_batch("CREATE TABLE images(image_id INTEGER PRIMARY KEY,name TEXT);
            CREATE TABLE cameras(camera_id INTEGER PRIMARY KEY,params BLOB);
            CREATE TABLE two_view_geometries(pair_id INTEGER PRIMARY KEY,rows INTEGER,data BLOB,config INTEGER,F BLOB);
            CREATE TABLE matches(pair_id INTEGER PRIMARY KEY,data BLOB);
            INSERT INTO cameras VALUES(1,X'42'); INSERT INTO two_view_geometries VALUES(101,1,X'01',2,NULL);").unwrap();
        let before = graph(db.clone(), token.clone()).await.unwrap();
        conn.execute_batch("INSERT INTO matches VALUES(17,X'AB'); INSERT INTO two_view_geometries VALUES(17,0,NULL,0,NULL);").unwrap();
        assert!(!before
            .delta(&graph(db.clone(), token.clone()).await.unwrap())
            .needs_mapper());
        for sql in [
            "UPDATE two_view_geometries SET data=X'02' WHERE pair_id=101",
            "UPDATE two_view_geometries SET config=3 WHERE pair_id=101",
            "UPDATE two_view_geometries SET F=X'05' WHERE pair_id=101",
            "DELETE FROM two_view_geometries WHERE pair_id=101",
            "UPDATE two_view_geometries SET rows=20,data=X'AB' WHERE pair_id=17",
            "UPDATE cameras SET params=X'43' WHERE camera_id=1",
        ] {
            let prev = graph(db.clone(), token.clone()).await.unwrap();
            conn.execute_batch(sql).unwrap();
            assert!(
                prev.delta(&graph(db.clone(), token.clone()).await.unwrap())
                    .needs_mapper(),
                "{sql}"
            );
        }
        conn.execute_batch("DROP TABLE two_view_geometries")
            .unwrap();
        assert!(graph(db, token).await.is_err());
    }

    #[test]
    fn sfm_speed_half_verified_pair_is_still_submitted() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("database.db");
        let conn = Connection::open(&p).unwrap();
        conn.execute_batch(
            "CREATE TABLE images(name TEXT,image_id INTEGER);
            INSERT INTO images VALUES('a',1),('b',2),('c',3),('d',4);
            CREATE TABLE matches(pair_id INTEGER PRIMARY KEY);
            INSERT INTO matches VALUES(2147483649),(2147483650);
            CREATE TABLE two_view_geometries(pair_id INTEGER PRIMARY KEY);
            INSERT INTO two_view_geometries VALUES(2147483649),(2147483651);",
        )
        .unwrap();
        let pairs = vec![
            ("b".into(), "a".into()),
            ("a".into(), "c".into()),
            ("d".into(), "a".into()),
        ];
        assert_eq!(
            without_stored(&p, pairs.clone(), &CancellationToken::new()).unwrap(),
            pairs[1..]
        );
    }
}
