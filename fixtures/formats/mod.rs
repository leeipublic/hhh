//! Synthetic marker packages for signature checks only. The content is
//! deliberately inert and unsuitable for structure or compatibility tests.
use std::io::Write;
use zip::{ZipWriter, write::SimpleFileOptions};

pub fn package(entries: &[&str]) -> std::fs::File {
    let mut archive = ZipWriter::new(tempfile::tempfile().unwrap());
    for entry in entries {
        archive
            .start_file(*entry, SimpleFileOptions::default())
            .unwrap();
        archive.write_all(b"synthetic marker").unwrap();
    }
    archive.finish().unwrap()
}
