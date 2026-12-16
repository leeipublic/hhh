//! Failure injection only in the reader_routes test binary. The four
//! non-scene child routes are reserved for synthetic fault cases here.
use hhh_core::{import::ImportBatch, scope::Scope, store::Store};
use std::{
    fs,
    io::{self, Seek, Write},
    process::ExitCode,
    time::{Duration, Instant},
};

#[path = "../../../../fixtures/formats/mod.rs"]
mod fixture;

pub fn child() -> Option<ExitCode> {
    let mut args = std::env::args().skip(1);
    if args.next()?.as_str() != "--hhh-reader" {
        return None;
    }
    match args.next()?.as_str() {
        "psd" => std::thread::sleep(Duration::from_secs(20)),
        "xlsx" => println!(r#"{{"tscn":42}}"#),
        "pptx" => println!(r#"{{"pptx":4294967295}}"#),
        "kra" => io::stdout()
            .lock()
            .write_all(&vec![b' '; 8 * 1024 * 1024 + 1])
            .unwrap(),
        _ => return None,
    }
    Some(ExitCode::SUCCESS)
}

fn routes() {
    use hhh_core::registry::{ChildReader::*, ReaderRoute::*, reader_route, supported_formats};
    let expected = [
        ("docx", DirectDocx),
        ("hwpx", DirectHwpx),
        ("psd", Bounded(Psd)),
        ("kra", Bounded(Kra)),
        ("xlsx", Bounded(Xlsx)),
        ("pptx", Bounded(Pptx)),
        ("tscn", Bounded(Tscn)),
        ("ai", VersionOnly),
        ("clip", VersionOnly),
        ("dwg", VersionOnly),
        ("blend", VersionOnly),
        ("prproj", VersionOnly),
        ("rpp", VersionOnly),
    ];
    assert_eq!(supported_formats().len(), expected.len());
    for (name, route) in expected {
        assert_eq!(reader_route(name), Some(route), "{name}");
        let rule = supported_formats()
            .iter()
            .find(|r| r.extension == name)
            .unwrap();
        assert_eq!(rule.version_only, route == VersionOnly);
    }
    assert_eq!(reader_route("unknown"), None);
}

pub fn isolation() {
    routes();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("approved");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("history.sqlite");
    let id = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
    let batch =
        |name: &str| ImportBatch::one(&root, &db, super::KEY, &[], &id, &root.join(name)).unwrap();
    fs::write(root.join("blocked.psd"),b"8BPS\x00\x01\x00\x00\x00\x00\x00\x00\x00\x03\x00\x00\x00\x01\x00\x00\x00\x01\x00\x08\x00\x03").unwrap();
    let mut a = batch("blocked.psd");
    let mut b = batch("blocked.psd");
    assert!(a.step().unwrap());
    assert!(b.step().unwrap());
    std::thread::sleep(Duration::from_millis(200));
    let start = Instant::now();
    drop((a, b));
    assert!(start.elapsed() < Duration::from_secs(5));
    for (name, part, reason) in [
        ("wrong.xlsx", "xl/workbook.xml", "damaged"),
        ("range.pptx", "ppt/presentation.xml", "damaged"),
        ("large.kra", "maindoc.xml", "limited"),
        ("after.tscn", "", ""),
    ] {
        if part.is_empty() {
            fs::write(
                root.join(name),
                "[gd_scene format=3]\n[node name=\"Recovered\" type=\"Node\"]\n",
            )
            .unwrap();
        } else {
            let mut file = fixture::package(&["[Content_Types].xml", part]);
            file.rewind().unwrap();
            io::copy(&mut file, &mut fs::File::create(root.join(name)).unwrap()).unwrap();
        }
        let mut item = batch(name);
        let deadline = Instant::now() + Duration::from_secs(10);
        while item.step().unwrap() {
            assert!(Instant::now() < deadline, "reader slot unavailable");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(item.report.new_versions, 1, "{name}");
        let store = Store::open(&db, &root, super::KEY).unwrap();
        let rows = store.rows().unwrap();
        let row = rows.iter().find(|r| r["relative"] == name).unwrap();
        let obs = &row["record"]["observation"];
        if reason.is_empty() {
            assert_eq!(obs["metrics"]["nodes"], 1);
        } else {
            assert!(obs.get("metrics").is_none() && obs.get("changes").is_none());
            assert!(
                obs["limits"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v == reason),
                "{name}"
            );
        }
    }
}
