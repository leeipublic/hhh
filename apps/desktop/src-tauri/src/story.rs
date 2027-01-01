use crate::{Host, Result, background};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Manager};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Command {
    op: String,
    digest: Option<String>,
    scene: Option<i64>,
    picture: Option<String>,
}
#[tauri::command]
pub(crate) async fn scene_action(app: AppHandle, id: String, input: Command) -> Result<Value> {
    background(move || handle(app, id, input)).await
}
fn handle(app: AppHandle, id: String, input: Command) -> Result<Value> {
    let host = app.state::<Host>();
    let op = input.op.clone();
    let (mut store, effective) = host.call(move |p| {
        let mut store = p.album(&id, &op, hhh_core::vault::existing_project_key)?;
        let effective = p.scene_capture(&id, &op, &mut store)?;
        Ok((store, effective))
    })?;
    let scene = || input.scene.ok_or("invalid");
    match input.op.as_str() {
        "list" | "start" | "stop" => {}
        "verify" => return store.evidence(),
        "deliver" | "match" => {
            return Ok(json!(store.delivery(
                scene()?,
                input.digest.ok_or("invalid")?,
                input.op == "deliver"
            )?));
        }
        "favorite" | "delete" => store.edit_scene(scene()?, &input.op)?,
        "image" => return Ok(json!(STANDARD.encode(store.picture(scene()?)?))),
        "attach" => {
            let data = input.picture.ok_or("invalid")?;
            if data.len() > 5_600_000 {
                return Err("limited");
            }
            store.attach_scene(&STANDARD.decode(data).map_err(|_| "invalid")?)?
        }
        _ => return Err("invalid"),
    }
    let mut album = store.scenes()?;
    if let Some(enabled) = effective {
        album.enabled = enabled;
    }
    Ok(json!(album))
}

#[tauri::command]
pub(crate) async fn comparison_regions(
    app: AppHandle,
    project_id: String,
    row_id: i64,
    basis_id: i64,
    revision: i64,
) -> Result<Value> {
    background(move || {
        app.state::<Host>().call(move |projects| {
            projects
                .album(&project_id, "image", hhh_core::vault::existing_project_key)?
                .comparison_regions(row_id, basis_id, revision)
        })
    })
    .await
}

#[tauri::command]
pub(crate) async fn comparison_policy(
    app: AppHandle,
    project_id: String,
    action: String,
) -> Result<bool> {
    background(move || {
        app.state::<Host>()
            .call(move |projects| projects.comparison_policy(&project_id, &action))
    })
    .await
}

#[tauri::command]
pub(crate) async fn recording_links(
    app: AppHandle,
    project_id: String,
    row_id: i64,
    action: String,
    target: Option<i64>,
) -> Result<Value> {
    background(move || {
        app.state::<Host>().call(move |projects| {
            projects
                .album(
                    &project_id,
                    if action == "list" { "list" } else { "links" },
                    hhh_core::vault::existing_project_key,
                )?
                .recording_links(row_id, &action, target)
        })
    })
    .await
}
