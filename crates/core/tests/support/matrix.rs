use super::*;
use sha2::{Digest, Sha256};

pub fn replay(dir: PathBuf) {
    let source = dir.canonicalize().unwrap();
    let approved = Scope::new(&source, &[]).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("live");
    let archive = base.join("archive");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&archive).unwrap();
    let db = base.join("history.sqlite");
    let mut tracker = Tracker::with_key(&root, &db, &[], KEY).unwrap();
    let store = Store::open(&db, &root, KEY).unwrap();
    let mut expected = Vec::new();
    for wave in 0..3 {
        for i in 0..3 {
            for rule in hhh_core::registry::supported_formats() {
                let ext = rule.extension;
                let file = format!("{i}{wave}.{ext}");
                let src = source.join(&file);
                let mut data = Vec::new();
                std::io::Read::read_to_end(&mut approved.open(&src).unwrap().file, &mut data)
                    .unwrap();
                fs::write(archive.join(&file), &data).unwrap();
                let name = format!("doc{i}.{ext}");
                let dest = root.join(&name);
                if wave == 2 {
                    let temp = root.join(format!("{name}.tmp"));
                    fs::write(&temp, &data).unwrap();
                    fs::rename(temp, dest).unwrap();
                } else {
                    fs::write(dest, &data).unwrap();
                }
                expected.push((
                    name,
                    file,
                    Sha256::digest(data)
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>(),
                ));
            }
        }
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(6) || tracker.pending() > 0 {
            assert!(start.elapsed() < Duration::from_secs(120));
            tracker.tick(Duration::from_millis(50)).unwrap();
        }
        let rows = tracker.rows().unwrap();
        let mut correct = 0;
        for (name, _, hash) in &expected[wave * 39..] {
            let series: Vec<_> = rows.iter().filter(|r| r["relative"] == *name).collect();
            if series.len() == wave + 1
                && series[wave]["record"]["observation"]["source"] == "local_snapshot"
                && (if wave == 0 {
                    series[wave]["previous"].is_null()
                } else {
                    series[wave]["previous"] == series[wave - 1]["id"]
                })
                && store
                    .head(name)
                    .unwrap()
                    .is_some_and(|h| h.hash == *hash && Some(h.id) == series[wave]["id"].as_i64())
            {
                correct += 1;
            }
        }
        println!(
            "wave {wave} verified live heads and parents {correct}/39, total {}",
            rows.len()
        );
        assert_eq!(correct, 39);
        assert_eq!(rows.len(), expected.len());
    }
    drop(tracker);
    let hist = base.join("archive.sqlite");
    let selected = Scope::new(&archive, &[]).unwrap().root_identity().unwrap();
    let mut batch = ImportBatch::open(&archive, &hist, KEY, &[], &selected).unwrap();
    while batch.step().unwrap() {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(batch.report.new_versions, 117);
    drop(batch);
    let imported = Store::open(&hist, &archive, KEY).unwrap();
    let matched = expected
        .iter()
        .filter(|(_, file, hash)| {
            imported
                .head(file)
                .unwrap()
                .is_some_and(|h| h.hash == *hash)
        })
        .count();
    println!("archive hashes {matched}/117");
    assert_eq!(matched, 117);
}
