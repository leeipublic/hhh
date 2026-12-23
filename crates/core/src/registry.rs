//! The local discovery list is independent of the public measurement schema.
//! The six version-only formats never acquire a structural reader by default.
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReaderRoute {
    DirectDocx,
    DirectHwpx,
    Bounded(ChildReader),
    VersionOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildReader {
    Psd,
    Kra,
    Xlsx,
    Pptx,
    Tscn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatRule {
    pub route: ReaderRoute,
    pub extension: &'static str,
    pub version_only: bool,
}

const fn rule(extension: &'static str, route: ReaderRoute) -> FormatRule {
    FormatRule {
        extension,
        route,
        version_only: matches!(route, ReaderRoute::VersionOnly),
    }
}

const SUPPORTED: &[FormatRule] = &[
    rule("docx", ReaderRoute::DirectDocx),
    rule("hwpx", ReaderRoute::DirectHwpx),
    rule("psd", ReaderRoute::Bounded(ChildReader::Psd)),
    rule("kra", ReaderRoute::Bounded(ChildReader::Kra)),
    rule("xlsx", ReaderRoute::Bounded(ChildReader::Xlsx)),
    rule("pptx", ReaderRoute::Bounded(ChildReader::Pptx)),
    rule("tscn", ReaderRoute::Bounded(ChildReader::Tscn)),
    rule("ai", ReaderRoute::VersionOnly),
    rule("clip", ReaderRoute::VersionOnly),
    rule("dwg", ReaderRoute::VersionOnly),
    rule("blend", ReaderRoute::VersionOnly),
    rule("prproj", ReaderRoute::VersionOnly),
    rule("rpp", ReaderRoute::VersionOnly),
];

pub(crate) fn version_only(ext: &str) -> bool {
    reader_route(ext) == Some(ReaderRoute::VersionOnly)
}
pub fn supported_formats() -> &'static [FormatRule] {
    SUPPORTED
}

/// Extension selection only. The scope must also authorize the path and
/// exclude backups before the caller opens a file for signature checks.
pub fn format(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?;
    SUPPORTED
        .iter()
        .find(|rule| rule.extension.eq_ignore_ascii_case(extension))
        .map(|rule| rule.extension)
}

/// Internal callers pass the canonical extension returned by format().
pub fn reader_route(format: &str) -> Option<ReaderRoute> {
    SUPPORTED
        .iter()
        .find(|rule| rule.extension == format)
        .map(|rule| rule.route)
}

/// Experimental local-only formats. They stay "other files" for discovery,
/// records, exports and publication. A project opts in per format before any
/// of them is read beyond the other-file fingerprint.
const LOCAL: &[&str] = &[
    "txt", "md", "png", "svg", "cmc", "ase", "aseprite", "ora", "sketch", "hwp", "gd", "tres",
];

pub(crate) fn structured(ext: &str) -> bool {
    matches!(
        ext,
        "cmc" | "ase" | "aseprite" | "ora" | "sketch" | "hwp" | "gd" | "tres"
    )
}
pub fn local_formats() -> &'static [&'static str] {
    LOCAL
}

/// Extension selection only, like [`format`]. Never true for a supported format.
pub fn local_format(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?;
    if ["gd", "tres"]
        .iter()
        .any(|ext| extension.eq_ignore_ascii_case(ext))
        && path.components().any(|c| {
            [".godot", "addons", ".import"]
                .iter()
                .any(|name| c.as_os_str().eq_ignore_ascii_case(name))
        })
    {
        return None;
    }
    LOCAL
        .iter()
        .find(|name| name.eq_ignore_ascii_case(extension))
        .copied()
}
