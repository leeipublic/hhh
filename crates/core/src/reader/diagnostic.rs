//! Only this closed set of local measurements can cross into the dialog.
//! The public observation schema and comparison basis remain separate.
use super::{Deserialize, Result, Serialize, Value};
use std::collections::BTreeMap;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Report {
    format: String,
    bytes: u64,
    metrics: BTreeMap<String, u32>,
    limits: Vec<String>,
}

impl Report {
    pub(super) fn checked(self, format: &str, size: u64) -> Result<Value> {
        let (keys, reasons): (&[&str], &[&str]) = match format {
            "docx" | "hwpx" => (
                &["characters", "paragraphs"],
                &["limited", "paragraph_alignment_unavailable"],
            ),
            "xlsx" => (
                &["worksheets", "populated_cells", "formula_cells"],
                &["part_details_unavailable"],
            ),
            "pptx" => (&["slides"], &["part_details_unavailable"]),
            "psd" => (
                &["layers", "width", "height"],
                &["encoded_samples_only", "sample_comparison_unavailable"],
            ),
            "kra" => (
                &["editor_seconds", "width", "height"],
                &["encoded_samples_only", "sample_comparison_unavailable"],
            ),
            "tscn" => (
                &[
                    "nodes",
                    "labels",
                    "nodes_2d",
                    "instances",
                    "external_declarations",
                ],
                &[],
            ),
            "rpp" => (
                &["declared_tracks", "declared_items"],
                &["unsupported", "damaged", "limited"],
            ),
            "blend" => (
                &["object_blocks", "mesh_blocks", "vertices", "edges", "faces"],
                &["directory_unavailable"],
            ),
            "dwg" => (
                &[
                    "nonempty_sections",
                    "cad_lines",
                    "cad_circles",
                    "cad_arcs",
                    "cad_points",
                    "cad_inserts",
                    "cad_polylines",
                    "cad_texts",
                    "cad_mtexts",
                ],
                &["directory_unavailable"],
            ),
            "ai" => (
                &[
                    "ai_layers",
                    "ai_subpaths",
                    "pdf_streams",
                    "pages",
                    "painted_paths",
                    "line_segments",
                    "curve_segments",
                    "text_runs",
                    "fills",
                    "strokes",
                ],
                &[
                    "pdf_envelope_only",
                    "postscript_envelope_only",
                    "container_unavailable",
                ],
            ),
            "clip" => (
                &["layers", "layer_rows", "external_chunks"],
                &["clip_envelope_only", "container_unavailable"],
            ),
            "prproj" => (
                &[
                    "video_duration_ms",
                    "audio_duration_ms",
                    "timeline_video",
                    "timeline_audio",
                    "timeline_video_tracks",
                    "timeline_audio_tracks",
                    "video_elements",
                    "audio_elements",
                    "sequence_elements",
                ],
                &[
                    "project_xml_only",
                    "xml_size_limit",
                    "container_unavailable",
                ],
            ),
            _ => return Err("invalid"),
        };
        let m = &self.metrics;
        let has = |s: &str| self.limits.iter().any(|v| v == s);
        let extra = self.limits.len() - usize::from(has("format_unconfirmed"));
        let complete = m.len() == keys.len();
        let consistent = match format {
            "docx" | "hwpx" => {
                extra <= 1
                    && m.contains_key("characters")
                    && m["characters"] <= crate::text::MAX_GRAPHEMES as u32
                    && (has("limited") != m.contains_key("paragraphs"))
                    && m.get("paragraphs").is_none_or(|n| *n <= 10_000)
            }
            "xlsx" => {
                m.contains_key("worksheets") && if extra == 1 { m.len() == 1 } else { complete }
            }
            "pptx" => complete,
            "psd" | "kra" => {
                extra == 1
                    && (format != "psd" || m.contains_key("layers"))
                    && ["width", "height"].iter().all(|&key| match m.get(key) {
                        Some(n) => *n > 0 && has("encoded_samples_only"),
                        None => has("sample_comparison_unavailable"),
                    })
            }
            "tscn" => self.limits.is_empty() && complete,
            _ => {
                // Require a complete set from the matching reader, including
                // the older block/section-only reports. Unknown keys fail below.
                let measured = complete
                    || match format {
                        "ai" => {
                            let layers =
                                m.contains_key("ai_layers") && m.contains_key("ai_subpaths");
                            (layers
                                && (m.len() == 2
                                    || (m.len() == 3 && m.contains_key("pdf_streams"))))
                                || (!m.contains_key("ai_layers")
                                    && !m.contains_key("ai_subpaths")
                                    && m.len() == 8)
                        }
                        "dwg" => {
                            (m.len() == 1 && m.contains_key("nonempty_sections"))
                                || (!m.contains_key("nonempty_sections")
                                    && m.len() + 1 == keys.len())
                        }
                        "blend" => {
                            m.len() == 2
                                && m.contains_key("mesh_blocks")
                                && m.contains_key("object_blocks")
                        }
                        _ => false,
                    };
                has("format_unconfirmed")
                    && ((extra == 0 && measured) || (extra == 1 && m.is_empty()))
            }
        };
        if !consistent
            || self.format != format
            || size != self.bytes
            || size > super::details::input_limit(format)
            || m.iter()
                .any(|(k, v)| !keys.contains(&k.as_str()) || *v > i32::MAX as u32)
            || self.limits.windows(2).any(|p| p[0] >= p[1])
            || self
                .limits
                .iter()
                .any(|s| s != "format_unconfirmed" && !reasons.contains(&s.as_str()))
            || m.get("formula_cells") > m.get("populated_cells")
            || (format == "tscn"
                && (m.len() != keys.len()
                    || m["nodes"] == 0
                    || m["nodes"] > 10_000
                    || m["external_declarations"] > 10_000
                    || u64::from(m["instances"])
                        + u64::from(m["labels"])
                        + u64::from(m["nodes_2d"])
                        > u64::from(m["nodes"])))
        {
            return Err("invalid");
        }
        serde_json::to_value(self).map_err(|_| "invalid")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn unavailable_data_cannot_be_reported_as_a_measurement() {
        for (format, metrics, limits) in [
            (
                "rpp",
                json!({"declared_tracks":42}),
                json!(["damaged", "format_unconfirmed"]),
            ),
            (
                "psd",
                json!({"layers":1,"width":0,"height":0}),
                json!(["sample_comparison_unavailable"]),
            ),
            ("clip", json!({}), json!(["clip_envelope_only"])),
            (
                "xlsx",
                json!({"worksheets":1,"populated_cells":0}),
                json!(["part_details_unavailable"]),
            ),
        ] {
            let data = json!({"format":format,"bytes":64,"metrics":metrics,"limits":limits});
            assert!(
                serde_json::from_value::<Report>(data)
                    .unwrap()
                    .checked(format, 64)
                    .is_err()
            );
        }
    }

    #[test]
    fn reject_foreign_fields_units_and_inconsistent_counts() {
        let good = json!({"format":"xlsx","bytes":12,"metrics":{"worksheets":1,"populated_cells":2,"formula_cells":1},"limits":[]});
        let valid =
            |v| serde_json::from_value::<Report>(v).is_ok_and(|r| r.checked("xlsx", 12).is_ok());
        assert!(valid(good.clone()));
        for (key, value) in [
            ("format", json!("pptx")),
            ("bytes", json!(11)),
            ("path", json!("private")),
            ("metrics", json!({"slides":1})),
            ("metrics", json!({"worksheets":-1})),
            ("metrics", json!({"populated_cells":0,"formula_cells":1})),
            ("metrics", json!({"worksheets":2147483648_u32})),
            ("metrics", json!({"worksheets":"private"})),
            ("limits", json!(["private"])),
            ("limits", json!(["encoded_samples_only"])),
            ("references", json!({"resolved":1})),
        ] {
            let mut bad = good.clone();
            bad[key] = value;
            assert!(!valid(bad));
        }
    }
}
