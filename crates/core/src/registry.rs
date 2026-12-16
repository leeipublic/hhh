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
