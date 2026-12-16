//! Count worksheet parts, including hidden ones but not chart sheets.
//! https://learn.microsoft.com/en-us/office/open-xml/spreadsheet/working-with-sheets
use crate::office::{Format, Part, read};
use std::fs::File;

pub fn read_xlsx(file: &File) -> Result<u32, &'static str> {
    read(file, &FORMAT)
}
pub(crate) const FORMAT: Format = Format {
    main: "xl/workbook.xml",
    root: "workbook",
    list: "sheets",
    item: "sheet",
    number: "sheetId",
    namespace: [
        "http://schemas.openxmlformats.org/spreadsheetml/2006/main",
        "http://purl.oclc.org/ooxml/spreadsheetml/main",
    ],
    media: "spreadsheetml",
    kind: "sheet",
    allow_empty: false,
    parts: &[
        Part {
            role: "worksheet",
            root: "worksheet",
            count: true,
        },
        Part {
            role: "chartsheet",
            root: "chartsheet",
            count: false,
        },
        Part {
            role: "dialogsheet",
            root: "dialogsheet",
            count: false,
        },
    ],
};
