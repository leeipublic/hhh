//! Project choices have a stable storage namespace and a short-lived login stamp.
//! Neither can authorize capture. Window handles are held by the media worker.
use crate::{
    Result, background,
    runtime::{Host, RecordingOptions, RecordingPreferences},
};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Manager};

pub(crate) struct Owner(pub fn(&AppHandle) -> (String, u64));

pub(crate) fn identity(app: &AppHandle) -> (String, String) {
    let (key, generation) = app
        .try_state::<Owner>()
        .map_or_else(|| ("local".into(), 0), |o| (o.0)(app));
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let digest = |data: &str| URL_SAFE_NO_PAD.encode(Sha256::digest(data.as_bytes()));
    let account = digest(&key);
    let owner = digest(&format!("{account}/{generation}"));
    (account, owner)
}

pub(crate) fn check(app: &AppHandle, expected: &str) -> Result<String> {
    let (account, owner) = identity(app);
    if expected != owner {
        return Err("stale");
    }
    Ok(account)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Plan {
    pub options: RecordingOptions,
    pub owner: String,
    pub revision: u64,
    pub scope_revision: u64,
    pub request: String,
    pub token: Option<String>,
}

impl Plan {
    pub fn validate(&self, app: &AppHandle, id: &str, session: Option<&str>) -> Result<String> {
        let account = check(app, &self.owner)?;
        if self.options.images || self.options.video {
            let token = self.token.clone().ok_or("expired")?;
            let project = id.to_owned();
            let session = session.unwrap_or_default().to_owned();
            let (owner, request, scope, options) = (
                self.owner.clone(),
                self.request.clone(),
                self.scope_revision,
                self.options.clone(),
            );
            app.state::<crate::media::service::Service>()
                .call(move |m| {
                    m.arm(
                        &token,
                        &project,
                        &session,
                        scope,
                        crate::media::service::Preparation {
                            owner,
                            request,
                            options,
                        },
                    )
                })?;
        } else if self.token.is_some() {
            return Err("invalid");
        }
        Ok(account)
    }
}

#[derive(serde::Serialize)]
pub(crate) struct Choices {
    owner: String,
    #[serde(flatten)]
    preferences: RecordingPreferences,
}

#[tauri::command]
pub(crate) async fn recording_preferences(app: AppHandle, id: String) -> Result<Choices> {
    background(move || {
        let (account, owner) = identity(&app);
        let preferences = app
            .state::<Host>()
            .call(move |p| p.recording_preferences(&id, &account))?;
        check(&app, &owner)?;
        Ok(Choices { owner, preferences })
    })
    .await
}

#[tauri::command]
pub(crate) async fn recording_remember(
    app: AppHandle,
    id: String,
    owner: String,
    revision: u64,
    options: Option<RecordingOptions>,
    session: Option<String>,
) -> Result<Choices> {
    background(move || {
        let account = check(&app, &owner)?;
        if let (Some(opts), Some(sid)) = (&options, &session)
            && (opts.images || opts.video)
        {
            let status = app.state::<crate::media::service::Service>().statuses();
            if !status.get(&id).is_some_and(|s| {
                s.session.as_ref() == Some(sid)
                    && s.images == opts.images
                    && s.video == opts.video
                    && s.tracks.iter().any(|w| w.state == "recording")
            }) {
                return Err("session");
            }
        }
        let current = app.clone();
        let expected = owner.clone();
        let preferences = app.state::<Host>().call(move |p| {
            check(&current, &expected)?;
            if let (Some(opts), Some(sid)) = (&options, &session)
                && !p.recording_started(&id, sid, opts)
            {
                return Err("stale");
            }
            p.save_recording_preferences(&id, &account, revision, options, session.as_deref())
        })?;
        Ok(Choices { owner, preferences })
    })
    .await
}
