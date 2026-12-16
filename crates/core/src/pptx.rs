//! Count presentation list entries independent of order and visibility.
//! https://learn.microsoft.com/en-us/office/open-xml/presentation/how-to-retrieve-the-number-of-slides-in-a-presentation-document
use crate::office::{Format, Part, read};
use std::fs::File;

pub fn read_pptx(file: &File) -> Result<u32, &'static str> {
    read(file, &FORMAT)
}
pub(crate) const FORMAT: Format = Format {
    main: "ppt/presentation.xml",
    root: "presentation",
    list: "sldIdLst",
    item: "sldId",
    number: "id",
    namespace: [
        "http://schemas.openxmlformats.org/presentationml/2006/main",
        "http://purl.oclc.org/ooxml/presentationml/main",
    ],
    media: "presentationml",
    kind: "presentation",
    allow_empty: true,
    parts: &[Part {
        role: "slide",
        root: "sld",
        count: true,
    }],
};
