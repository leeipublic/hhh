use hhh_core::{pptx::read_pptx, xlsx::read_xlsx};
use std::{
    fs::File,
    io::{Seek, Write},
};
use zip::{ZipWriter, write::SimpleFileOptions};

const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PKG: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const EXCEL: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const POWERPOINT: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
const MIME: &str = "application/vnd.openxmlformats-officedocument.";
type Parts = Vec<(&'static str, String)>;

fn package(
    folder: &str,
    main: &'static str,
    kind: &str,
    manifest: &str,
    rels: &'static str,
    links: &str,
    children: &[(&'static str, &str, String)],
) -> Parts {
    let mut types = format!(
        r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/{main}" ContentType="{MIME}{folder}.{kind}.main+xml"/>"#
    );
    let mut out = vec![
        (
            "_rels/.rels",
            format!(
                r#"<Relationships xmlns="{PKG}"><Relationship Id="id1" Type="{REL}/officeDocument" Target="{main}"/></Relationships>"#
            ),
        ),
        (main, manifest.to_owned()),
        (
            rels,
            format!(r#"<Relationships xmlns="{PKG}">{links}</Relationships>"#),
        ),
    ];
    for (name, role, data) in children {
        types.push_str(&format!(
            r#"<Override PartName="/{name}" ContentType="{MIME}{folder}.{role}+xml"/>"#
        ));
        out.push((*name, data.clone()));
    }
    types.push_str("</Types>");
    out.push(("[Content_Types].xml", types));
    out
}

fn excel(value: u32) -> Parts {
    package(
        "spreadsheetml",
        "xl/workbook.xml",
        "sheet",
        &format!(
            r#"<workbook xmlns="{EXCEL}" xmlns:link="{REL}"><sheets>
    <sheet sheetId="1" link:id="idA" name="Private"/>
    <sheet sheetId="2" link:id="idB" name="Hidden" state="veryHidden"/>
    <sheet sheetId="3" link:id="idC" name="Chart"/>
    </sheets></workbook>"#
        ),
        "xl/_rels/workbook.xml.rels",
        &format!(
            r#"<Relationship Id="idC" Type="{REL}/chartsheet" Target="chartsheets/c.xml"/>
    <Relationship Id="idB" Type="{REL}/worksheet" Target="/xl/worksheets/second.xml"/>
    <Relationship Id="idA" Type="{REL}/worksheet" Target="worksheets/first.xml"/>"#
        ),
        &[
            (
                "xl/worksheets/first.xml",
                "worksheet",
                format!(
                    r#"<worksheet xmlns="{EXCEL}"><sheetData><row r="1"><c r="A1"><v>{value}</v></c></row></sheetData></worksheet>"#
                ),
            ),
            (
                "xl/worksheets/second.xml",
                "worksheet",
                format!(r#"<worksheet xmlns="{EXCEL}"><sheetData/></worksheet>"#),
            ),
            (
                "xl/chartsheets/c.xml",
                "chartsheet",
                format!(r#"<chartsheet xmlns="{EXCEL}"/>"#),
            ),
        ],
    )
}
fn slides(reverse: bool) -> Parts {
    let mut listed = [
        r#"<p:sldId id="256" r:id="slide1"/>"#,
        r#"<p:sldId id="257" r:id="slide2"/>"#,
    ];
    if reverse {
        listed.reverse()
    }
    package(
        "presentationml",
        "ppt/presentation.xml",
        "presentation",
        &format!(
            r#"<p:presentation xmlns:p="{POWERPOINT}" xmlns:r="{REL}"><p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="master"/></p:sldMasterIdLst><p:sldIdLst>{}</p:sldIdLst></p:presentation>"#,
            listed.join("")
        ),
        "ppt/_rels/presentation.xml.rels",
        &format!(
            r#"<Relationship Id="master" Type="{REL}/slideMaster" Target="slideMasters/master.xml"/>
        <Relationship Id="slide2" Type="{REL}/slide" Target="slides/b.xml"/>
        <Relationship Id="slide1" Type="{REL}/slide" Target="slides/a.xml"/>"#
        ),
        &[
            (
                "ppt/slideMasters/master.xml",
                "slideMaster",
                format!(r#"<p:sldMaster xmlns:p="{POWERPOINT}"/>"#),
            ),
            (
                "ppt/slides/a.xml",
                "slide",
                format!(r#"<p:sld xmlns:p="{POWERPOINT}" show="0"><p:cSld/></p:sld>"#),
            ),
            (
                "ppt/slides/b.xml",
                "slide",
                format!(r#"<p:sld xmlns:p="{POWERPOINT}"><p:cSld/></p:sld>"#),
            ),
            (
                "ppt/notesSlides/n.xml",
                "notesSlide",
                format!(r#"<p:notes xmlns:p="{POWERPOINT}"/>"#),
            ),
        ],
    )
}

fn count(parts: Parts, read: fn(&File) -> Result<u32, &'static str>) -> Result<u32, &'static str> {
    let mut zip = ZipWriter::new(tempfile::tempfile().unwrap());
    for (path, body) in parts {
        zip.start_file(path, SimpleFileOptions::default()).unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    let mut file = zip.finish().unwrap();
    let start = file.stream_position().unwrap();
    let result = read(&file);
    assert_eq!(start, file.stream_position().unwrap());
    result
}
fn edit(parts: &mut Parts, path: &str, from: &str, to: &str) {
    let xml = &mut parts.iter_mut().find(|(p, _)| *p == path).unwrap().1;
    assert!(xml.contains(from));
    *xml = xml.replace(from, to);
}

#[test]
fn structured_11_excel_cells_do_not_change_sheet_count() {
    let original = count(excel(1), read_xlsx).unwrap();
    assert_eq!(original, 2);
    assert_eq!(count(excel(99), read_xlsx).map(|n| n - original), Ok(0));
    let mut fewer = excel(7);
    edit(
        &mut fewer,
        "xl/workbook.xml",
        r#"<sheet sheetId="2" link:id="idB" name="Hidden" state="veryHidden"/>"#,
        "",
    );
    edit(
        &mut fewer,
        "xl/_rels/workbook.xml.rels",
        &format!(
            r#"<Relationship Id="idB" Type="{REL}/worksheet" Target="/xl/worksheets/second.xml"/>"#
        ),
        "",
    );
    assert_eq!(count(fewer, read_xlsx), Ok(1));
}

#[test]
fn structured_11_powerpoint_counts_only_listed_slides_including_hidden() {
    assert_eq!(count(slides(false), read_pptx), Ok(2));
    assert_eq!(count(slides(true), read_pptx), Ok(2));
    let mut fewer = slides(true);
    edit(
        &mut fewer,
        "ppt/presentation.xml",
        r#"<p:sldId id="256" r:id="slide1"/>"#,
        "",
    );
    edit(
        &mut fewer,
        "ppt/_rels/presentation.xml.rels",
        &format!(r#"<Relationship Id="slide1" Type="{REL}/slide" Target="slides/a.xml"/>"#),
        "",
    );
    assert_eq!(count(fewer, read_pptx), Ok(1));
}

#[test]
fn structured_11_damaged_ambiguous_and_external_references_are_unknown() {
    for (path, from, to) in [
        (
            "ppt/presentation.xml",
            r#"r:id="slide1""#,
            r#"r:id="slide2""#,
        ),
        ("ppt/presentation.xml", r#"id="257""#, r#"id="256""#),
        (
            "ppt/presentation.xml",
            r#"r:id="slide2""#,
            r#"r:id="master""#,
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            "slides/b.xml",
            "slides/a.xml",
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            "slides/b.xml",
            "slides/missing.xml",
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            "slides/b.xml",
            "../slides/a.xml",
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            "slides/b.xml",
            r#"slides/b.xml" TargetMode="External"#,
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            "slides/b.xml",
            "https://example.invalid/slide",
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            r#"Id="slide1""#,
            r#"Id="slide2""#,
        ),
        ("ppt/slides/a.xml", "p:sld", "p:sldMaster"),
        (
            "[Content_Types].xml",
            "presentationml.slide+xml",
            "presentationml.notesSlide+xml",
        ),
        (
            "_rels/.rels",
            "ppt/presentation.xml",
            "other/presentation.xml",
        ),
    ] {
        let mut p = slides(false);
        edit(&mut p, path, from, to);
        assert!(count(p, read_pptx).is_err(), "{path} -> {to}");
    }
    let mut broken = excel(1);
    broken.retain(|(path, _)| *path != "xl/worksheets/first.xml");
    assert!(count(broken, read_xlsx).is_err());
    let mut external = excel(2);
    edit(
        &mut external,
        "xl/workbook.xml",
        "<workbook",
        r#"<!DOCTYPE workbook SYSTEM "file:///private"><workbook"#,
    );
    assert!(count(external, read_xlsx).is_err());
}

#[path = "support/office_parts.rs"]
mod office_parts;

#[test]
fn sparse_cells_ignore_recalculation_and_shared_string_order() {
    use office_parts::match_sheets;
    let sheet = |cells: &str, strings: &str| {
        let mut p = excel(1);
        edit(
            &mut p,
            "xl/worksheets/first.xml",
            r#"<c r="A1"><v>1</v></c>"#,
            cells,
        );
        edit(
            &mut p,
            "xl/_rels/workbook.xml.rels",
            "</Relationships>",
            &format!(
                r#"<Relationship Id="s" Type="{REL}/sharedStrings" Target="sharedStrings.xml"/></Relationships>"#
            ),
        );
        edit(
            &mut p,
            "[Content_Types].xml",
            "</Types>",
            &format!(
                r#"<Override PartName="/xl/sharedStrings.xml" ContentType="{MIME}spreadsheetml.sharedStrings+xml"/></Types>"#
            ),
        );
        p.push((
            "xl/sharedStrings.xml",
            format!(r#"<sst xmlns="{EXCEL}">{strings}</sst>"#),
        ));
        p
    };
    let rich = sheet(
        r#"<c r="A1" t="s"><v>0</v></c>"#,
        "<si><r><t>A&amp;</t></r><r><t>B</t></r></si><si><t>C</t></si>",
    );
    let plain = sheet(
        r#"<c r="A1" t="s"><v>1</v></c>"#,
        "<si><t>C</t></si><si><t>A&#38;B</t></si>",
    );
    assert_eq!(match_sheets(&rich, &plain), Some((0, 0, 0, 0)));
    let mut external = plain.clone();
    edit(
        &mut external,
        "xl/_rels/workbook.xml.rels",
        r#"Target="sharedStrings.xml""#,
        r#"TargetMode="External" Target="sharedStrings.xml""#,
    );
    assert_eq!(match_sheets(&external, &external), None);
    let ab = "<si><t>A</t></si><si><t>B</t></si>";
    let ba = "<si><t>B</t></si><si><t>A</t></si>";
    let original = sheet(
        r#"<c r="A1" t="s"><v>0</v></c><c r="B1"><f>1+1</f><v>2</v></c><c r="C1"><v>7</v></c><c r="D1"><v>9</v></c>"#,
        ab,
    );
    let reordered = sheet(
        r#"<c r="A1" t="s"><v>1</v></c><c r="B1"><f>1+1</f><v>20</v></c><c r="C1"><v>7</v></c><c r="D1"><v>9</v></c>"#,
        ba,
    );
    assert_eq!(match_sheets(&original, &reordered), Some((0, 0, 0, 0)));
    let mut addition = String::from(
        r#"<c r="A1" t="s"><v>1</v></c><c r="B1"><f>1+2</f><v>3</v></c><c r="C1"><v>2</v></c>"#,
    );
    for column in 'E'..='N' {
        addition.push_str(&format!(r#"<c r="{column}1"><v>1</v></c>"#));
    }
    assert_eq!(
        match_sheets(&original, &sheet(&addition, ab)),
        Some((10, 3, 1, 1))
    );
    for broken in [
        r#"<c r="B2"><v>3</v></c>"#,
        r#"<c r="XFE1"><v>3</v></c>"#,
        r#"<c r="A1"><f t="shared">2</f></c>"#,
        r#"<c r="B1"><v>2</v></c><c r="B1"><v>3</v></c>"#,
        r#"<c r="A1" t="s"><v>2</v></c>"#,
    ] {
        assert_eq!(match_sheets(&original, &sheet(broken, ab)), None);
    }
}

#[test]
fn slide_order_is_independent_of_text_edit_and_notes() {
    use office_parts::match_slides;
    let deck = |reverse, text: &str| {
        let mut p = slides(reverse);
        for (part, body) in [("ppt/slides/a.xml", text), ("ppt/slides/b.xml", "second")] {
            edit(
                &mut p,
                part,
                "<p:cSld/>",
                &format!(
                    r#"<p:cSld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>{body}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>"#
                ),
            );
        }
        p
    };
    let a = deck(false, "first");
    let split = deck(false, "fi</a:t></a:r><a:r><a:t>rst");
    let paragraph = deck(false, "fi</a:t></a:r></a:p><a:p><a:r><a:t>rst");
    assert_eq!(match_slides(&a, &split), Some((0, 0)));
    assert_eq!(match_slides(&a, &paragraph), Some((1, 0)));
    let third = |reverse| {
        let mut p = deck(reverse, "first");
        let body = p
            .iter()
            .find(|(path, _)| *path == "ppt/slides/b.xml")
            .unwrap()
            .1
            .replace("second", if reverse { "edited" } else { "third" });
        p.push(("ppt/slides/c.xml", body));
        edit(
            &mut p,
            "[Content_Types].xml",
            "</Types>",
            &format!(
                r#"<Override PartName="/ppt/slides/c.xml" ContentType="{MIME}presentationml.slide+xml"/></Types>"#
            ),
        );
        edit(
            &mut p,
            "ppt/_rels/presentation.xml.rels",
            "</Relationships>",
            &format!(
                r#"<Relationship Id="slide3" Type="{REL}/slide" Target="slides/c.xml"/></Relationships>"#
            ),
        );
        if reverse {
            edit(
                &mut p,
                "ppt/presentation.xml",
                "<p:sldIdLst>",
                r#"<p:sldIdLst><p:sldId id="258" r:id="slide3"/>"#,
            );
        } else {
            edit(
                &mut p,
                "ppt/presentation.xml",
                "</p:sldIdLst>",
                r#"<p:sldId id="258" r:id="slide3"/></p:sldIdLst>"#,
            );
        }
        p
    };
    assert_eq!(match_slides(&third(false), &third(true)), Some((1, 2)));
    let mut b = deck(true, "first");
    edit(&mut b, "ppt/notesSlides/n.xml", "/>", ">note</p:notes>");
    assert_eq!(match_slides(&a, &b), Some((0, 1)));
    assert_eq!(match_slides(&a, &deck(true, "edited")), Some((1, 1)));
    for id in ["256", "999"] {
        let mut broken = deck(false, "first");
        edit(&mut broken, "ppt/presentation.xml", "257", id);
        assert_eq!(match_slides(&a, &broken), None);
    }
    edit(
        &mut b,
        "ppt/_rels/presentation.xml.rels",
        "slides/a.xml",
        "slides/gone.xml",
    );
    assert_eq!(match_slides(&a, &b), None);
}

#[test]
fn inspect_sparse_cells_and_explicit_slide_order() {
    use hhh_core::{reader::details::inspect, scope::Scope};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let scope = Scope::new(&root, &[]).unwrap();
    let write = |name: &str, parts: Parts| {
        let mut zip = ZipWriter::new(File::create(root.join(name)).unwrap());
        for (path, body) in parts {
            zip.start_file(path, SimpleFileOptions::default()).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    };
    write("a.xlsx", excel(1));
    write("b.xlsx", excel(2));
    let report = inspect(&scope, "b.xlsx".as_ref(), Some("a.xlsx".as_ref())).unwrap();
    assert_eq!(report["metrics"]["populated_cells"], 1);
    assert_eq!(report["changes"]["cell_values_changed"], 1);
    assert!(!report.to_string().contains("Private"));
    for (name, bold) in [("normal.xlsx", ""), ("bold.xlsx", "<b/>")] {
        let mut parts = excel(1);
        parts.push((
            "xl/styles.xml",
            format!(
                r#"<styleSheet xmlns="{EXCEL}"><fonts><font>{bold}</font></fonts></styleSheet>"#
            ),
        ));
        write(name, parts);
    }
    let styles = inspect(&scope, "bold.xlsx".as_ref(), Some("normal.xlsx".as_ref())).unwrap();
    assert_eq!(styles["changes"]["style_table_changed"], 1);
    assert_eq!(styles["changes"]["cell_values_changed"], 0);
    write("a.pptx", slides(false));
    write("b.pptx", slides(true));
    let report = inspect(&scope, "b.pptx".as_ref(), Some("a.pptx".as_ref())).unwrap();
    assert_eq!(report["changes"]["slide_moves"], 1);
    assert_eq!(report["metrics"]["slides"], 2);
}

#[test]
fn sparse_address_sheet_scope_and_limits_keep_sheet_totals() {
    use office_parts::match_sheets;
    let a = excel(1);
    assert_eq!(match_sheets(&a, &excel(2)), Some((0, 1, 0, 0)));
    let extra = |rows: &str| {
        let mut p = excel(1);
        edit(
            &mut p,
            "xl/worksheets/second.xml",
            "<sheetData/>",
            &format!("<sheetData>{rows}</sheetData>"),
        );
        p
    };
    let sparse = extra(
        r#"<row r="1"><c r="A1"><v>1</v></c></row><row r="1048576"><c r="XFD1048576"><v>7</v></c></row>"#,
    );
    assert_eq!(match_sheets(&a, &sparse), Some((2, 0, 0, 0)));
    let mass = extra(
        &(1..=33)
            .map(|n| format!(r#"<row r="{n}"><c r="A{n}"><v>2</v></c></row>"#))
            .collect::<String>(),
    );
    let oversized = extra(&" ".repeat(1024 * 1024));
    for ambiguous in [mass, oversized] {
        assert_eq!(count(ambiguous.clone(), read_xlsx), Ok(2));
        assert_eq!(match_sheets(&a, &ambiguous), None);
    }
}

fn track_office(name: &str, revisions: Vec<Parts>) -> Vec<serde_json::Value> {
    use hhh_core::{
        store::{Correction, Store},
        watch::Tracker,
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("approved");
    std::fs::create_dir(&root).unwrap();
    let db = dir.path().join("local.sqlite");
    let mut tracker = Tracker::with_key(&root, &db, &[], [9; 32]).unwrap();
    for parts in revisions {
        let mut zip = ZipWriter::new(File::create(root.join(name)).unwrap());
        for (path, body) in parts {
            zip.start_file(path, SimpleFileOptions::default()).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        drop(zip.finish().unwrap());
        tracker.reconcile().unwrap();
    }
    drop(tracker);
    let mut store = Store::open(&db, &root, [9; 32]).unwrap();
    let rows = store.rows().unwrap();
    assert!(rows[0].get("local_changes").is_none());
    assert!(!serde_json::to_string(&rows).unwrap().contains("Private"));
    store.correct(2, Correction::Separate).unwrap();
    assert!(store.rows().unwrap()[1].get("local_changes").is_none());
    store.correct(2, Correction::Restore).unwrap();
    assert_eq!(store.rows().unwrap(), rows);
    rows
}

#[test]
fn tracked_same_worksheets_count_only_changed_cells_and_ignore_formula_cache() {
    let make = |cells: &str| {
        let mut p = excel(1);
        edit(
            &mut p,
            "xl/worksheets/first.xml",
            r#"<c r="A1"><v>1</v></c>"#,
            cells,
        );
        p
    };
    let a = make(
        r#"<c r="A1" t="inlineStr"><is><t>Private</t></is></c><c r="B1"><f>1+1</f><v>2</v></c><c r="C1"><v>1</v></c>"#,
    );
    let b = make(
        r#"<c r="A1" t="inlineStr"><is><t>Private2</t></is></c><c r="B1"><f>1+2</f><v>3</v></c><c r="D1"><v>1</v></c>"#,
    );
    let mut c = b.clone();
    edit(&mut c, "xl/worksheets/first.xml", "<v>3</v>", "<v>4</v>");
    // Scientific notation with the exact same numeric value.
    edit(
        &mut c,
        "xl/worksheets/first.xml",
        "<v>1</v>",
        "<v>10.00E-1</v>",
    );
    let bad = make(r#"<c r="A2"><v>4</v></c>"#);
    let rows = track_office("same.xlsx", vec![a, b, c, bad, excel(7)]);
    assert_eq!(rows.len(), 5);
    for row in &rows[1..] {
        assert_eq!(
            row["record"]["observation"]["changes"],
            serde_json::json!({"worksheets_net_change":0})
        );
    }
    assert_eq!(
        rows[1]["local_changes"],
        serde_json::json!({"worksheets_changed":1,"cell_values_changed":1,"formulas_changed":1,"cells_added":1,"cells_removed":1})
    );
    assert_eq!(rows[2]["local_changes"]["worksheets_changed"], 0);
    assert_eq!(rows[2]["local_changes"]["formulas_changed"], 0);
    assert_eq!(rows[2]["local_changes"]["cell_values_changed"], 0);
    assert!(rows[3].get("local_changes").is_none());
    assert!(rows[4].get("local_changes").is_none());
}

#[test]
fn tracked_sheet_limit_falls_back_to_worksheet_counts() {
    let mut large = excel(2);
    let rows = (1..=4096)
        .map(|i| format!(r#"<row r="{i}"><c r="A{i}"><v>{i}</v></c></row>"#))
        .collect::<String>();
    edit(
        &mut large,
        "xl/worksheets/second.xml",
        "<sheetData/>",
        &format!("<sheetData>{rows}</sheetData>"),
    );
    let rows = track_office("large.xlsx", vec![excel(1), large]);
    assert_eq!(
        rows[1]["record"]["observation"]["changes"],
        serde_json::json!({"worksheets_net_change":0})
    );
    assert!(rows[1].get("local_changes").is_none());
}

#[test]
fn tracked_same_slides_distinguish_paragraph_edits_reordering_and_run_splits() {
    let deck = |reverse, text: &str| {
        let mut p = slides(reverse);
        edit(
            &mut p,
            "ppt/slides/a.xml",
            "<p:cSld/>",
            &format!(
                r#"<p:cSld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>"#
            ),
        );
        p
    };
    let mut added = deck(true, "Private2");
    edit(
        &mut added,
        "ppt/slides/a.xml",
        "</p:spTree>",
        "<p:sp><p:spPr/></p:sp></p:spTree>",
    );
    let rows = track_office(
        "same.pptx",
        vec![
            deck(false, "Private"),
            deck(false, "Private2"),
            deck(true, "Pri</a:t></a:r><a:r><a:t>vate2"),
            added,
        ],
    );
    assert_eq!(
        rows[1]["record"]["observation"]["changes"],
        serde_json::json!({"slides_net_change":0})
    );
    assert_eq!(
        rows[1]["local_changes"],
        serde_json::json!({"slides_with_changed_text_runs":1,"slide_moves":0,"slides_with_changed_object_counts":0})
    );
    assert_eq!(
        rows[2]["local_changes"],
        serde_json::json!({"slides_with_changed_text_runs":0,"slide_moves":1,"slides_with_changed_object_counts":0})
    );
    assert_eq!(
        rows[3]["local_changes"],
        serde_json::json!({"slides_with_changed_text_runs":0,"slide_moves":0,"slides_with_changed_object_counts":1})
    );
}

#[test]
fn inserting_a_row_does_not_rewrite_unique_values() {
    let revision = |values: &[u8]| {
        let mut p = excel(1);
        let body = values
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let i = i + 1;
                format!(r#"<row r="{i}"><c r="A{i}"><v>{n}</v></c></row>"#)
            })
            .collect::<String>();
        edit(
            &mut p,
            "xl/worksheets/first.xml",
            r#"<row r="1"><c r="A1"><v>1</v></c></row>"#,
            &body,
        );
        p
    };
    let rows = track_office(
        "work.xlsx",
        vec![revision(&[1, 2, 3]), revision(&[4, 1, 2, 3])],
    );
    let detail = &rows[1]["local_changes"];
    assert_eq!(detail["cell_values_changed"], 0);
    assert_eq!(detail["cells_added"], 1);
    assert_eq!(detail["cells_removed"], 0);
    assert!(detail.get("address_compared_sheets").is_none());

    let repeated = track_office(
        "work.xlsx",
        vec![revision(&[1, 1, 2]), revision(&[4, 1, 1, 2])],
    );
    let detail = &repeated[1]["local_changes"];
    assert_eq!(detail["address_compared_sheets"], 1);
    assert_eq!(detail["cell_values_changed"], 2);
    assert_eq!(detail["cells_added"], 1);
    assert!(
        !repeated[1]["record"]
            .to_string()
            .contains("address_compared_sheets")
    );
}

#[test]
fn presentation_object_positions_and_picture_contents_are_independent() {
    let deck = |x: u32, link: &str, bytes: &str| {
        let mut p = slides(false);
        edit(
            &mut p,
            "ppt/slides/a.xml",
            "<p:cSld/>",
            &format!(
                r#"<p:cSld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="{REL}"><p:spTree><p:sp><p:nvSpPr><p:cNvPr id="5"/></p:nvSpPr><p:spPr><a:xfrm><a:off x="{x}" y="100"/></a:xfrm></p:spPr></p:sp><p:pic><p:nvPicPr><p:cNvPr id="6"/></p:nvPicPr><p:blipFill><a:blip r:embed="{link}"/></p:blipFill></p:pic></p:spTree></p:cSld>"#
            ),
        );
        p.push(("ppt/slides/_rels/a.xml.rels",format!(r#"<Relationships xmlns="{PKG}"><Relationship Id="{link}" Type="{REL}/image" Target="../media/a.png"/></Relationships>"#)));
        p.push(("ppt/media/a.png", bytes.into()));
        p
    };
    let rows = track_office(
        "work.pptx",
        vec![
            deck(0, "a", "first"),
            deck(42, "b", "first"),
            deck(42, "b", "second"),
        ],
    );
    assert_eq!(rows[1]["local_changes"]["objects_moved"], 1);
    assert!(
        rows[1]["local_changes"]
            .get("picture_parts_changed")
            .is_none()
    );
    assert_eq!(rows[2]["local_changes"]["picture_parts_changed"], 1);
}
