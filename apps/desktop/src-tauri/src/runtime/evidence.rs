//! How a save came about, judged only from what this device observed. Never
//! stored: it is worked out again from the history, the work journal and the
//! app recording each time it is asked for.
//!
//! Nothing here needs an account or a network. A save is `Direct` only when
//! this device watched the file change during a work session that recorded
//! apps with the person's consent, and an app on this device was in front at
//! that moment. It is `External` when the change was not written while this
//! device recorded it: a rescan found it, or it arrived while the device was
//! locked, asleep or switched to another user (a sync client, a shared
//! folder). Anything else, a corrected history, two saves that continue the
//! same earlier save, or a session without app recording, is `Unknown`.
use super::*;
use crate::app_sessions::store::Record;
use hhh_core::app_session::Reason;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Evidence {
    Direct,
    External,
    Unknown,
}
impl Evidence {
    // Only another edition and the tests read it.
    #[allow(dead_code)]
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::External => "external",
            Self::Unknown => "unknown",
        }
    }
}

/// A save joins its session only after the file settled (`settle.rs`), so
/// the app that wrote it may have left the front just before.
const SETTLE_MS: u64 = 3_000;

/// The decision for `row`, given the other rows of its project and the app
/// recording of the session it belongs to, if any.
pub(super) fn judge(row: &Value, rows: &[Value], record: Option<&Record>) -> Evidence {
    if row.get("correction").is_some() {
        return Evidence::Unknown;
    }
    match row["record"]["observation"]["source"].as_str() {
        Some("local_snapshot") => {}
        Some("rescan") => return Evidence::External,
        _ => return Evidence::Unknown,
    }
    let id = row["id"].as_i64();
    // Two saves that both continue the same earlier save were edited side
    // by side; this device cannot tell whose is whose.
    if let Some(previous) = row["previous"].as_i64()
        && rows
            .iter()
            .any(|r| r["id"].as_i64() != id && r["previous"].as_i64() == Some(previous))
    {
        return Evidence::Unknown;
    }
    let Some((record, id)) = record.zip(id) else {
        return Evidence::Unknown;
    };
    let Some(&at) = record.links.get(&id) else {
        return Evidence::Unknown;
    };
    let summary = &record.summary;
    let in_front = summary.apps.values().any(|app| {
        app.foreground
            .iter()
            .any(|&(from, to)| from <= at && at < to.saturating_add(SETTLE_MS))
    });
    if in_front {
        return Evidence::Direct;
    }
    let away = summary.gaps.iter().any(|g| {
        matches!(g.reason, Reason::Locked | Reason::Sleep | Reason::Session)
            && g.from_ms <= at
            && g.to_ms.is_none_or(|to| at < to)
    });
    if away {
        Evidence::External
    } else {
        Evidence::Unknown
    }
}

impl Projects {
    /// The evidence of one save of `project`, as the row reads now. Another
    /// edition asks it before sharing a save; nothing persists it.
    #[allow(dead_code)]
    pub(crate) fn save_evidence(&self, project: &str, row: &Value) -> Evidence {
        let Some(p) = self.items.iter().find(|p| p.view.id == project) else {
            return Evidence::Unknown;
        };
        let id = row["id"].as_i64();
        let session = self
            .journal
            .active
            .values()
            .chain(self.journal.history.iter())
            .find(|s| s.project == project && id.is_some_and(|id| s.rows.contains(&id)));
        // Only a session that recorded apps with consent, and only its sealed
        // records: a running capture is not final yet.
        let record = session.filter(|s| s.apps).and_then(|s| {
            let store = self.sessions.existing()?;
            s.captures
                .iter()
                .filter_map(|c| store.verified(c).ok())
                .find(|r| id.is_some_and(|id| r.links.contains_key(&id)))
        });
        judge(row, &p.view.rows, record.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hhh_core::app_session::{Channel, Gap, Row};
    use serde_json::json;

    fn save(id: i64, source: &str, previous: Option<i64>) -> Value {
        json!({"id":id,"relative":"chapter.docx","previous":previous,
            "record":{"observed_at":"2026-12-14T09:00:00+07:00",
            "observation":{"format":"docx","source":source,"state":"changed"}}})
    }
    fn record(
        links: &[(i64, u64)],
        front: &[(u64, u64)],
        gaps: &[(u64, Option<u64>, Reason)],
    ) -> Record {
        let mut r = Record {
            links: links.iter().copied().collect(),
            ..Default::default()
        };
        r.summary.apps.insert(
            1,
            Row {
                running: vec![(0, 100_000)],
                foreground: front.to_vec(),
            },
        );
        r.summary.gaps = gaps
            .iter()
            .map(|&(from_ms, to_ms, reason)| Gap {
                from_ms,
                to_ms,
                channel: Channel::Both,
                reason,
            })
            .collect();
        r
    }

    #[test]
    fn a_save_written_while_an_app_was_in_front_is_direct() {
        let row = save(7, "local_snapshot", Some(6));
        let rows = [save(6, "local_snapshot", None), row.clone()];
        let r = record(&[(7, 10_000)], &[(9_000, 11_000)], &[]);
        assert_eq!(judge(&row, &rows, Some(&r)), Evidence::Direct);
        // The app left the front just before the save settled.
        let r = record(&[(7, 12_500)], &[(9_000, 11_000)], &[]);
        assert_eq!(judge(&row, &rows, Some(&r)), Evidence::Direct);
        assert_eq!(Evidence::Direct.as_str(), "direct");
    }

    #[test]
    fn a_save_that_arrived_while_the_device_was_away_or_found_on_rescan_is_external() {
        let row = save(7, "local_snapshot", None);
        for reason in [Reason::Locked, Reason::Sleep, Reason::Session] {
            let r = record(&[(7, 50_000)], &[(0, 10_000)], &[(40_000, None, reason)]);
            assert_eq!(judge(&row, &[], Some(&r)), Evidence::External, "{reason:?}");
        }
        let rescan = save(8, "rescan", None);
        assert_eq!(judge(&rescan, &[], None), Evidence::External);
        assert_eq!(Evidence::External.as_str(), "external");
    }

    #[test]
    fn without_app_evidence_or_with_overlapping_edits_it_is_unknown() {
        let row = save(7, "local_snapshot", Some(5));
        // No app recording, or the save is not linked to it.
        assert_eq!(judge(&row, &[], None), Evidence::Unknown);
        let r = record(&[(9, 10_000)], &[(0, 100_000)], &[]);
        assert_eq!(judge(&row, &[], Some(&r)), Evidence::Unknown);
        // Nothing in front and no reason to be away.
        let r = record(
            &[(7, 50_000)],
            &[(0, 10_000)],
            &[(40_000, Some(60_000), Reason::Lost)],
        );
        assert_eq!(judge(&row, &[], Some(&r)), Evidence::Unknown);
        // Another save continues the same earlier save: edited side by side.
        let r = record(&[(7, 10_000)], &[(0, 100_000)], &[]);
        let fork = [
            save(5, "local_snapshot", None),
            save(6, "local_snapshot", Some(5)),
            row.clone(),
        ];
        assert_eq!(judge(&row, &fork, Some(&r)), Evidence::Unknown);
        assert_eq!(judge(&row, &fork[..1], Some(&r)), Evidence::Direct);
        // A corrected history or an unknown source.
        let mut corrected = row.clone();
        corrected["correction"] = json!("linked");
        assert_eq!(judge(&corrected, &[], Some(&r)), Evidence::Unknown);
        let mut other = row.clone();
        other["record"]["observation"]["source"] = json!("import");
        assert_eq!(judge(&other, &[], Some(&r)), Evidence::Unknown);
        assert_eq!(Evidence::Unknown.as_str(), "unknown");
    }

    #[test]
    fn the_runtime_asks_the_journal_and_never_guesses_for_an_unknown_project() {
        let mut projects = Projects {
            items: vec![super::super::tests::example_project(PathBuf::new())],
            ..Default::default()
        };
        let row = save(7, "local_snapshot", None);
        assert_eq!(projects.save_evidence("other", &row), Evidence::Unknown);
        // A live save in a session that recorded no apps.
        let mut s = crate::journal::Session::new("selected", 1);
        s.rows.push(7);
        projects.journal.history.push(s);
        assert_eq!(projects.save_evidence("selected", &row), Evidence::Unknown);
        assert_eq!(
            projects.save_evidence("selected", &save(8, "rescan", None)),
            Evidence::External
        );
    }
}
