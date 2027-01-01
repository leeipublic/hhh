use super::*;
use crate::app_sessions::consent::Choice;
use crate::journal::Phase;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hhh_core::watch::FileOptions;
use serde::Deserialize;
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecordingOptions {
    pub apps: bool,
    pub other: bool,
    pub files: bool,
    pub images: bool,
    pub video: bool,
    pub mode: String,
    pub seconds: u8,
}

impl RecordingOptions {
    fn validate(&self) -> Result<()> {
        if !matches!(self.mode.as_str(), "smart" | "interval" | "normal")
            || !matches!(self.seconds, 1 | 2 | 5 | 10)
        {
            return Err("invalid");
        }
        Ok(())
    }
    pub(super) fn file_options(&self) -> FileOptions {
        FileOptions {
            other: self.other,
            files: self.files,
        }
    }
}

#[derive(Serialize, Clone, Debug)]
pub(crate) struct RecordingPreferences {
    pub revision: u64,
    pub saved: bool,
    #[serde(rename = "limitedApps")]
    pub limited_apps: bool,
    pub options: RecordingOptions,
    pub active: Option<RecordingOptions>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    schema: u8,
    consent_version: u8,
    generation: u64,
    folder: [u8; 32],
    consent: Vec<u8>,
    options: Option<RecordingOptions>,
}

struct Snapshot {
    key: String,
    previous: Option<Vec<u8>>,
    stored: Stored,
    view: RecordingPreferences,
}

#[derive(Clone)]
pub(crate) struct Approval {
    pub(super) window: Option<(String, u64)>,
    pub(super) owner: Option<String>,
    pub(super) account: String,
    pub(super) revision: u64,
    pub(super) scope: u64,
}

pub(super) type Owner = Box<dyn Fn() -> (String, String) + Send>;

pub(super) struct Undo {
    key: String,
    generation: u64,
    owner: Option<String>,
    choices: [u8; 32],
}

fn digest(value: &impl Serialize) -> Result<[u8; 32]> {
    Ok(Sha256::digest(serde_json::to_vec(value).map_err(|_| "storage")?).into())
}

impl Project {
    fn recording_defaults(&self) -> Result<(bool, u64, bool, [u8; 32])> {
        self.verified_scope()?;
        if let Some(t) = self.tracker.as_ref().or(self.index.warm.as_ref()) {
            return t.recording_defaults();
        }
        let key = existing_project_key(&self.db)?;
        self.check_folder_using(|_| Ok(key))?;
        let (other, selection) = hhh_core::store::catalog::recording_policy(&self.db, &key)?;
        let (files, generation) = Store::open(&self.db, &self.root, key)?.capture_policy()?;
        Ok((other, selection, files, generation))
    }
}

impl Projects {
    pub(crate) fn set_recording_owner(&mut self, owner: Owner) {
        self.recording_owner = Some(owner);
    }

    fn owner_stamp(&self, account: &str) -> Result<Option<String>> {
        match self.recording_owner.as_ref().map(|read| read()) {
            Some((current, owner)) if current == account => Ok(Some(owner)),
            Some(_) => Err("stale"),
            None => Ok(None),
        }
    }

    fn preference_snapshot(&mut self, id: &str, account: &str) -> Result<Snapshot> {
        let key = URL_SAFE_NO_PAD.encode(digest(&(id, account))?);
        let store = self.store()?;
        let previous = store.recording_choice(&key)?;
        let consent = store.recording_consent()?;
        let p = self
            .items
            .iter()
            .find(|p| p.view.id == id)
            .ok_or("unknown_project")?;
        let (other, selection, files, policy) = p.recording_defaults()?;
        let folder = digest(&(&p.identity, &p.canonical, &p.exclusions, selection, policy))?;
        let mode = self.sessions.mode();
        let available = self.sessions.available();
        let mut stored = Stored {
            schema: 1,
            consent_version: 1,
            generation: 0,
            folder,
            consent,
            options: None,
        };
        let mut limited_apps = false;
        if let Some(bytes) = previous.as_ref() {
            let saved: Stored = serde_json::from_slice(bytes).map_err(|_| "damaged")?;
            if saved.schema != stored.schema || saved.consent_version != stored.consent_version {
                return Err("consent_changed");
            }
            stored.generation = saved.generation;
            if saved.folder == folder
                && let Some(mut options) = saved.options
            {
                options.validate()?;
                // A saved opt-in that is no longer valid must be reviewed
                // even though the effective checkbox is now off.
                limited_apps = options.apps
                    && (saved.consent != stored.consent || mode == "never" || !available);
                if limited_apps {
                    options.apps = false;
                }
                stored.options = Some(options);
            }
        }
        // The webview receives one exact integer. Include policy changes in
        // the comparison, even if the displayed checkboxes did not change.
        let stamp = digest(&(
            &key,
            &previous,
            &stored.consent,
            mode,
            available,
            &p.identity,
            &p.canonical,
            selection,
            policy,
        ))?;
        let revision = u64::from_le_bytes(stamp[..8].try_into().map_err(|_| "storage")?) >> 11;
        let saved = stored.options.is_some();
        let mut options = stored.options.clone().unwrap_or_else(|| RecordingOptions {
            apps: mode == "always",
            other,
            files,
            images: false,
            video: false,
            mode: "smart".into(),
            seconds: 1,
        });
        if mode == "never" || !available {
            options.apps = false;
        }
        let active = self.journal.active.get(id).and_then(|s| {
            if s.approval.as_ref().is_some_and(|a| a.account != account) {
                return None;
            }
            let mut current = s.options.clone()?;
            current.apps = s.apps && !s.apps_stopped && mode != "never" && available;
            if s.state != Phase::Running {
                current.video = false;
                current.images = false;
            }
            Some(current)
        });
        Ok(Snapshot {
            key,
            stored,
            previous,
            view: RecordingPreferences {
                revision,
                saved,
                limited_apps,
                options,
                active,
            },
        })
    }
    pub(crate) fn recording_preferences(
        &mut self,
        id: &str,
        account: &str,
    ) -> Result<RecordingPreferences> {
        Ok(self.preference_snapshot(id, account)?.view)
    }

    fn validate_options(&self, options: &RecordingOptions) -> Result<()> {
        options.validate()?;
        if options.apps && (!self.sessions.available() || self.sessions.mode() == "never") {
            return Err("consent_changed");
        }
        Ok(())
    }

    pub(crate) fn save_recording_preferences(
        &mut self,
        id: &str,
        account: &str,
        revision: u64,
        options: Option<RecordingOptions>,
        session: Option<&str>,
    ) -> Result<RecordingPreferences> {
        let Snapshot {
            key,
            mut stored,
            previous,
            view,
        } = self.preference_snapshot(id, account)?;
        if view.revision != revision {
            return Err("stale");
        }
        let owner = self.owner_stamp(account)?;
        if let Some(options) = &options {
            self.validate_options(options)?;
            match session {
                Some(sid) => {
                    let approval = self
                        .journal
                        .active
                        .get(id)
                        .and_then(|s| s.approval.as_ref())
                        .ok_or("stale")?;
                    if self.media_check(id, sid, Some(approval.scope)).is_err()
                        || !self.recording_started(id, sid, options)
                        || approval.owner != owner
                        || approval.account != account
                        || approval.revision != revision
                    {
                        return Err("stale");
                    }
                }
                None => {
                    let undo = self.undo_recording.as_ref().ok_or("stale")?;
                    if undo.key != key
                        || undo.generation != stored.generation
                        || undo.owner != owner
                        || digest(options)? != undo.choices
                    {
                        return Err("stale");
                    }
                }
            }
        }
        stored.generation = stored.generation.checked_add(1).ok_or("limited")?;
        // A reset leaves a generation, never the old choices. A delayed
        // response from an earlier start must not recreate them.
        let undo = if options.is_none() && view.saved {
            Some(Undo {
                key: key.clone(),
                generation: stored.generation,
                owner,
                choices: digest(&view.options)?,
            })
        } else {
            None
        };
        stored.options = options;
        self.store()?.save_recording_choice(
            &key,
            previous.as_deref(),
            &stored.consent,
            &serde_json::to_vec(&stored).map_err(|_| "storage")?,
        )?;
        self.undo_recording = undo;
        self.recording_preferences(id, account)
    }

    /// A session answer takes precedence over the legacy album switch.
    /// A stop is immediate. Expanding consent needs a new start or resume.
    pub(crate) fn scene_capture(
        &mut self,
        id: &str,
        op: &str,
        store: &mut Store,
    ) -> Result<Option<bool>> {
        let p = self
            .items
            .iter_mut()
            .find(|p| p.view.id == id)
            .ok_or("unknown_project")?;
        if matches!(op, "start" | "stop") && p.index.request.is_some() {
            if op == "start" {
                return Err("busy");
            }
            p.discard_request();
        }
        if let Some(session) = self.journal.active.get_mut(id)
            && let Some(options) = &mut session.options
        {
            if op == "start" {
                return Err("busy");
            }
            if op == "stop" {
                options.files = false;
                session.approval = None;
                if let Some(t) = p.tracker.as_mut().or(p.index.warm.as_mut()) {
                    t.stop_file_capture();
                }
            }
            return Ok(Some(options.files));
        }
        if matches!(op, "start" | "stop") {
            store.set_capture(op == "start")?;
        }
        Ok(None)
    }

    pub(crate) fn prepare_window(
        &mut self,
        id: &str,
        scope: u64,
        session: Option<&str>,
    ) -> Result<(u64, PathBuf)> {
        self.store()?;
        self.check_recording_peers(id)?;
        let p = self
            .items
            .iter()
            .find(|p| p.view.id == id)
            .ok_or("unknown_project")?;
        let active = self.journal.active.get(id);
        if p.view.scope_revision != scope
            || active.map(|s| s.id.as_str()) != session
            || active.is_some_and(|s| !matches!(s.state, Phase::Auto | Phase::Manual))
        {
            return Err("stale");
        }
        if p.index.request.is_some()
            || p.view.tracking
            || p.importing.batch.is_some()
            || self.splitting.as_deref() == Some(id)
        {
            return Err("busy");
        }
        p.check_folder()?;
        self.allow(Start::Request {
            project: id,
            session,
        })?;
        Ok((self.media.epoch(id), p.db.clone()))
    }

    /// The start may have applied the user's own exclusion additions.
    /// Preserve the picker's original scope and the resulting one separately.
    pub(crate) fn bind_window_request(
        &mut self,
        id: &str,
        request: String,
        scope: u64,
    ) -> Result<()> {
        let pending = self
            .items
            .iter_mut()
            .find(|p| p.view.id == id)
            .and_then(|p| p.index.request.as_mut())
            .and_then(|r| r.approval.as_mut())
            .ok_or("stale")?;
        pending.window = Some((request, scope));
        Ok(())
    }

    pub(crate) fn prepared_scope(
        &self,
        id: &str,
        session: &str,
        scope: u64,
        prep: &crate::media::service::Preparation,
    ) -> Result<u64> {
        let active = self
            .journal
            .active
            .get(id)
            .filter(|s| s.id == session && s.options.as_ref() == Some(&prep.options))
            .ok_or("stale")?;
        let approval = active.approval.as_ref().ok_or("stale")?;
        if approval.owner.as_ref() != Some(&prep.owner)
            || !approval
                .window
                .as_ref()
                .is_some_and(|(r, v)| r == &prep.request && *v == scope)
        {
            return Err("stale");
        }
        Ok(approval.scope)
    }

    pub(crate) fn recording_started(
        &self,
        id: &str,
        session: &str,
        options: &RecordingOptions,
    ) -> bool {
        self.media_check(id, session, None).is_ok()
            && self
                .journal
                .active
                .get(id)
                .is_some_and(|s| s.options.as_ref() == Some(options) && s.apps == options.apps)
    }

    pub(super) fn check_approval(
        &mut self,
        id: &str,
        approval: &Approval,
        options: &RecordingOptions,
    ) -> Result<()> {
        let p = self
            .items
            .iter()
            .find(|p| p.view.id == id)
            .ok_or("unknown_project")?;
        if self.owner_stamp(&approval.account)? != approval.owner
            || p.view.scope_revision != approval.scope
            || self.recording_preferences(id, &approval.account)?.revision != approval.revision
        {
            return Err("stale");
        }
        self.validate_options(options)
    }

    pub(crate) fn begin_with_options(
        &mut self,
        id: &str,
        exclusions: &[PathBuf],
        account: &str,
        scope: u64,
        revision: u64,
        options: RecordingOptions,
    ) -> Result<()> {
        self.request_options(
            id,
            None,
            exclusions,
            Approval {
                window: None,
                account: account.into(),
                owner: self.owner_stamp(account)?,
                scope,
                revision,
            },
            options,
        )
    }
    pub(crate) fn resume_with_options(
        &mut self,
        id: &str,
        session: &str,
        account: &str,
        scope: u64,
        revision: u64,
        options: RecordingOptions,
    ) -> Result<()> {
        self.request_options(
            id,
            Some(session),
            &[],
            Approval {
                window: None,
                account: account.into(),
                owner: self.owner_stamp(account)?,
                scope,
                revision,
            },
            options,
        )
    }
    fn request_options(
        &mut self,
        id: &str,
        session: Option<&str>,
        exclusions: &[PathBuf],
        mut approval: Approval,
        options: RecordingOptions,
    ) -> Result<()> {
        self.check_approval(id, &approval, &options)?;
        if self
            .items
            .iter()
            .any(|p| p.view.id == id && p.index.request.is_some())
        {
            return Err("busy");
        }
        let choice = Some(Choice {
            enabled: options.apps,
            remember: false,
        });
        if let Some(session) = session {
            self.resume(id, Some(session), choice)?;
        } else {
            self.begin(id, exclusions, choice)?;
        }
        let p = self
            .items
            .iter_mut()
            .find(|p| p.view.id == id)
            .ok_or("unknown_project")?;
        if !exclusions.is_empty() {
            approval.scope = p.view.scope_revision;
        }
        p.configure_request(options, Some(approval))
    }
}
