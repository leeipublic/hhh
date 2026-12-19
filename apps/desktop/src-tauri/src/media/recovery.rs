//! Reconciles a media store with its directory when it opens.
//!
//! The index is the truth: a blob exists once its row commits and not
//! before. On open, deletions a crash interrupted are finished, temporary
//! and unreferenced files are removed, and every indexed blob must be there
//! with its recorded size and an authentic header that matches its row.
//! Footage that fails becomes a `damaged` gap. Runs that were recording
//! become interrupted and never resume.

use super::clock::Span;
use super::run::GapReason;
use super::store::{Owner, Result, Step, Store, db, insert_gap, parse_segment, remove};
use rusqlite::params;
use std::collections::HashSet;
use std::fs;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Recovery {
    /// Deletions finished after a restart.
    pub deletions: usize,
    /// Temporary files of writes that never finished.
    pub partial: usize,
    /// Blobs written but never committed to the index.
    pub orphans: usize,
    /// Indexed blobs whose file is gone.
    pub missing: usize,
    /// Indexed blobs with the wrong size or a header that fails.
    pub damaged: usize,
    /// Runs that were still recording.
    pub interrupted: usize,
}

pub(super) fn recover(store: &mut Store) -> Result<Recovery> {
    let mut report = Recovery::default();
    let pending: Vec<(i64, String, Option<i64>)> = store.all(
        "SELECT id,work,track FROM media_deletion ORDER BY id",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    for (id, work, track) in pending {
        store.finish_deletion(id, &work, track)?;
        report.deletions += 1;
    }
    remove_strays(store, &mut report)?;
    check_segments(store, &mut report)?;
    check_outputs(store, &mut report)?;
    // Nothing records while a store opens: close what a crash left open
    // at its last committed footage.
    store
        .db
        .execute(
            "UPDATE media_track SET end_us=COALESCE(
               (SELECT MAX(s.end_us) FROM media_segment s WHERE s.track=media_track.id),
               start_us)
             WHERE end_us IS NULL",
            [],
        )
        .map_err(db)?;
    report.interrupted = store
        .db
        .execute(
            "UPDATE media_run SET state='interrupted' WHERE state='recording'",
            [],
        )
        .map_err(db)?;
    Ok(report)
}

/// Removes temporary files and blobs no row refers to. Files with other
/// names are left alone.
fn remove_strays(store: &Store, report: &mut Recovery) -> Result<()> {
    let known: HashSet<String> = store
        .all(
            "SELECT blob FROM media_segment UNION ALL SELECT blob FROM media_output",
            [],
            |r| r.get(0),
        )?
        .into_iter()
        .collect();
    for entry in fs::read_dir(&store.dir).map_err(|_| "storage")? {
        let entry = entry.map_err(|_| "storage")?;
        let name = entry.file_name();
        let Some((stem, ext)) = name.to_str().and_then(|name| name.split_once('.')) else {
            continue;
        };
        if store.blob_path(stem, ext).is_err() {
            continue;
        }
        match ext {
            "part" => {
                remove(&entry.path())?;
                report.partial += 1;
            }
            "blob" if !known.contains(stem) => {
                remove(&entry.path())?;
                report.orphans += 1;
            }
            _ => {}
        }
    }
    Ok(())
}

/// Keeps only segments whose blob is present, the recorded size and bound
/// to their own row. An I/O error that is not about the blob itself stops
/// recovery instead of discarding footage.
fn check_segments(store: &mut Store, report: &mut Recovery) -> Result<()> {
    type Row = (i64, i64, i64, i64, i64, i64, String, i64, i64);
    let segments: Vec<Row> = store.all(
        "SELECT s.id,s.track,s.generation,s.seq,s.start_us,s.end_us,s.blob,s.byte_len,t.run
         FROM media_segment s JOIN media_track t ON t.id=s.track ORDER BY s.id",
        [],
        |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
            ))
        },
    )?;
    for (id, track, generation, seq, start, end, name, len, run) in segments {
        let owner = Owner::Segment {
            track,
            generation: u64::try_from(generation).unwrap_or(0),
            seq: u64::try_from(seq).unwrap_or(0),
        };
        let span = Span::new(start, end);
        let checked = span.ok_or("damaged").and_then(|span| {
            let blob = store.open_blob(&name, owner, u64::try_from(len).unwrap_or(0))?;
            if parse_segment(&blob.body)?.span == span {
                Ok(())
            } else {
                Err("damaged")
            }
        });
        match checked {
            Ok(()) => continue,
            Err("missing") => report.missing += 1,
            Err("damaged") => report.damaged += 1,
            Err(err) => return Err(err),
        }
        let tx = store.db.transaction().map_err(db)?;
        if let Some(span) = span {
            insert_gap(&tx, run, Some(track), span, GapReason::Damaged)?;
        }
        tx.execute("DELETE FROM media_segment WHERE id=?1", [id])
            .map_err(db)?;
        tx.commit().map_err(db)?;
        store.remove_blob(&name)?;
    }
    Ok(())
}

/// A result that fails is dropped and the job pointing at it marked failed
/// in one commit, so a crash never leaves a ready job without a result; a
/// new render can replace it. The file goes last and an orphan is found again.
fn check_outputs(store: &mut Store, report: &mut Recovery) -> Result<()> {
    let outputs: Vec<(i64, i64, String, i64)> = store.all(
        "SELECT id,job,blob,byte_len FROM media_output ORDER BY id",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    for (id, job, name, len) in outputs {
        match store.open_blob(
            &name,
            Owner::Output { job },
            u64::try_from(len).unwrap_or(0),
        ) {
            Ok(_) => continue,
            Err("missing") => report.missing += 1,
            Err("damaged") => report.damaged += 1,
            Err(err) => return Err(err),
        }
        let tx = store.db.transaction().map_err(db)?;
        tx.execute(
            "UPDATE edit_job SET state='failed',output=NULL WHERE output=?1",
            params![id],
        )
        .map_err(db)?;
        tx.execute("DELETE FROM media_output WHERE id=?1", params![id])
            .map_err(db)?;
        tx.commit().map_err(db)?;
        store.step(Step::Committed)?;
        store.remove_blob(&name)?;
    }
    Ok(())
}
