//! In-memory, per-grant comparison only. A link is evidence, never a commit instruction.
use crate::scope::Scope;
use notify::{
    Event, EventKind,
    event::{ModifyKind, RenameMode},
};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

pub(crate) const MAX_PATHS: usize = 64;

pub(crate) fn incomplete(event: &Event) -> bool {
    event.need_rescan()
        || event.paths.is_empty()
        || event.paths.len() > MAX_PATHS
        || matches!(
            event.kind,
            EventKind::Modify(ModifyKind::Name(RenameMode::Both))
        ) && event.paths.len() != 2
}

#[derive(Debug)]
pub struct Hint {
    pub seq: u64,
    pub received: Instant,
    pub cookie: Option<usize>,
    pub rename: Option<RenameMode>,
    // notify supplies no OS timestamp. Do not substitute wall clock or mtime.
    pub os_time: Option<std::time::SystemTime>,
    pub parent: Option<String>,
    pub from_seq: Option<u64>,
    pub gap: bool,
}
struct Source {
    at: Instant,
    // A second From poisons this cookie across the whole grant.
    parent_and_seq: Option<(String, u64)>,
}
#[derive(Default)]
pub struct Hints {
    grant: std::sync::Weak<()>,
    seq: u64,
    // No names, absolute paths or temporary content.
    sources: HashMap<usize, Source>,
}
impl Hints {
    fn next(&mut self, received: Instant) -> Hint {
        self.seq += 1;
        Hint {
            seq: self.seq,
            received,
            cookie: None,
            rename: None,
            os_time: None,
            parent: None,
            from_seq: None,
            gap: false,
        }
    }
    pub fn gap(&mut self, now: Instant) -> Hint {
        self.sources.clear();
        Hint {
            gap: true,
            ..self.next(now)
        }
    }
    pub fn normalize(&mut self, scope: &Scope, event: &Event, now: Instant) -> Vec<Hint> {
        let token = std::sync::Arc::downgrade(&scope.grant_token);
        if !self.grant.ptr_eq(&token) {
            self.sources.clear();
            self.grant = token;
        }
        if incomplete(event) {
            return vec![self.gap(now)];
        }
        self.sources.retain(|_, src| {
            now.checked_duration_since(src.at)
                .is_some_and(|d| d < Duration::from_secs(1))
        });
        let mode = match event.kind {
            EventKind::Modify(ModifyKind::Name(m)) => Some(m),
            _ => None,
        };
        let cookie = event.tracker();
        // Consume a cookie even for excluded or malformed endpoints. Do not
        // retain an endpoint from another parent for a subsequent To.
        let prior = cookie.and_then(|c| self.sources.remove(&c));
        let mut out = Vec::new();
        for (i, path) in event.paths.iter().enumerate() {
            if scope.approved(path).is_err() {
                continue;
            }
            let mut h = self.next(now);
            h.cookie = cookie;
            h.rename = match (mode, event.paths.len(), i) {
                (Some(RenameMode::Both), 2, 0) => Some(RenameMode::From),
                (Some(RenameMode::Both), 2, 1) => Some(RenameMode::To),
                _ => mode,
            };
            h.parent = scope.parent_identity(path).ok();
            out.push(h);
        }
        match (mode, cookie, event.paths.len(), out.as_mut_slice()) {
            (Some(RenameMode::From), Some(c), 1, [h]) => {
                if self.sources.len() >= 4096 {
                    return vec![self.gap(now)];
                }
                let parent_and_seq = h
                    .parent
                    .clone()
                    .filter(|_| prior.is_none())
                    .map(|p| (p, h.seq));
                self.sources.insert(
                    c,
                    Source {
                        at: now,
                        parent_and_seq,
                    },
                );
            }
            (Some(RenameMode::To), Some(_), 1, [h]) => {
                if let Some((p, seq)) = prior.and_then(|s| s.parent_and_seq)
                    && h.parent.as_ref() == Some(&p)
                {
                    h.from_seq = Some(seq);
                }
            }
            (Some(RenameMode::Both), _, 2, [a, b])
                if prior.is_none()
                    && event.paths[0] != event.paths[1]
                    && a.parent.is_some()
                    && a.parent == b.parent =>
            {
                b.from_seq = Some(a.seq);
            }
            _ => {}
        }
        out
    }
}
