#[path = "../../../fixtures/docx/mod.rs"]
mod fixture;

use fixture::{WORD, write_docx, write_package};
use hhh_core::{
    docx::{Fault, Snapshot, read_docx},
    text::delta,
};
use std::fs::File;

fn text_snapshot(body: &str, title: &str) -> Snapshot {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("sample.docx");
    write_docx(&path, body, title);
    read_docx(&File::open(path).unwrap()).unwrap()
}

fn xml_snapshot(xml: &str) -> Result<Snapshot, Fault> {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("sample.docx");
    write_package(&path, xml, "unrelated");
    read_docx(&File::open(path).unwrap())
}

fn document(body: &str) -> String {
    format!(r#"<w:document xmlns:w="{WORD}"><w:body>{body}</w:body></w:document>"#)
}

#[test]
fn docx_01() {
    let before = text_snapshot("She left the light on.", "First");
    let after = text_snapshot("She left the porch light on.", "Second");
    assert_eq!(delta(&before.body, &after.body), Some((6, 0)));
}

#[test]
fn s51_property_only_then_one_grapheme() {
    let a = text_snapshot("밤 & 낮 ", "첫 장");
    let b = text_snapshot("밤 & 낮 ", "마지막 장");
    let c = text_snapshot("밤 & 낮 빛", "마지막 장");
    assert_eq!(a.body, "밤 & 낮 ");
    assert_eq!(delta(&a.body, &b.body), Some((0, 0)));
    assert_eq!(delta(&b.body, &c.body), Some((1, 0)));
}

#[test]
fn s44_only_text_revisions_are_counted() {
    let marked = xml_snapshot(&document(r#"
        <w:p><w:pPr><w:rPr><w:del/></w:rPr></w:pPr>
        <w:ins w:author="private" w:date="2026-04-01T01:00:00Z"><w:r><w:t>빛</w:t></w:r></w:ins>
        <w:del w:date="2026-04-02T02:00:00Z"><w:r><w:delText>어둠</w:delText></w:r></w:del>
        <w:moveFrom><w:r><w:t>바다</w:t></w:r></w:moveFrom>
        <w:moveTo><w:r><w:t>바다</w:t></w:r></w:moveTo></w:p>
        <w:tbl><w:tr><w:trPr><w:ins/></w:trPr><w:tc><w:p><w:r><w:t>!</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
    "#)).unwrap();
    let plain = text_snapshot("빛바다!", "No marks");
    assert_eq!(marked.body, plain.body);
    assert_eq!((marked.insertions, marked.deletions), (1, 1));
    assert_eq!(
        marked.dates,
        ["2026-04-01T01:00:00Z", "2026-04-02T02:00:00Z"]
    );
    assert_eq!((plain.insertions, plain.deletions), (0, 0));
    assert!(plain.dates.is_empty());
}

#[test]
fn body_only_strict_namespace_entities_controls_and_field_results() {
    let doc = xml_snapshot(r#"<x:document xmlns:x="http://purl.oclc.org/ooxml/wordprocessingml/main" xmlns:w="urn:foreign">
        <x:body><x:p>
        <x:r><x:t> A&#x20;&lt;<![CDATA[B]]></x:t><x:tab/><x:br/><x:cr/><x:br x:type="page"/></x:r>
        <x:r><x:drawing><x:txbxContent><x:p><x:r><x:t>omit</x:t></x:r></x:p></x:txbxContent></x:drawing></x:r>
        <x:r><x:fldChar x:fldCharType="begin"/><x:instrText>hidden</x:instrText></x:r>
        <x:r><x:fldChar x:fldCharType="separate"/><x:t>42</x:t><x:fldChar x:fldCharType="end"/></x:r>
        <x:r><w:t>foreign</w:t><x:t>!</x:t></x:r>
        </x:p></x:body></x:document>"#).unwrap();
    assert_eq!(doc.body, " A <B\t\n\n42!");
}

#[test]
fn missing_body_corrupt_xml_and_unsafe_or_unsupported_content_do_not_report_zero() {
    for xml in [
        format!(r#"<w:document xmlns:w="{WORD}"/>"#),
        document("<w:p>"),
        document("<w:p><w:r><w:t>&unknown;</w:t></w:r></w:p>"),
        format!(
            r#"<!DOCTYPE d [<!ENTITY ext SYSTEM "file:///missing">]>{}"#,
            document("<w:p><w:r><w:t>&ext;</w:t></w:r></w:p>")
        ),
        document("<w:altChunk/>"),
        document("<w:p><w:conflictIns/></w:p>"),
        format!("{}{}", document(""), document("")),
    ] {
        assert!(matches!(
            xml_snapshot(&xml),
            Err(Fault::Damaged | Fault::Unsupported)
        ));
    }
    assert_eq!(xml_snapshot(&document("<w:p/>")).unwrap().body, "");
}

#[test]
fn docx_requires_internal_word_relationship_and_content_type() {
    use fixture::{RELS, TYPES, write_parts};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("package.docx");
    let doc = document("<w:p/>");
    write_parts(&path, &[("word/document.xml", &doc)]);
    assert!(matches!(
        read_docx(&File::open(&path).unwrap()),
        Err(Fault::Unsupported)
    ));
    for (types, rels) in [
        (
            TYPES.replace("wordprocessingml", "spreadsheetml"),
            RELS.to_owned(),
        ),
        (
            TYPES.to_owned(),
            RELS.replace("word/document.xml", "../word/document.xml"),
        ),
        (
            TYPES.to_owned(),
            RELS.replace("Target=", "TargetMode=\"External\" Target="),
        ),
        (
            TYPES.to_owned(),
            RELS.replace("word/document.xml", "https://example.invalid/test"),
        ),
        (
            TYPES.to_owned(),
            RELS.replace("relationships/officeDocument", "relationships/other"),
        ),
    ] {
        write_parts(
            &path,
            &[
                ("[Content_Types].xml", &types),
                ("_rels/.rels", &rels),
                ("word/document.xml", &doc),
            ],
        );
        assert!(read_docx(&File::open(&path).unwrap()).is_err());
    }
}

#[test]
fn skip_orphan_deleted_text_and_nontext_marks() {
    let doc = xml_snapshot(&document("<w:p><w:r><w:delText>old</w:delText><w:t>new</w:t></w:r><w:ins><w:r><w:drawing/></w:r></w:ins></w:p>")).unwrap();
    assert_eq!(doc.body, "new");
    assert_eq!((doc.insertions, doc.deletions), (0, 0));
}

#[test]
fn deep_xml_and_encrypted_office_have_distinct_failures() {
    let deep = format!("{}{}", "<w:sdt>".repeat(256), "</w:sdt>".repeat(256));
    assert_eq!(xml_snapshot(&document(&deep)).unwrap_err(), Fault::Limited);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("encrypted.docx");
    std::fs::write(
        &path,
        b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1E\0n\0c\0r\0y\0p\0t\0e\0d\0P\0a\0c\0k\0a\0g\0e\0",
    )
    .unwrap();
    assert_eq!(
        read_docx(&File::open(&path).unwrap()).unwrap_err(),
        Fault::Encrypted
    );
}

#[test]
fn declared_sizes_share_the_uncompressed_budget() {
    // The body alone fits exactly. The two package descriptors make it too large.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("large.docx");
    write_docx(&path, "tiny", "title");
    let mut bytes = std::fs::read(&path).unwrap();
    for (signature, offset, header_size) in [(b"PK\x03\x04", 22, 30), (b"PK\x01\x02", 24, 46)] {
        let header = bytes
            .windows(header_size + b"word/document.xml".len())
            .position(|window| {
                window.starts_with(signature)
                    && window[header_size..].starts_with(b"word/document.xml")
            })
            .unwrap();
        bytes[header + offset..header + offset + 4]
            .copy_from_slice(&(256u32 * 1024 * 1024).to_le_bytes());
    }
    std::fs::write(&path, bytes).unwrap();
    assert_eq!(
        read_docx(&File::open(&path).unwrap()).unwrap_err(),
        Fault::Limited
    );
}

#[test]
fn entry_count_is_checked_before_reading_parts() {
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("many.docx");
    let mut archive = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for i in 0..10_001 {
        archive.start_file(format!("unused{i}"), options).unwrap();
    }
    std::fs::write(&path, archive.finish().unwrap().into_inner()).unwrap();
    assert_eq!(
        read_docx(&File::open(&path).unwrap()).unwrap_err(),
        Fault::Limited
    );
}

#[path = "support/paragraphs.rs"]
mod paragraphs;

#[test]
fn paragraph_reorder_edit_and_ambiguous_copy() {
    use paragraphs::{align_paragraphs, scan};
    let xml = |parts: &[(&str, &str)]| {
        let body = parts
            .iter()
            .map(|(id, text)| {
                format!(r#"<w:p w14:paraId="{id}"><w:r><w:t>{text}</w:t></w:r></w:p>"#)
            })
            .collect::<String>();
        document(&body).replace(
            "<w:document ",
            r#"<w:document xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" "#,
        )
    };
    let read = |parts: &[(&str, &str)]| {
        let input = xml(parts);
        let original = xml_snapshot(&input).unwrap().body;
        scan(&input, &original, &[1; 32], b"word").unwrap()
    };
    let a = read(&[("00000001", "가"), ("00000002", "✍️"), ("00000003", "빛")]);
    let b = read(&[("00000002", "✍️"), ("00000001", "가"), ("00000003", "빛")]);
    assert_eq!(align_paragraphs(&a, &b), Some((0, 1)));
    let c = read(&[("00000001", "가"), ("00000002", "✍️!"), ("00000003", "빛")]);
    assert_eq!(align_paragraphs(&a, &c), Some((1, 0)));
    let before = read(&[
        ("00000001", "앞"),
        ("00000002", "빛"),
        ("00000003", "뒤"),
        ("00000004", "밖"),
    ]);
    let moved = read(&[
        ("00000004", "밖"),
        ("00000001", "앞"),
        ("00000002", "별"),
        ("00000003", "뒤"),
    ]);
    assert_eq!(align_paragraphs(&before, &moved), Some((1, 1)));
    let conflict = read(&[
        ("00000001", "앞"),
        ("00000001", "빛"),
        ("00000003", "뒤"),
        ("00000004", "밖"),
    ]);
    assert_eq!(align_paragraphs(&before, &conflict), None);
    let repeated = read(&[("00000001", "가"), ("00000002", "가"), ("00000003", "빛")]);
    assert_eq!(align_paragraphs(&a, &repeated), None);
    assert_eq!(align_paragraphs(&a, &c[..2]), None);
}

#[test]
fn paragraph_table_boundaries_and_project_keys_prevent_cross_matching() {
    use paragraphs::{align_paragraphs, scan};
    let paragraph = "<w:p><w:r><w:t>빛</w:t></w:r></w:p>";
    let plain = document(paragraph);
    let table = document(&format!(
        "<w:tbl><w:tr><w:tc>{paragraph}</w:tc></w:tr></w:tbl>"
    ));
    let read =
        |xml: &str, key| scan(xml, &xml_snapshot(xml).unwrap().body, &[key; 32], b"word").unwrap();
    assert_eq!(align_paragraphs(&read(&plain, 1), &read(&table, 1)), None);
    assert_eq!(align_paragraphs(&read(&plain, 1), &read(&plain, 2)), None);
}

#[test]
fn paragraph_recompression_formatting_and_limit_preserve_body_delta() {
    use paragraphs::{align_paragraphs, scan};
    use std::io::Write;
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};
    let read = |xml: String, method| {
        let mut file = tempfile::tempfile().unwrap();
        let mut zip = ZipWriter::new(&mut file);
        for (part, data) in [
            ("[Content_Types].xml", fixture::TYPES),
            ("_rels/.rels", fixture::RELS),
            ("word/document.xml", xml.as_str()),
            (
                "docProps/core.xml",
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"/>"#,
            ),
        ] {
            zip.start_file(
                part,
                SimpleFileOptions::default().compression_method(method),
            )
            .unwrap();
            zip.write_all(data.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        let body = read_docx(&file).unwrap().body;
        let basis = scan(&xml, &body, &[1; 32], b"word");
        (body, basis)
    };
    let plain = document("<w:p><w:r><w:t>가&amp;별</w:t></w:r></w:p>");
    let (a, first) = read(plain.clone(), CompressionMethod::Stored);
    let (b, second) = read(plain, CompressionMethod::Deflated);
    let (c, formatted) = read(
        document(
            "<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>가&#38;</w:t></w:r><w:r><w:t><![CDATA[별]]></w:t></w:r></w:p>",
        ),
        CompressionMethod::Deflated,
    );
    assert_eq!(a, b);
    assert_eq!(delta(&a, &c), Some((0, 0)));
    let basis = first.unwrap();
    for other in [second, formatted] {
        assert_eq!(align_paragraphs(&basis, &other.unwrap()), Some((0, 0)));
    }
    let (many, over) = read(
        document(&"<w:p><w:r><w:t>빛</w:t></w:r></w:p>".repeat(10001)),
        CompressionMethod::Deflated,
    );
    assert_eq!(many.chars().count(), 10001);
    assert!(over.is_none());
}
