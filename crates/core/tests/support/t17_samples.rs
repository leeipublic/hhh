//! Synthetic documents with known counts, plus inert signatures for version-only formats.
//! Never copy a user's files or invoke a native editor.
use super::fixture;
use std::{fs, io::Write, path::Path};
use zip::{ZipWriter, write::SimpleFileOptions};

pub fn write(path: &Path, ext: &str, n: usize) {
    let text = "책".repeat(n);
    match ext {
        "docx" => fixture::write_docx(path, &text, "synthetic"),
        "hwpx" => fixture::write_parts(
            path,
            &[
                (
                    "Contents/content.hpf",
                    r#"<opf:package xmlns:opf="http://www.idpf.org/2007/opf/"><opf:manifest><opf:item id="s0" href="Contents/section0.xml"/></opf:manifest><opf:spine><opf:itemref idref="s0"/></opf:spine></opf:package>"#,
                ),
                (
                    "Contents/section0.xml",
                    &format!(
                        r#"<hs:sec xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section" xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph"><hp:p><hp:run><hp:t>{text}</hp:t></hp:run></hp:p></hs:sec>"#
                    ),
                ),
            ],
        ),
        "xlsx" | "pptx" => office(path, ext == "xlsx", n),
        "kra" => krita(path, n),
        "psd" => photoshop(path, n),
        "tscn" => {
            let mut scene =
                String::from("[gd_scene format=3]\n[node name=\"Root\" type=\"Node\"]\n");
            for i in 1..n {
                scene.push_str(&format!(
                    "[node name=\"Item{i}\" type=\"Node\" parent=\".\"]\n"
                ));
            }
            fs::write(path, scene).unwrap();
        }
        _ => {
            let data = match ext {
                "ai" => format!("%PDF-1.7\n%{n}\n"),
                "clip" => format!("CSFCHUNK{n}"),
                "dwg" => format!("AC1032{n}"),
                "blend" => format!("BLENDER-v405{n}"),
                "prproj" => format!("<PremiereData><Project>{n}</Project></PremiereData>"),
                "rpp" => format!("<REAPER_PROJECT 0.1 \"7.0\"\n  TEMPO {n} 4 4\n>\n"),
                _ => panic!("missing sample for {ext}"),
            };
            fs::write(path, data).unwrap();
        }
    }
}

fn office(path: &Path, excel: bool, n: usize) {
    let (dir, family, main, kind, list, role, child) = if excel {
        (
            "xl",
            "spreadsheetml",
            "workbook",
            "sheet",
            "sheets",
            "worksheet",
            "worksheet",
        )
    } else {
        (
            "ppt",
            "presentationml",
            "presentation",
            "presentation",
            "sldIdLst",
            "slide",
            "sld",
        )
    };
    let ns = format!("http://schemas.openxmlformats.org/{family}/2006/main");
    let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let pkg = "http://schemas.openxmlformats.org/package/2006/relationships";
    let mime = format!("application/vnd.openxmlformats-officedocument.{family}");
    let mut zip = ZipWriter::new(fs::File::create(path).unwrap());
    let mut add = |file: &str, xml: &str| {
        zip.start_file(file, SimpleFileOptions::default()).unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
    };
    add(
        "_rels/.rels",
        &format!(
            r#"<Relationships xmlns="{pkg}"><Relationship Id="doc" Type="{rel}/officeDocument" Target="{dir}/{main}.xml"/></Relationships>"#
        ),
    );
    let mut types = format!(
        r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/{dir}/{main}.xml" ContentType="{mime}.{kind}.main+xml"/>"#
    );
    let mut xml = format!(r#"<{main} xmlns="{ns}" xmlns:r="{rel}"><{list}>"#);
    let mut rels = format!(r#"<Relationships xmlns="{pkg}">"#);
    for i in 1..=n {
        let part = format!("{role}s/{role}{i}.xml");
        let item = if excel {
            format!(r#"<sheet sheetId="{i}" r:id="r{i}" name="Sheet{i}"/>"#)
        } else {
            format!(r#"<sldId id="{}" r:id="r{i}"/>"#, 255 + i)
        };
        xml.push_str(&item);
        types.push_str(&format!(
            r#"<Override PartName="/{dir}/{part}" ContentType="{mime}.{role}+xml"/>"#
        ));
        rels.push_str(&format!(
            r#"<Relationship Id="r{i}" Type="{rel}/{role}" Target="{part}"/>"#
        ));
        add(
            &format!("{dir}/{part}"),
            &format!(r#"<{child} xmlns="{ns}"/>"#),
        );
    }
    add("[Content_Types].xml", &format!("{types}</Types>"));
    add(
        &format!("{dir}/{main}.xml"),
        &format!("{xml}</{list}></{main}>"),
    );
    add(
        &format!("{dir}/_rels/{main}.xml.rels"),
        &format!("{rels}</Relationships>"),
    );
    zip.finish().unwrap();
}

fn krita(path: &Path, n: usize) {
    let mut image = vec![];
    let mut encoder = png::Encoder::new(&mut image, 1, 1);
    encoder.set_color(png::ColorType::Rgb);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&[n as u8, 0, 0])
        .unwrap();
    let mut zip = ZipWriter::new(fs::File::create(path).unwrap());
    let mut add = |name: &str, bytes: &[u8]| {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(bytes).unwrap();
    };
    add("mimetype", b"application/x-krita");
    add(
        "maindoc.xml",
        br#"<DOC xmlns="http://www.calligra.org/DTD/krita"><IMAGE name="Sample"/></DOC>"#,
    );
    add("documentinfo.xml",format!(r#"<document-info xmlns="http://www.calligra.org/DTD/document-info"><about><editing-time>{n}</editing-time></about></document-info>"#).as_bytes());
    add("mergedimage.png", &image);
    zip.finish().unwrap();
}

fn photoshop(path: &Path, n: usize) {
    // 2x1 RGB, three uncompressed channels per layer. No mask inference across a new layer.
    let mut out=b"8BPS\x00\x01\x00\x00\x00\x00\x00\x00\x00\x03\x00\x00\x00\x01\x00\x00\x00\x02\x00\x08\x00\x03".to_vec();
    out.extend([0; 8]);
    let mut info = (n as i16).to_be_bytes().to_vec();
    for _ in 0..n {
        info.extend([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 2]);
        info.extend(3u16.to_be_bytes());
        for channel in 0..3u16 {
            info.extend(channel.to_be_bytes());
            info.extend(4u32.to_be_bytes());
        }
        info.extend(b"8BIMnorm\xff\0\x02\0");
        info.extend(12u32.to_be_bytes());
        info.extend([0; 12]);
    }
    info.resize(info.len() + 12 * n, 0);
    out.extend((info.len() as u32 + 8).to_be_bytes());
    out.extend((info.len() as u32).to_be_bytes());
    out.extend(info);
    out.extend([0; 12]);
    fs::write(path, out).unwrap();
}
