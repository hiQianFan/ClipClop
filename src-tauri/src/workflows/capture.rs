use tauri::{AppHandle, Emitter};

use crate::{
    clipboard,
    error::AppResult,
    history::{ContentType, NewClip},
    settings::SettingsService,
    state::HistoryRuntime,
};

pub fn start(app: AppHandle, history: HistoryRuntime, settings: SettingsService) -> AppResult<()> {
    clipboard::start_watcher(move |snapshot| capture(&app, &history, &settings, &snapshot))
}

fn capture(
    app: &AppHandle,
    history: &HistoryRuntime,
    settings: &SettingsService,
    snapshot: &NewClip,
) -> AppResult<()> {
    let policy = settings.get_stored()?;
    let (change, retention_change) = history.with_current(|environment| {
        let id = environment.history.capture(snapshot)?;
        if snapshot.content_type == ContentType::Image {
            if let Some(png) = snapshot
                .flavors
                .iter()
                .find(|flavor| flavor.format == "image/png")
            {
                environment.assets.warm_thumbnail(&id, &png.payload);
            }
        }
        let retention_change = crate::workflows::clip_actions::apply_retention(
            app,
            &environment.history,
            &environment.assets,
            &environment.external_preview,
            policy.retention_days,
            policy.history_limit,
        )?;
        Ok((
            environment.history.publish("capture", [id]),
            retention_change,
        ))
    })?;
    if let Some(retention_change) = retention_change {
        let _ = app.emit("history_changed", retention_change);
    }
    let _ = app.emit("history_changed", change);
    Ok(())
}
