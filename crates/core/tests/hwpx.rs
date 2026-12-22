use hhh_core::hwpx::read_hwpx;
use std::io::{Seek, Write};
use zip::{ZipWriter, write::SimpleFileOptions};
const INDEX: &str = r#"<opf:package xmlns:opf="http://www.idpf.org/2007/opf/"><opf:manifest>
<opf:item id="header" href="Contents/header.xml"/>
<opf:item id="s1" href="Contents/section1.xml"/>
<opf:item id="s0" href="Contents/section0.xml"/>
</opf:manifest><opf:spine><opf:itemref idref="header"/><opf:itemref idref="s0"/><opf:itemref idref="s1"/></opf:spine></opf:package>"#;
fn doc(index: &str, content: &str) -> std::fs::File {
    let mut zip = ZipWriter::new(tempfile::tempfile().unwrap());
    let mut add = |name: &str, value: &str| {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(value.as_bytes()).unwrap();
    };
    let sec = |body: &str| {
        format!(
            r#"<hs:sec xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section" xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph"><hp:p><hp:run>{body}</hp:run></hp:p></hs:sec>"#
        )
    };
    add("Contents/content.hpf", index);
    add("Contents/header.xml", "<header/>");
    add("Contents/section1.xml", &sec("<hp:t>끝</hp:t>"));
    add("Contents/section0.xml", &sec(content));
    zip.finish().unwrap()
}
#[test]
fn structured_11_spine_body_only() {
    let mut file = doc(
        INDEX,
        "<hp:t>가&amp;나<hp:tab/><hp:lineBreak/>다</hp:t><hp:ctrl><hp:footNote><hp:p><hp:run><hp:t>PRIVATE</hp:t></hp:run></hp:p></hp:footNote></hp:ctrl><hp:tbl><hp:tr><hp:tc><hp:subList><hp:p><hp:run><hp:t>표</hp:t></hp:run></hp:p></hp:subList></hp:tc></hp:tr></hp:tbl>",
    );
    let position = file.stream_position().unwrap();
    let parts = read_hwpx(&file).unwrap();
    assert_eq!(file.stream_position().unwrap(), position);
    assert_eq!(
        parts,
        vec![
            ("s0".to_owned(), "가&나\t\n다표".to_owned()),
            ("s1".to_owned(), "끝".to_owned())
        ]
    );
}
#[test]
fn structured_11_ambiguous_sections_never_form_a_total() {
    for index in [
        INDEX.replace("idref=\"s1\"", "idref=\"s0\""),
        INDEX.replace("section1.xml", "../x.xml"),
        INDEX.replace("s0", "s1"),
        INDEX.replace("idref=\"s0\"", "idref=\"absent\""),
    ] {
        assert!(read_hwpx(&doc(&index, "<hp:t>PRIVATE</hp:t>")).is_err());
    }
    for content in [
        "<hp:ctrl><hp:deleteBegin/></hp:ctrl><hp:t>candidate</hp:t><hp:ctrl><hp:deleteEnd/></hp:ctrl>",
        "<hp:insertBegin/><hp:t>가</hp:t>",
        "<hp:t>&outside;</hp:t>",
        "<hp:deleteEnd/>",
        "<hp:t>unclosed",
        "<hp:t><hp:unknown/></hp:t>",
    ] {
        assert!(read_hwpx(&doc(INDEX, content)).is_err());
    }
}

#[test]
fn structured_11_field_results_count_once_while_codes_notes_and_boxes_do_not() {
    let data = r#"
        <hp:ctrl><hp:fieldBegin><hp:t>PRIVATE COMMAND</hp:t></hp:fieldBegin></hp:ctrl>
        <hp:t>값</hp:t><hp:ctrl><hp:fieldEnd/></hp:ctrl>
        <hp:ctrl><hp:header><hp:subList><hp:p><hp:run><hp:t>PRIVATE</hp:t></hp:run></hp:p></hp:subList></hp:header></hp:ctrl>
        <hp:rect><hp:drawText><hp:subList><hp:p><hp:run><hp:t>PRIVATE</hp:t></hp:run></hp:p></hp:subList></hp:drawText></hp:rect>
        <hp:t><hp:markpenBegin/>글<hp:markpenEnd/><hp:nbSpace/><hp:fwSpace/>&#x1f600;<![CDATA[!]]></hp:t>
    "#;
    let first = read_hwpx(&doc(INDEX, data)).unwrap();
    assert_eq!(first[0].1, "값글\u{a0}\u{3000}😀!");
    let second = read_hwpx(&doc(INDEX, &format!("{data}<hp:t>가</hp:t>"))).unwrap();
    assert_eq!(second[0].1, format!("{}가", first[0].1));
    assert_eq!(first[1], second[1]);
}

#[test]
fn structured_11_no_partial_totals_for_hanging_references_or_track_changes() {
    for index in [
        INDEX.replace("section0.xml", "section1.xml"),
        INDEX.replace("<opf:itemref idref=\"s0\"/>", ""),
        INDEX.replace(
            "Contents/section0.xml",
            "https://example.invalid/section0.xml",
        ),
        INDEX.replace(
            "<opf:package",
            r#"<!DOCTYPE package SYSTEM "file:///private"><opf:package"#,
        ),
    ] {
        let mut f = doc(&index, "<hp:t>가</hp:t>");
        let before = f.stream_position().unwrap();
        assert!(read_hwpx(&f).is_err());
        assert_eq!(f.stream_position().unwrap(), before);
    }
    for body in [
        "<hp:t>가<hp:deleteBegin/>나<hp:deleteEnd/></hp:t>",
        "<hp:t><hp:insertBegin/>추가<hp:insertEnd/></hp:t>",
        "<hp:t xmlns:hp=\"urn:other\">OTHER</hp:t>",
        "<hp:t><hp:tab>text</hp:tab></hp:t>",
    ] {
        assert!(read_hwpx(&doc(INDEX, body)).is_err())
    }
}
#[test]
fn structured_11_one_body_edit_then_a_split_keeps_the_total_unknown() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("approved");
    std::fs::create_dir(&root).unwrap();
    let path = root.join("a.hwpx");
    let db = tmp.path().join("log.sqlite");
    let mut tracker = hhh_core::watch::Tracker::with_key(&root, &db, &[], [8; 32]).unwrap();
    for (index, (order, body)) in [
        (INDEX.to_string(), "비공개"),
        (INDEX.to_string(), "비공개!"),
        (INDEX.replace("s0", "new"), "비공개!!"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut file = doc(&order, &format!("<hp:t>{body}</hp:t>"));
        file.rewind().unwrap();
        std::io::copy(&mut file, &mut std::fs::File::create(&path).unwrap()).unwrap();
        tracker.reconcile().unwrap();
        let rows = tracker.rows().unwrap();
        let obs = &rows.iter().find(|r| r["id"] == index + 1).unwrap()["record"]["observation"];
        assert!(!obs.to_string().contains("비공개"));
        match index {
            0 => assert_eq!(obs["metrics"]["characters"], 4),
            1 => assert_eq!(
                obs["changes"],
                serde_json::json!({"characters_added":1,"characters_removed":0})
            ),
            _ => assert!(obs.get("changes").is_none()),
        }
    }
}

#[path = "support/paragraphs.rs"]
mod paragraphs;

#[test]
fn paragraph_comparison_is_scoped_to_the_verified_spine() {
    use paragraphs::{align_paragraphs, scan};
    let read = |body: &str| {
        let parts = read_hwpx(&doc(INDEX, body)).unwrap();
        assert_eq!(parts[0].0, "s0");
        let xml = format!(
            r#"<hs:sec xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section" xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph"><hp:p><hp:run>{body}</hp:run></hp:p></hs:sec>"#
        );
        scan(&xml, &parts[0].1, &[2; 32], parts[0].0.as_bytes()).unwrap()
    };
    let a = read(
        "<hp:t>가</hp:t></hp:run></hp:p><hp:p><hp:run><hp:t>빛</hp:t></hp:run></hp:p><hp:p><hp:run><hp:t>끝</hp:t>",
    );
    let b = read(
        "<hp:t>ᄀ</hp:t><hp:t>ᅡ</hp:t></hp:run></hp:p><hp:p><hp:run><hp:t>빛</hp:t></hp:run></hp:p><hp:p><hp:run><hp:t>끝</hp:t>",
    );
    assert_eq!(align_paragraphs(&a, &b), Some((0, 0)));
    let c = read(
        "<hp:t>가</hp:t></hp:run></hp:p><hp:p><hp:run><hp:t>별</hp:t></hp:run></hp:p><hp:p><hp:run><hp:t>끝</hp:t>",
    );
    assert_eq!(align_paragraphs(&a, &c), Some((1, 0)));
    let d = read(
        "<hp:t>빛</hp:t></hp:run></hp:p><hp:p><hp:run><hp:t>가</hp:t></hp:run></hp:p><hp:p><hp:run><hp:t>끝</hp:t>",
    );
    assert_eq!(align_paragraphs(&a, &d), Some((0, 1)));

    let table = |x: &str, y: &str| {
        let cell = |body: &str| {
            format!(
                "<hp:tc><hp:subList><hp:p><hp:run><hp:t>{body}</hp:t></hp:run></hp:p></hp:subList></hp:tc>"
            )
        };
        read(&format!(
            "<hp:tbl><hp:tr>{}{}</hp:tr></hp:tbl>",
            cell(x),
            cell(y)
        ))
    };
    let t = table("가", "끝");
    assert_eq!(align_paragraphs(&t, &table("가", "끝")), Some((0, 0)));
    assert_eq!(align_paragraphs(&t, &table("끝", "가")), None);
}

#[test]
fn section_order_and_grapheme_edits_are_independent() {
    use std::io::Read;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("work");
    std::fs::create_dir(&root).unwrap();
    let db = tmp.path().join("history");
    let mut t = hhh_core::watch::Tracker::with_key(&root, &db, &[], [9; 32]).unwrap();
    let reverse = INDEX.replace(
        "<opf:itemref idref=\"s0\"/><opf:itemref idref=\"s1\"/>",
        "<opf:itemref idref=\"s1\"/><opf:itemref idref=\"s0\"/>",
    );
    assert_ne!(reverse, INDEX);
    for (index, body) in [(INDEX, "앞|가👨‍👩‍👧|뒤|이동"), (&reverse, "이동|앞|가날|뒤")]
    {
        let content = format!(
            "<hp:t>{}</hp:t>",
            body.replace('|', "</hp:t></hp:run></hp:p><hp:p><hp:run><hp:t>")
        );
        let mut file = doc(index, &content);
        file.rewind().unwrap();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        std::fs::write(root.join("page.hwpx"), &bytes).unwrap();
        t.reconcile().unwrap();
    }
    let rows = t.rows().unwrap();
    assert_eq!(rows.len(), 2);
    let f = &rows[1]["detail_v2"]["facts"];
    assert_eq!(f["paragraph_moves"], 1, "{f}");
    assert_eq!(f["edit_characters_added"], 1, "{f}");
    assert_eq!(f["edit_characters_removed"], 1, "{f}");
}
