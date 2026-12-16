//! Conservative container diagnostics. These formats lack verified native
//! saves here. No host attribution, artwork metrics, payload extraction,
//! scripting, media access or embedded database queries.
use quick_xml::{Reader, events::Event};
use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
};

pub(super) fn container(mut file: &File, ext: &str) -> Option<&'static str> {
    file.rewind().ok()?;
    let len = file.metadata().ok()?.len();
    match ext {
        "ai" => {
            let mut head = [0; 8];
            file.read_exact(&mut head).ok()?;
            file.seek(SeekFrom::Start(len.saturating_sub(1024))).ok()?;
            let mut tail = Vec::new();
            file.take(1024).read_to_end(&mut tail).ok()?;
            if !tail.trim_ascii_end().ends_with(b"\n%%EOF")
                && !tail.trim_ascii_end().ends_with(b"\r%%EOF")
            {
                return None;
            }
            if head.starts_with(b"%PDF-") {
                Some("pdf_envelope_only")
            } else if head.starts_with(b"%!PS-Ado") {
                Some("postscript_envelope_only")
            } else {
                None
            }
        }
        "clip" => clip(file, len),
        "prproj" => project(file),
        _ => None,
    }
}

// Observed envelope, not an official specification.
// https://github.com/Inochi2D/clip-d/blob/main/SPEC.md
fn clip(mut file: &File, len: u64) -> Option<&'static str> {
    let mut header = [0; 32];
    file.read_exact(&mut header).ok()?;
    if &header[..8] != b"CSFCHUNK"
        || u64::from_be_bytes(header[8..16].try_into().ok()?) != len
        || u64::from_be_bytes(header[16..24].try_into().ok()?) != 24
        || &header[24..] != b"CHNKHead"
        || len < 64
    {
        return None;
    }
    file.seek(SeekFrom::Start(len - 16)).ok()?;
    let mut footer = [0; 16];
    file.read_exact(&mut footer).ok()?;
    (footer == *b"CHNKFoot\0\0\0\0\0\0\0\0").then_some("clip_envelope_only")
}

fn project(file: &File) -> Option<&'static str> {
    const CAP: u64 = 8 * 1024 * 1024;
    let mut input = BufReader::new(file);
    let mut bytes = Vec::new();
    if input.fill_buf().ok()?.starts_with(b"\x1f\x8b\x08") {
        let mut gz = flate2::bufread::GzDecoder::new(&mut input);
        gz.by_ref().take(CAP + 1).read_to_end(&mut bytes).ok()?;
        if !input.fill_buf().ok()?.is_empty() {
            return None;
        }
    } else {
        input.take(CAP + 1).read_to_end(&mut bytes).ok()?;
    }
    if bytes.len() as u64 > CAP {
        return Some("xml_size_limit");
    }
    let mut xml = Reader::from_str(std::str::from_utf8(&bytes).ok()?);
    xml.config_mut().expand_empty_elements = true;
    let mut root = false;
    let mut project = false;
    let mut depth = 0u32;
    loop {
        match xml.read_event().ok()? {
            Event::Start(e) => {
                if depth == 0 {
                    if root || e.name().as_ref() != "PremiereData" {
                        return None;
                    }
                    root = true;
                } else if depth == 1 && e.name().as_ref() == "Project" {
                    if project {
                        return None;
                    }
                    project = true;
                }
                if depth >= 128 || e.len() > 65536 {
                    return None;
                }
                for a in e.attributes() {
                    a.ok()?;
                }
                depth += 1;
            }
            Event::End(_) => depth = depth.checked_sub(1)?,
            Event::DocType(_) => return None,
            Event::Decl(_) if root => return None,
            Event::Text(t) if depth == 0 && !t.trim().is_empty() => return None,
            Event::CData(_) | Event::GeneralRef(_) if depth == 0 => return None,
            Event::Eof => return (root && project && depth == 0).then_some("project_xml_only"),
            _ => (),
        }
    }
}
