use super::*;
use crate::{
    app_sessions::{projection::safe_name, store::Record},
    journal::{Phase, Session},
};
use hhh_core::report::{project_rows, validate_report};
use std::collections::BTreeMap;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Options {
    project_label: String,
    creator_label: String,
    locale: String,
    time_zone: String,
    zone_name: Option<String>,
    include_images: bool,
    include_apps: bool,
    show_app_names: bool,
}
impl Options {
    pub(super) fn validate(&self) -> Result<()> {
        let z = self.time_zone.as_bytes();
        if self.project_label.trim().is_empty()
            || [&self.project_label, &self.creator_label].iter().any(|s| {
                s.chars().count() > 80
                    || s.contains(['/', '\\'])
                    || s.chars().any(|c| {
                        c.is_control()
                            || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                    })
            })
            || !matches!(
                self.locale.as_str(),
                "en" | "ko" | "es" | "it" | "fr" | "ja" | "yue-Hant" | "zh-Hans"
            )
            || !matches!(
                z,
                [
                    b'+' | b'-',
                    b'0'..=b'1',
                    b'0'..=b'9',
                    b':',
                    b'0'..=b'5',
                    b'0'..=b'9'
                ]
            )
            || self.zone_name.as_ref().is_some_and(|n| {
                n.len() > 90
                    || n.is_empty()
                    || n.starts_with('/')
                    || n.contains("..")
                    || !n
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"/_+-".contains(&c))
            })
            || self.show_app_names && !self.include_apps
        {
            return Err("report_invalid");
        }
        Ok(())
    }
}

#[derive(Default)]
struct Timeline {
    sessions: Vec<Value>,
    intervals: Vec<Value>,
    rows: BTreeMap<i64, String>,
    captures: BTreeMap<String, String>,
    media: Vec<(String, String)>,
    durations: [u64; 3],
}
fn timeline(work: &[Session]) -> Result<Timeline> {
    let mut t = Timeline::default();
    for s in work {
        let id = format!("S{:03}", t.sessions.len() + 1);
        t.media.push((s.id.clone(), id.clone()));
        t.sessions.push(json!({"id":id,"startMs":s.parts.first().ok_or("report_invalid")?.at,"endMs":s.last(),"endState":s.state}));
        for p in &s.parts {
            let i = match p.kind {
                Phase::Running => 0,
                Phase::Gap => 2,
                Phase::Manual | Phase::Auto => 1,
                _ => return Err("report_invalid"),
            };
            t.durations[i] = t.durations[i]
                .checked_add(p.to.checked_sub(p.at).ok_or("report_invalid")?)
                .ok_or("report_limit")?;
            t.intervals
                .push(json!({"sessionId":id,"startMs":p.at,"endMs":p.to,"kind":p.kind}));
        }
        for &r in &s.rows {
            t.rows.insert(r, id.clone());
        }
        for c in &s.captures {
            t.captures.insert(c.clone(), id.clone());
        }
    }
    Ok(t)
}
fn applications(
    captures: Vec<(String, Record)>,
    sessions: &BTreeMap<String, String>,
    names: bool,
) -> (Vec<Value>, Vec<Value>) {
    let mut apps = vec![];
    let mut intervals = vec![];
    let mut labels = BTreeMap::new();
    for (i, (key, record)) in captures.into_iter().enumerate() {
        let capture = format!("R{:03}", i + 1);
        let session = sessions.get(&key);
        let time = |offset| record.started_at.and_then(|t| t.checked_add(offset));
        for n in record.products.keys().chain(
            record
                .summary
                .apps
                .keys()
                .filter(|n| !record.products.contains_key(n)),
        ) {
            let empty = hhh_core::app_session::Row::default();
            let row = record.summary.apps.get(n).unwrap_or(&empty);
            let product = record.products.get(n);
            let identity = product
                .and_then(|p| p.product.as_ref())
                .map(|s| format!("p:{s}"))
                .unwrap_or_else(|| format!("{i}:{n}"));
            let id=labels.entry(identity).or_insert_with(||{
                let id=format!("A{:02}",apps.len()+1);
                let label=product.filter(|_|names).map(|p|safe_name(&p.name,*n));
                apps.push(json!({"id":id,"label":label,"labelMode":if label.is_some(){"name"}else{"masked"}}));
                id
            });
            for (kind, spans) in [("running", &row.running), ("foreground", &row.foreground)] {
                for &(a, b) in spans {
                    intervals.push(json!({"sessionId":session,"captureId":capture,"appId":id,"kind":kind,"startMs":time(a),"endMs":time(b),"reason":null}));
                }
            }
        }
        for g in record.summary.gaps {
            intervals.push(json!({"sessionId":session,"captureId":capture,"appId":null,"kind":"gap","startMs":time(g.from_ms),"endMs":g.to_ms.and_then(time),"reason":g.reason}));
        }
    }
    (apps, intervals)
}

pub(super) struct Guard {
    store: hhh_core::store::Store,
    generation: i64,
    captures: (u64, i64),
    revision: u64,
    media: u64,
    mode: String,
}
impl Guard {
    pub(super) fn finish(
        mut self,
        p: &mut crate::runtime::Projects,
        project: &str,
        save: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        if self.captures != p.store()?.report_generation()?
            || self.revision != p.journal.revision
            || self.mode != p.sessions.mode()
            || self.media != p.media.epoch(project)
        {
            return Err(STALE);
        }
        self.store.finish_report(self.generation, save)
    }
}
pub(super) fn collect(
    app: &AppHandle,
    job: &Job,
    destination: Option<PathBuf>,
) -> Result<(Vec<u8>, Value, Guard)> {
    let project = job.project.clone();
    let (store, db, work, captures, mode, revision, media, changes) =
        app.state::<Host>().call(move |p| {
            p.store()?;
            p.report_check(&project, destination.as_deref())?;
            let db = p.history_database(&project)?;
            let work: Vec<_> = p
                .journal
                .history
                .iter()
                .rev()
                .filter(|s| s.project == project)
                .cloned()
                .collect();
            let mode = p.sessions.mode().to_owned();
            let records = p.store()?;
            let changes = records.report_generation()?;
            let mut captures = vec![];
            for key in records.ids("sealed")?.into_iter().rev() {
                let r = records.verified(&key)?;
                if r.project == project {
                    captures.push((key, r))
                }
            }
            let store = p.album(&project, "image", hhh_core::vault::existing_project_key)?;
            Ok((
                store,
                db,
                work,
                captures,
                mode,
                p.journal.revision,
                p.media.epoch(&project),
                changes,
            ))
        })?;
    job.live()?;
    let o = &job.options;
    let h = store.report_history(o.include_images)?;
    let t = timeline(&work)?;
    let (files, mut events, indices, corrected) = project_rows(&h.rows, &t.rows)?;
    let mut scenes = vec![];
    let mut images = BTreeMap::new();
    for (scene, image) in h.scenes {
        job.live()?;
        let id = format!("C{:04}", scenes.len() + 1);
        let event = if let Some(n) = scene.version.and_then(|k| indices.get(&k)) {
            let e = &mut events[*n];
            e["sceneIds"]
                .as_array_mut()
                .ok_or("report_invalid")?
                .push(json!(id));
            Some(e["id"].clone())
        } else {
            None
        };
        if let Some(bytes) = image {
            images.insert(id.clone(), STANDARD.encode(bytes));
        }
        scenes.push(json!({"id":id,"eventId":event,"source":scene.source,"capturedDayUtc":(scene.date.len()==10).then_some(&scene.date),"capturedMs":hhh_core::report::instant(&scene.date),"imageStatus":if o.include_images{"included"}else{"hidden"}}));
    }
    if events.is_empty() && work.is_empty() && scenes.is_empty() && captures.is_empty() {
        return Err("report_empty");
    }
    let mut exceptions = vec![];
    let mut note = |kind: &str, count: usize, reason: &str| {
        if count > 0 {
            exceptions.push(json!({"kind":kind,"count":(reason!="unavailable").then_some(count),"reason":reason}));
        }
    };
    note("records", h.excluded, "excluded");
    note("records", corrected, "corrected");
    note("scenes", usize::from(h.warning), "unavailable");
    note("images", scenes.len() - images.len(), "hidden");
    let excluded_apps = if o.include_apps { 0 } else { captures.len() };
    let (apps, app_intervals) = if o.include_apps {
        applications(captures, &t.captures, o.show_app_names)
    } else {
        note("app_captures", captures.len(), "hidden");
        (vec![], vec![])
    };
    let service = app.state::<crate::media::service::Service>();
    let recordings = if service.running() {
        let id = job.project.clone();
        service.call_timeout(Duration::from_secs(30), move |m| {
            m.report_tracks(&id, &db, t.media, indices)
        })?
    } else {
        note("recordings", 1, "unavailable");
        vec![]
    };
    let unsupported = events
        .iter()
        .filter(|e| {
            e["limits"]
                .as_array()
                .is_some_and(|v| v.iter().any(|s| s == "unsupported"))
        })
        .count();
    note("records", unsupported, "unsupported");
    note(
        "intervals",
        t.intervals
            .iter()
            .chain(&app_intervals)
            .filter(|p| p["kind"] == "gap")
            .count(),
        "gap",
    );
    note(
        "recordings",
        recordings
            .iter()
            .filter(|v| {
                v["durationUs"].is_null() || v["gaps"].as_array().is_some_and(|v| !v.is_empty())
            })
            .count(),
        "gap",
    );
    let [work_ms, pause_ms, gap_ms] = t.durations;
    let totals = json!({"sessions":work.len(),"events":events.len(),"files":files.len(),"apps":apps.len(),"scenes":scenes.len(),"images":images.len(),"recordings":recordings.len(),"exceptions":exceptions.len(),"workMs":work_ms,"pauseMs":pause_ms,"gapMs":gap_ms,"excluded":h.excluded+corrected});
    let mut summary = totals.clone();
    summary["excludedApps"] = json!(excluded_apps);
    summary["unsupported"] = json!(
        events
            .iter()
            .filter(|e| e["limits"]
                .as_array()
                .is_some_and(|v| v.iter().any(|s| s == "unsupported")))
            .count()
    );
    summary["unavailableRecordings"] = json!(!service.running());
    summary["unavailableScenes"] = json!(h.warning);
    summary["corrected"] = json!(corrected);
    summary["pausedMs"] = json!(pause_ms);
    summary["cutoffMs"] = json!(job.cutoff);
    summary["maskedApps"] = json!(apps.iter().filter(|a| a["label"].is_null()).count());
    summary["gaps"] = json!(
        t.intervals
            .iter()
            .chain(&app_intervals)
            .filter(|p| p["kind"] == "gap")
            .count()
    );
    for (key, source) in [
        ("observed", "local_snapshot"),
        ("imported", "historical_import"),
        ("rescans", "rescan"),
    ] {
        summary[key] = json!(events.iter().filter(|e| e["source"] == source).count());
    }
    summary["firstMs"] = json!(
        events
            .iter()
            .filter_map(|e| e["observedMs"].as_u64())
            .chain(t.sessions.iter().filter_map(|s| s["startMs"].as_u64()))
            .min()
    );
    let report = json!({
        "schema":"project-report/1","reportId":job.id,"layoutVersion":"1","appVersion":env!("CARGO_PKG_VERSION"),
        "projectLabel":o.project_label,"creatorLabel":(!o.creator_label.is_empty()).then_some(&o.creator_label),
        "locale":o.locale,"timeZone":o.zone_name.as_ref().unwrap_or(&o.time_zone),"scope":if exceptions.is_empty(){"full"}else{"limited"},
        "cutoffMs":job.cutoff,"issuedMs":job.cutoff,"disclosures":{"includeImages":o.include_images,"includeApps":o.include_apps,"showAppNames":o.show_app_names},
        "totals":totals,"sessions":t.sessions,"intervals":t.intervals,"files":files,"events":events,"apps":apps,"appIntervals":app_intervals,"scenes":scenes,"recordings":recordings,"exceptions":exceptions
    });
    validate_report(&report)?;
    let bytes = serde_json::to_vec(&json!({"report":report,"images":images}))
        .map_err(|_| "report_invalid")?;
    // Include the capture policy in the lease but never in the document.
    summary["policy"] = json!([mode, h.policy]);
    Ok((
        bytes,
        summary,
        Guard {
            store,
            generation: h.generation,
            captures: changes,
            revision,
            media,
            mode,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sessions_include_zero_saves_and_separate_gaps() {
        let mut work = Session::new("private", 100);
        work.title = "private title".into();
        work.extend(200);
        work.interrupt(400);
        work.transition(Phase::Ended, 420).unwrap();
        let table = timeline(&[work]).unwrap();
        assert_eq!(table.durations, [100, 20, 200]);
        assert!(
            !json!([table.sessions, table.intervals])
                .to_string()
                .contains("private")
        );
    }
    #[test]
    fn accounts_are_masked_and_all_captures_survive() {
        let captures = (0..14)
            .map(|n| {
                let mut r = Record {
                    project: "private".into(),
                    started_at: Some(10),
                    ..Default::default()
                };
                r.summary
                    .apps
                    .entry(3)
                    .or_default()
                    .foreground
                    .push((20, 30));
                r.products.insert(
                    3,
                    crate::app_sessions::store::Product {
                        name: "private".into(),
                        product: Some("private.id".into()),
                        category: "private".into(),
                    },
                );
                (format!("private-{n}"), r)
            })
            .collect();
        let (apps, intervals) = applications(captures, &BTreeMap::new(), false);
        assert_eq!(apps.len(), 1);
        assert_eq!(intervals.len(), 14);
        assert_eq!(intervals[0]["startMs"], 30);
        assert!(!json!([apps, intervals]).to_string().contains("private"));
    }
}
