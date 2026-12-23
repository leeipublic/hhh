//! Experiment based on the publicly documented standalone CMC layout.
//! https://github.com/Aodaruma/clipfile-rs/blob/main/docs/format-analysis.md
//! Count tree references only. A path inside a CMC never authorizes a page.
use super::*;
use rusqlite::{Connection, limits::Limit};
use std::{collections::HashSet, io::Seek};

pub(super) fn read(mut file: &File, key: &Tag, sample: &mut Sample) -> Result<()> {
    let n = file.metadata().map_err(|_| BAD)?.len();
    if n > 32 * 1024 * 1024 {
        return Err(LIMIT);
    }
    if n < 512 {
        return Err(BAD);
    }
    file.rewind().map_err(|_| BAD)?;
    let db = database(file, n)?;
    let ordinary:i64=db.query_row("SELECT count(*) FROM sqlite_schema WHERE name IN ('Project','CanvasNode') AND type='table' AND rootpage>0",[],|r|r.get(0)).map_err(|_|BAD)?;
    if ordinary != 2 {
        return Err("unsupported");
    }
    let root: i64 = db
        .query_row(
            "SELECT ProjectRootCanvasNode FROM Project WHERE (SELECT count(*) FROM Project)=1",
            [],
            |r| r.get(0),
        )
        .map_err(|_| BAD)?;
    let mut stmt=db.prepare("SELECT MainId,Type,NextIndex,FirstChildIndex,SelectedIndex,LinkPath FROM CanvasNode LIMIT 10001").map_err(|_|BAD)?;
    let mut rows = stmt.query([]).map_err(|_| BAD)?;
    let mut nodes = BTreeMap::new();
    let mut names = HashSet::new();
    let mut refs = BTreeMap::new();
    while let Some(r) = rows.next().map_err(|_| BAD)? {
        if nodes.len() >= 10000 {
            return Err(LIMIT);
        }
        let field = |i: usize| r.get::<_, i64>(i).map_err(|_| BAD);
        let (id, kind, next, first, selected) =
            (field(0)?, field(1)?, field(2)?, field(3)?, field(4)?);
        let link: Option<String> = r.get(5).map_err(|_| BAD)?;
        if id <= 0
            || next < 0
            || first < 0
            || selected < 0
            || nodes.insert(id, (next, first, selected, kind)).is_some()
        {
            return Err(BAD);
        }
        if kind == 2 {
            let page = link
                .as_deref()
                .and_then(|s| s.strip_prefix(".:"))
                .ok_or("unsupported")?;
            if first != 0
                || page.len() > 255
                || !page.ends_with(".clip")
                || !crate::package::safe(page)
                || page.contains('/')
                || !names.insert(tag(key, 0, &page.to_lowercase()))
            {
                return Err(BAD);
            }
            refs.insert(id, tag(key, 0, &page.to_lowercase()));
        } else if link.as_ref().is_some_and(|s| !s.is_empty()) {
            return Err("unsupported");
        }
    }
    if nodes.get(&root).is_none_or(|v| v.0 != 0 || v.3 == 2) {
        return Err(BAD);
    }
    let mut seen = HashSet::new();
    let mut stack = vec![(root, 0)];
    let mut order = Vec::new();
    while let Some((id, depth)) = stack.pop() {
        let &(next, first, selected, kind) = nodes.get(&id).ok_or(BAD)?;
        if depth > 64 {
            return Err(LIMIT);
        }
        if !seen.insert(id) || selected != 0 && !nodes.contains_key(&selected) {
            return Err(BAD);
        }
        if next != 0 {
            stack.push((next, depth));
        }
        if first != 0 {
            stack.push((first, depth + 1));
        }
        if kind == 2 {
            order.push((id, *refs.get(&id).ok_or(BAD)?));
        }
    }
    if seen.len() != nodes.len() {
        return Err(BAD);
    }
    sample.counts.insert("page_links", order.len() as u64);
    sample.pages = Some(order);
    Ok(())
}

pub(in crate::reader::details) fn database(file: &File, n: u64) -> Result<Connection> {
    if !(512..=32 * 1024 * 1024).contains(&n) {
        return Err(LIMIT);
    }
    let mut db = Connection::open_in_memory().map_err(|_| "unavailable")?;
    db.deserialize_read_exact(rusqlite::MAIN_DB, file, n as usize, true)
        .map_err(|_| BAD)?;
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, 65536)
        .map_err(|_| BAD)?;
    db.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)
        .map_err(|_| BAD)?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; PRAGMA temp_store=MEMORY;")
        .map_err(|_| BAD)?;
    let mut steps = 0;
    db.progress_handler(
        1000,
        Some(move || {
            steps += 1;
            steps > 3000 || crate::reader::cancelled()
        }),
    )
    .map_err(|_| BAD)?;
    Ok(db)
}
