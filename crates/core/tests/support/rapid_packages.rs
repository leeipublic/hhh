//! Independent, opt-in replay. Send only aggregate counts to the log.
use super::*;
use sha2::{Digest, Sha256};
use std::io::Read;

pub(super) fn replay(source: PathBuf) {
    let scope = Scope::new(&source.canonicalize().unwrap(), &[]).unwrap();
    let mut waves = Vec::new();
    for wave in 0..3 {
        let mut files = Vec::new();
        for ext in ["docx", "hwpx", "xlsx", "pptx", "kra"] {
            let mut bytes = Vec::new();
            let path = scope.root().join(format!("0{wave}.{ext}"));
            scope
                .open(&path)
                .unwrap()
                .file
                .take(8 * 1024 * 1024)
                .read_to_end(&mut bytes)
                .unwrap();
            assert!(bytes.len() < 8 * 1024 * 1024);
            let hash = Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            files.push((format!("live.{ext}"), bytes, hash));
        }
        waves.push(files);
    }

    for ms in [500, 1000] {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("watch");
        fs::create_dir(&root).unwrap();
        let db = base.join("history");
        let mut tracker = Tracker::with_key(&root, &db, &[], KEY).unwrap();
        let store = Store::open(&db, &root, KEY).unwrap();
        let mut hits = [0; 3];
        let mut previous = [None; 5];
        for (wave, files) in waves.iter().enumerate() {
            let start = Instant::now();
            for (name, bytes, _) in files {
                fs::write(root.join(name), bytes).unwrap();
            }
            let span = Duration::from_millis(if wave < 2 { ms } else { 2500 });
            while start.elapsed() < span {
                tracker.tick(Duration::from_millis(5)).unwrap();
            }
            let rows = tracker.rows().unwrap();
            for (i, (name, _, hash)) in files.iter().enumerate() {
                let Some(head) = store.head(name).unwrap().filter(|head| head.hash == *hash) else {
                    continue;
                };
                let row = rows.iter().find(|row| row["id"] == head.id).unwrap();
                assert_eq!(row["previous"].as_i64(), previous[i]);
                assert_eq!(row["record"]["observation"]["source"], "local_snapshot");
                previous[i] = Some(head.id);
                hits[wave] += 1;
            }
            assert_eq!(rows.len(), hits.iter().sum::<usize>());
        }
        eprintln!(
            "package interval={ms} matched={hits:?} total={}/15",
            hits.iter().sum::<usize>()
        );
        assert_eq!(hits[2], 5);
        if ms == 1000 {
            assert_eq!(hits, [5; 3]);
        }
    }
}
