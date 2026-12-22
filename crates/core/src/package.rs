//! Bounded reader for XML parts. No relationship targets are opened outside this archive.
use quick_xml::{
    NsReader, XmlVersion,
    events::{BytesStart, Event},
};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, BufReader, Read, Seek, SeekFrom},
    time::{Duration, Instant},
};
use zip::{read::ZipFileEntry, unstable::read::ZipIterable};

type Result<T> = std::result::Result<T, &'static str>;
const BAD: &str = "damaged";
const LIMIT: &str = "limited";
const MIB: u64 = 1024 * 1024;
const MAX_ENTRIES: usize = 10_000;
pub(crate) fn expired(deadline: Instant) -> bool {
    crate::reader::cancelled() || Instant::now() >= deadline
}

// ZIP seeks can revisit the same metadata. Charge the bytes actually read,
// including extra fields and comments, without charging unrelated media.
pub(crate) struct Budget<'a, R> {
    source: R,
    remaining: u64,
    deadline: Instant,
    limited: &'a Cell<bool>,
}
impl<R: Read> Read for Budget<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = buf.len().min(self.remaining as usize);
        if expired(self.deadline) || (n == 0 && !buf.is_empty()) {
            self.limited.set(true);
            return Err(io::Error::other("read limit"));
        }
        let read = self.source.read(&mut buf[..n])?;
        self.remaining -= read as u64;
        Ok(read)
    }
}
impl<R: Seek> Seek for Budget<'_, R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.source.seek(pos)
    }
}
pub(crate) fn directory<'a>(
    source: &'a File,
    deadline: Instant,
    limited: &'a Cell<bool>,
) -> BufReader<Budget<'a, &'a File>> {
    BufReader::new(Budget {
        source,
        deadline,
        limited,
        remaining: 8 * MIB,
    })
}

// Bound compressed input as well as decoded XML. The extra MiB covers
// the local file header and any read-ahead by the ZIP decoder.
pub(crate) fn part<R>(source: R, deadline: Instant, limited: &Cell<bool>) -> Budget<'_, R> {
    Budget {
        source,
        deadline,
        limited,
        remaining: 66 * MIB,
    }
}
const EVENT_BYTES: u64 = 4 * MIB;
pub(crate) fn xml_reader<R: Read>(
    source: R,
    deadline: Instant,
    limited: &Cell<bool>,
) -> NsReader<BufReader<Budget<'_, R>>> {
    let mut xml = NsReader::from_reader(BufReader::new(Budget {
        source,
        deadline,
        limited,
        remaining: EVENT_BYTES,
    }));
    xml.config_mut().expand_empty_elements = true;
    xml.config_mut().check_comments = true;
    xml
}
pub(crate) fn event<'a, R: Read>(
    xml: &mut NsReader<BufReader<Budget<'_, R>>>,
    buf: &'a mut Vec<u8>,
) -> Result<Event<'a>> {
    // Limit one token *before* quick-xml fills its scratch vector. Include
    // bytes already prefetched during the previous token in this budget.
    let buffered = xml.get_mut().buffer().len() as u64;
    let input = xml.get_mut().get_mut();
    input.remaining = EVENT_BYTES - buffered;
    if expired(input.deadline) {
        return Err(LIMIT);
    }
    buf.clear();
    let result = xml.read_event_into(buf);
    let input = xml.get_mut().get_mut();
    if input.limited.get() || expired(input.deadline) {
        return Err(LIMIT);
    }
    result.map_err(|_| BAD)
}

pub(crate) struct Package<'a> {
    entries: HashMap<String, ZipFileEntry<'static>>,
    file: BufReader<&'a File>,
    remaining: u64,
    compressed: u64,
    deadline: Instant,
}

pub(crate) fn safe(path: &str) -> bool {
    !path.contains(['\\', ':', '%', '?', '#', '\0'])
        && path.split('/').all(|s| !matches!(s, "" | "." | ".."))
}

impl<'a> Package<'a> {
    pub(crate) fn open(file: &'a File) -> Result<Self> {
        Self::selected(file, |_| false)
    }
    pub(crate) fn contains(&self, name: &str) -> bool {
        self.entries.contains_key(name)
    }
    pub(crate) fn selected(mut file: &'a File, include: impl Fn(&str) -> bool) -> Result<Self> {
        let deadline = Instant::now() + Duration::from_secs(30);
        if expired(deadline) {
            return Err(LIMIT);
        }
        let limited = Cell::new(false);
        let failure = |_| if limited.get() { LIMIT } else { BAD };
        file.rewind().map_err(|_| BAD)?;
        let mut zip = ZipIterable::try_new(directory(file, deadline, &limited), Default::default())
            .map_err(failure)?
            .enforce_header_consistency(true);
        if zip.len() > MAX_ENTRIES {
            return Err(LIMIT);
        }
        let mut entries = HashMap::new();
        let mut names = HashSet::new();
        let mut budget = 8 * MIB;
        for item in zip.files().map_err(failure)? {
            if expired(deadline) {
                return Err(LIMIT);
            }
            let entry = item.map_err(failure)?;
            budget = budget
                .checked_sub(entry.name_raw().len() as u64)
                .ok_or(LIMIT)?;
            let name = std::str::from_utf8(entry.name_raw()).map_err(|_| BAD)?;
            if !safe(name.strip_suffix('/').unwrap_or(name))
                || !names.insert(name.to_ascii_lowercase())
            {
                return Err(BAD);
            }
            if entry.is_file()
                && (name.ends_with(".xml")
                    || name.ends_with(".rels")
                    || include(name)
                    || name.starts_with("ppt/media/")
                    || name == "Contents/content.hpf")
            {
                entries.insert(name.to_owned(), entry);
            }
        }
        if limited.get() || expired(deadline) {
            return Err(LIMIT);
        }
        Ok(Self {
            entries,
            file: BufReader::new(file),
            remaining: 256 * MIB,
            compressed: 256 * MIB,
            deadline,
        })
    }

    pub(crate) fn read(
        &mut self,
        path: &str,
        parse: impl FnOnce(&mut dyn Read, Instant) -> Result<()>,
    ) -> Result<()> {
        if expired(self.deadline) {
            return Err(LIMIT);
        }
        let entry = self.entries.remove(path).ok_or(BAD)?;
        if entry.encrypted() {
            return Err("encrypted");
        }
        let size = entry.size();
        if size > 64 * MIB || entry.compressed_size() > 65 * MIB {
            return Err(LIMIT);
        }
        self.remaining = self.remaining.checked_sub(size).ok_or(LIMIT)?;
        self.compressed = self
            .compressed
            .checked_sub(entry.compressed_size())
            .ok_or(LIMIT)?;
        let limited = Cell::new(false);
        let mut reader = part(&mut self.file, self.deadline, &limited);
        let mut input = entry
            .with_reader(&mut reader, Default::default())
            .map_err(|_| if limited.get() { LIMIT } else { BAD })?
            .take(size + 1);

        let result = parse(&mut input, self.deadline);
        if limited.get() || expired(self.deadline) {
            return Err(LIMIT);
        }
        result?;
        if input.limit() != 1 {
            return Err(BAD);
        }
        Ok(())
    }
}
pub(crate) fn get(e: &BytesStart<'_>, key: &str) -> Result<String> {
    let mut value = None;
    for attr in e.attributes() {
        let attr = attr.map_err(|_| BAD)?;
        if attr.key.as_ref() == key {
            let v = attr
                .normalized_value(XmlVersion::Explicit1_0)
                .map_err(|_| BAD)?;
            if v.is_empty() || v.len() > 2048 {
                return Err(BAD);
            }
            value = Some(v.into_owned());
        }
    }
    value.ok_or(BAD)
}

#[cfg(test)]
mod limits {
    use super::*;
    use std::sync::{Arc, atomic::AtomicBool};

    #[test]
    fn cancellation_precedes_format_errors_and_is_scoped() {
        let file = tempfile::tempfile().unwrap();
        crate::reader::with_cancellation(&Arc::new(AtomicBool::new(true)), || {
            assert_eq!(
                crate::docx::read_docx(&file).unwrap_err(),
                crate::docx::Fault::Limited
            );
            assert_eq!(crate::hwpx::read_hwpx(&file).unwrap_err(), LIMIT);
        });
        assert_eq!(
            crate::docx::read_docx(&file).unwrap_err(),
            crate::docx::Fault::Damaged
        );
        assert_eq!(crate::hwpx::read_hwpx(&file).unwrap_err(), BAD);
    }

    #[test]
    fn directory_seeks_do_not_renew_the_read_budget() {
        let file = tempfile::tempfile().unwrap();
        file.set_len(8 * MIB).unwrap();
        let limited = Cell::new(false);
        let mut input = directory(&file, Instant::now() + Duration::from_secs(30), &limited);
        let mut block = [0; 8192];
        for _ in 0..1024 {
            input.rewind().unwrap();
            input.read_exact(&mut block).unwrap();
        }
        assert!(!limited.get());
        input.rewind().unwrap();
        assert!(input.read_exact(&mut block).is_err());
        assert!(limited.get());
    }

    #[test]
    fn oversized_single_event_stops_before_consuming_the_tail() {
        let mut source = b"<root><!--".as_slice().chain(io::repeat(b'x'));
        let limited = Cell::new(false);
        let mut xml = xml_reader(
            (&mut source).take(2 * EVENT_BYTES),
            Instant::now() + Duration::from_secs(30),
            &limited,
        );
        let mut buf = Vec::new();
        assert!(matches!(event(&mut xml, &mut buf), Ok(Event::Start(_))));
        assert_eq!(event(&mut xml, &mut buf).unwrap_err(), LIMIT);
        assert!(buf.len() <= EVENT_BYTES as usize);
        assert!(xml.get_mut().get_mut().source.limit() >= EVENT_BYTES - 6);
    }

    #[test]
    fn cancellation_during_a_token_stops_the_next_fill() {
        use std::sync::atomic::Ordering;
        struct Cancel(Arc<AtomicBool>);
        impl Read for Cancel {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                assert!(!self.0.swap(true, Ordering::Release));
                buf.fill(b'x');
                Ok(buf.len())
            }
        }
        let stop = Arc::new(AtomicBool::new(false));
        crate::reader::with_cancellation(&stop, || {
            let limited = Cell::new(false);
            let mut xml = xml_reader(
                Cancel(stop.clone()),
                Instant::now() + Duration::from_secs(30),
                &limited,
            );
            assert_eq!(event(&mut xml, &mut Vec::new()).unwrap_err(), LIMIT);
            assert!(stop.load(Ordering::Acquire));
        });
    }

    #[test]
    fn oversized_inflated_comments_are_limited_in_both_direct_routes() {
        use std::io::Write;
        use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};
        let mut archive = ZipWriter::new(tempfile::tempfile().unwrap());
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for name in [
            "[Content_Types].xml",
            "_rels/.rels",
            "word/document.xml",
            "Contents/content.hpf",
        ] {
            archive.start_file(name, options).unwrap();
            if matches!(name, "[Content_Types].xml" | "Contents/content.hpf") {
                archive.write_all(b"<!--").unwrap();
                io::copy(&mut io::repeat(b'x').take(EVENT_BYTES + 1), &mut archive).unwrap();
                archive.write_all(b"-->").unwrap();
            }
        }
        let file = archive.finish().unwrap();
        assert!(file.metadata().unwrap().len() < MIB);
        assert_eq!(
            crate::docx::read_docx(&file).unwrap_err(),
            crate::docx::Fault::Limited
        );
        assert_eq!(crate::hwpx::read_hwpx(&file).unwrap_err(), LIMIT);
    }
}
