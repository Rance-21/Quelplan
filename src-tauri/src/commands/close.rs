use crate::db::engine::save_full_snapshot;
use crate::services::play_time::{persist_update, report_checkpoint};
use crate::state::AppState;
use std::time::Instant;
use tauri::{AppHandle, State};

#[tauri::command]
pub fn save_full_snapshot_on_close(
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<(), String> {
    let _settlement = state.play_time_sessions.lock_settlement()?;
    let (checkpoint, saved) = {
        let app_data = state
            .app_data
            .lock()
            .map_err(|_| "无法锁定应用数据".to_string())?;
        let mut sessions = state.play_time_sessions.lock()?;
        let mut game_data = state
            .game_data
            .lock()
            .map_err(|_| "无法锁定游戏数据".to_string())?;

        let tokens = state
            .tokens
            .lock()
            .map_err(|_| "failed to lock tokens".to_string())?;
        let settings = state
            .settings
            .lock()
            .map_err(|_| "failed to lock settings".to_string())?;

        let checkpoint = sessions.checkpoint(&mut game_data, Instant::now(), |update| {
            persist_update(&state.data_dir, update)
        });
        let saved = if checkpoint.error.is_none() {
            save_full_snapshot(&game_data, &app_data, &tokens, &settings, &state.data_dir)
        } else {
            Ok(()) // Keep the WAL and pending increments intact on a failed checkpoint.
        };
        (checkpoint, saved)
    };
    report_checkpoint(&app, checkpoint)?;
    saved
}
