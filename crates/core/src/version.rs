//! Preserve a version even when a content measurement is unavailable.
use crate::{
    probe::{Probe, version_probe},
    reader::{self, ReaderJob},
    registry::{ReaderRoute, format, reader_route},
    scope::Opened,
};
use serde_json::{Value, json};
use std::{fs::File, path::Path};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

type Analysis = (Value, Option<Vec<[u8; 32]>>);
// Preserve the exact handle, original hash and reader across scheduler ticks.
// The child and this owner never read from their shared file offset concurrently.
pub(crate) struct Candidate {
    pub opened: Opened,
    pub hash: String,
    pub version: Version,
}
impl Candidate {
    pub fn ready(&self) -> bool {
        self.version.reader.as_ref().is_none_or(ReaderJob::ready)
    }
}

pub(crate) struct Version {
    pub(crate) extra: crate::store::detail::Extras,
    reader: Option<ReaderJob>,
    prepared: Option<Result<reader::Basis, &'static str>>,
    pub format: &'static str,
    #[cfg(any(windows, target_os = "macos"))]
    pub(crate) header_only: bool,
    uncertain: bool,
    reason: &'static str,
}

impl Version {
    pub fn inspect(path: &Path, file: &File) -> Result<Self, &'static str> {
        let format = format(path).ok_or("unsupported")?;
        let (check, _header_only) = version_probe(file, format);
        let (uncertain, reason) = match check {
            Probe::Mismatch => return Err("mismatch"),
            Probe::Damaged => return Err("damaged"),
            // RPP's identifying token was read before the bounded block scan.
            Probe::Limited if format == "rpp" => (true, "limited"),
            Probe::Limited => return Err("limited"),
            Probe::Unconfirmed => (true, "unsupported"),
            Probe::Matched => (false, "unsupported"),
        };
        Ok(Self {
            extra: Default::default(),
            format,
            reader: None,
            prepared: None,
            reason,
            #[cfg(any(windows, target_os = "macos"))]
            header_only: _header_only,
            uncertain,
        })
    }
    /// Keep a content-free version when a known document exceeds parser limits.
    pub fn document(&mut self, file: &File) -> Result<Option<crate::docx::Snapshot>, &'static str> {
        self.document_layout(file, None)
    }
    pub fn document_layout(
        &mut self,
        file: &File,
        layout: Option<&mut reader::details::Layout>,
    ) -> Result<Option<crate::docx::Snapshot>, &'static str> {
        use crate::docx::Fault;
        if reader_route(self.format) != Some(ReaderRoute::DirectDocx) {
            return Ok(None);
        }
        match crate::docx::with_layout(file, layout) {
            Ok(snapshot) => return Ok(Some(snapshot)),
            Err(Fault::Limited) if !self.uncertain => self.reason = "limited",
            Err(Fault::Encrypted) => self.reason = "encrypted",
            Err(Fault::Damaged) => return Err("damaged"),
            Err(_) => return Err("unsupported"),
        }
        Ok(None)
    }
    pub(crate) fn read_reserved(
        &mut self,
        file: &File,
        stop: &std::sync::atomic::AtomicBool,
        slot: &reader::Slot,
    ) {
        if !self.uncertain && matches!(reader_route(self.format), Some(ReaderRoute::Bounded(_))) {
            self.prepared = Some(reader::analyze_reserved(self.format, file, stop, slot));
        }
    }
    pub(crate) fn schedule(&mut self, file: &File) -> Result<bool, &'static str> {
        if self.uncertain || !reader::background(self.format) {
            return Ok(false);
        }
        match ReaderJob::launch(self.format, file) {
            Ok(job) => self.reader = Some(job),
            Err("reader_busy") => return Err("reader_busy"),
            // Preserve the version with unknown metrics on launch failure.
            Err(_) => return Ok(false),
        }
        Ok(true)
    }
    pub(crate) fn analyze(
        &mut self,
        file: &File,
        key: &[u8; 32],
        source: &str,
        state: &str,
        previous: Option<&[[u8; 32]]>,
    ) -> Result<Analysis, &'static str> {
        let mut record = self.record(source, state)?;
        let route = reader_route(self.format).ok_or("unsupported")?;
        if self.uncertain || matches!(route, ReaderRoute::DirectDocx | ReaderRoute::VersionOnly) {
            return Ok((record, None));
        }
        let obs = &mut record["observation"];
        if route == ReaderRoute::DirectHwpx {
            let (count, blocks) = match crate::hwpx::capture(file, key, &mut self.extra) {
                Ok(data) => data,
                Err(reason) => {
                    obs["limits"][0] = json!(reason);
                    return Ok((record, None));
                }
            };
            let mut limits = obs["limits"].take().as_array().cloned().unwrap_or_default();
            limits.retain(|v| v != "unsupported");
            if let Some(change) = previous.and_then(|old| crate::hwpx::compare(old, &blocks)) {
                obs["changes"] = change;
                limits.push(json!("local_comparison"));
            } else {
                obs["metrics"] = json!({"characters":count});
                if state == "changed" {
                    limits.push(json!("missing_basis"))
                }
            }
            obs["limits"] = json!(limits);
            return Ok((record, Some(blocks)));
        }
        let mut basis = match self
            .prepared
            .take()
            .unwrap_or_else(|| reader::analyze(self.format, file, self.reader.take()))
        {
            Ok(data) => data,
            Err(reason) => {
                obs["limits"][0] = json!(reason);
                return Ok((record, None));
            }
        };
        basis.prepare_cache(key, source != "historical_import");
        self.extra.layers = basis.take_layers();
        if let reader::Basis::Psd(p) = &basis
            && let Some((w, h, d)) = p.rgb
            && let Some(profile) = p.profile
        {
            use sha2::{Digest, Sha256};
            self.extra.pixels = Some(
                Sha256::new()
                    .chain_update(w.to_be_bytes())
                    .chain_update(h.to_be_bytes())
                    .chain_update(profile)
                    .chain_update(d)
                    .finalize()
                    .into(),
            );
        }
        let (changes, local_changes) = previous
            .map(|old| basis.compare_detail(old, &mut self.extra))
            .unwrap_or_default();
        self.extra.legacy = local_changes;
        let mut limits = obs["limits"].take().as_array().cloned().unwrap_or_default();
        limits.retain(|v| v != "unsupported");
        if let Some(delta) = changes {
            limits.push(json!("local_comparison"));
            if self.format == "psd" && delta.get("mask_changed").is_none() {
                limits.push(json!("unavailable"))
            }
            obs["changes"] = delta;
        } else if state == "changed" {
            limits.push(json!("missing_basis"));
        }
        if (self.format == "kra" || obs.get("changes").is_none())
            && let Some(metrics) = basis.metrics()
        {
            obs["metrics"] = metrics
        }
        if self.format == "kra"
            && (obs.get("metrics").is_none()
                || matches!(&basis,reader::Basis::Kra(k) if k.composite.is_none()))
        {
            limits.push(json!("unavailable"));
        }
        let blocks = basis.encode().ok();
        if blocks.is_none() {
            limits.push(json!("limited"))
        }
        obs["limits"] = json!(limits);
        Ok((record, blocks))
    }
    pub fn record(&self, source: &str, state: &str) -> Result<Value, &'static str> {
        let mut limits = vec![self.reason];
        if self.uncertain {
            limits.push("format_unconfirmed")
        }
        if state == "baseline" {
            limits.push("baseline")
        }
        if state == "standalone" {
            limits.push("unordered")
        }
        if source == "rescan" && state == "changed" {
            limits.push("gap")
        }
        let format = self.format;
        let mut record = json!({"schema_version":"1.0","analyzer":{"id":format!("hhh.{format}"),"version":"1.0.0"},
           "observation":{"format":format,"state":state,"source":source,"limits":limits}});
        record[if source == "local_snapshot" {
            "observed_at"
        } else {
            "analyzed_at"
        }] = json!(
            OffsetDateTime::now_local()
                .unwrap_or_else(|_| OffsetDateTime::now_utc())
                .format(&Rfc3339)
                .map_err(|_| "clock")?
        );
        Ok(record)
    }
}
