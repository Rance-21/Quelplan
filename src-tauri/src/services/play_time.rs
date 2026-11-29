use crate::db::{models::CommandRef, wal::WalWriter};
use crate::models::{DailyPlayTime, Games};
use crate::services::game::update_daily_play_time;
use crate::state::AppState;
use chrono::{Datelike, Local};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

pub const CHECKPOINT_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Clone, serde::Serialize)]
pub struct PlayTimeUpdate {
    pub id: u32,
    pub play_time: u64,
    pub daily_play_times: [DailyPlayTime; 7],
}

struct Session {
    game_id: u32,
    started: Option<Instant>,
    date: u64,
    saved_seconds: u64,
    ended: Option<Instant>,
}

#[derive(Default)]
pub struct Sessions {
    next_id: u64,
    entries: BTreeMap<u64, Session>,
}

#[derive(Default)]
pub struct PlayTimeSessions {
    inner: Arc<Mutex<Sessions>>,
    settlement: Mutex<()>,
}

// A pending launch has no elapsed time. Its token also prevents a delayed
// tracker from writing into a deleted game or a replacement library.
pub struct SessionHandle {
    inner: Arc<Mutex<Sessions>>,
    id: u64,
}

impl PlayTimeSessions {
    // Serialize persistence AND event delivery, so an older total cannot arrive last.
    // Data locks are released before sending events.
    pub fn lock_settlement(&self) -> Result<MutexGuard<'_, ()>, String> {
        self.settlement
            .lock()
            .map_err(|_| "无法锁定计时结算".to_string())
    }

    pub fn lock(&self) -> Result<MutexGuard<'_, Sessions>, String> {
        self.inner
            .lock()
            .map_err(|_| "无法锁定计时会话".to_string())
    }

    pub fn reserve(&self, game_id: u32) -> Result<Arc<SessionHandle>, String> {
        let mut sessions = self.lock()?;
        sessions.next_id += 1;
        let id = sessions.next_id;
        sessions.entries.insert(
            id,
            Session {
                game_id,
                started: None,
                date: 0,
                saved_seconds: 0,
                ended: None,
            },
        );
        Ok(Arc::new(SessionHandle {
            inner: Arc::clone(&self.inner),
            id,
        }))
    }
}

impl SessionHandle {
    pub fn start(&self) -> Result<bool, String> {
        let date = Local::now().date_naive();
        self.start_at(
            Instant::now(),
            date.year() as u64 * 10000 + date.month() as u64 * 100 + date.day() as u64,
        )
    }

    fn start_at(&self, now: Instant, date: u64) -> Result<bool, String> {
        let mut sessions = self.inner.lock().map_err(|_| "无法锁定计时会话")?;
        let Some(session) = sessions.entries.get_mut(&self.id) else {
            return Ok(false);
        };
        if session.started.is_none() {
            session.started = Some(now);
            session.date = date;
        }
        Ok(true)
    }

    pub fn is_valid(&self) -> bool {
        self.inner
            .lock()
            .map(|s| s.entries.contains_key(&self.id))
            .unwrap_or(false)
    }

    pub fn finish(&self) -> Result<(), String> {
        self.finish_at(Instant::now())
    }

    fn finish_at(&self, now: Instant) -> Result<(), String> {
        let mut sessions = self.inner.lock().map_err(|_| "无法锁定计时会话")?;
        if let Some(session) = sessions.entries.get_mut(&self.id) {
            if session.started.is_some() {
                session.ended.get_or_insert(now);
            } else {
                sessions.entries.remove(&self.id);
            }
        }
        Ok(())
    }
}

impl Drop for SessionHandle {
    fn drop(&mut self) {
        // Cancellation stops the clock but keeps unsaved time for the worker.
        let _ = self.finish();
    }
}

#[derive(Default)]
pub struct Checkpoint {
    pub updates: Vec<PlayTimeUpdate>,
    pub error: Option<String>,
}

impl Sessions {
    pub fn invalidate_game(&mut self, game_id: u32) {
        self.entries.retain(|_, session| session.game_id != game_id);
    }

    pub fn invalidate_all(&mut self) {
        self.entries.clear(); // Do not reuse session IDs after a library import.
    }

    pub fn checkpoint(
        &mut self,
        games: &mut Games,
        now: Instant,
        mut persist: impl FnMut(&PlayTimeUpdate) -> Result<(), String>,
    ) -> Checkpoint {
        let mut result = Checkpoint::default();
        self.entries.retain(|_, session| {
            let Some(game) = games.games.get_mut(&session.game_id) else {
                return false;
            };
            let Some(started) = session.started else {
                return true;
            };
            let seconds = session
                .ended
                .unwrap_or(now)
                .saturating_duration_since(started)
                .as_secs();
            let delta = seconds.saturating_sub(session.saved_seconds);
            if delta != 0 {
                let mut next = game.clone();
                next.play_time = next.play_time.saturating_add(delta);
                update_daily_play_time(&mut next, session.date, delta);
                let update = PlayTimeUpdate {
                    id: next.id,
                    play_time: next.play_time,
                    daily_play_times: next.daily_play_times,
                };
                if let Err(error) = persist(&update) {
                    result.error.get_or_insert(error);
                    return true;
                }
                game.play_time = next.play_time;
                game.daily_play_times = next.daily_play_times;
                session.saved_seconds = seconds;
                result.updates.push(update);
            }
            session.ended.is_none()
        });
        result
    }
}

pub fn persist_update(directory: &Path, update: &PlayTimeUpdate) -> Result<(), String> {
    let mut wal = WalWriter::new(directory)?;
    wal.append_command(CommandRef::SetPlayTime {
        id: update.id,
        play_time: update.play_time,
        daily_play_times: update.daily_play_times,
    })
}

pub fn report_error(app: &AppHandle, error: &str) {
    eprintln!("记录游戏时间失败: {error}");
    let _ = app.emit("toast-error", format!("记录游戏时间失败: {error}"));
}

pub fn report_checkpoint(app: &AppHandle, checkpoint: Checkpoint) -> Result<(), String> {
    for update in checkpoint.updates {
        let _ = app.emit("game-play-time-updated", update);
    }
    match checkpoint.error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

pub fn checkpoint(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let _settlement = state.play_time_sessions.lock_settlement()?;
    let result = {
        // Lock order: settlement -> app_data (when needed) -> sessions -> game_data -> tokens -> settings.
        let mut sessions = state.play_time_sessions.lock()?;
        let mut games = state.game_data.lock().map_err(|_| "无法锁定游戏数据")?;
        sessions.checkpoint(&mut games, Instant::now(), |u| {
            persist_update(&state.data_dir, u)
        })
    };
    report_checkpoint(app, result)
}

pub fn start_checkpoint_worker(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut ticker = tokio::time::interval(CHECKPOINT_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let handle = app.clone();
            let result = tauri::async_runtime::spawn_blocking(move || checkpoint(&handle)).await;
            match result {
                Ok(Ok(())) => (),
                Ok(Err(error)) => report_error(&app, &error),
                Err(error) => report_error(&app, &error.to_string()),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::engine::{init_db, save_full_snapshot};
    use crate::models::{Apps, Game, LinkExe, Settings, Tokens};

    fn games() -> Games {
        let mut games = Games::new();
        for id in [1, 2] {
            games.games.insert(
                id,
                Game {
                    id,
                    name: Arc::from("test"),
                    path: Arc::from("game.exe"),
                    cover: Arc::from(""),
                    last_played: 0,
                    play_time: 0,
                    added_time: 0,
                    score: 0.0,
                    developer: Arc::from(""),
                    publish_date: 0,
                    liked: false,
                    if_finished: false,
                    steam_id: None,
                    link_exe: std::array::from_fn(|_| LinkExe::empty()),
                    daily_play_times: [DailyPlayTime {
                        play_date: 0,
                        play_time: 0,
                    }; 7],
                },
            );
        }
        games.next_id = 3;
        games
    }

    fn saved(sessions: &PlayTimeSessions, games: &mut Games, now: Instant) -> Checkpoint {
        let result = sessions.lock().unwrap().checkpoint(games, now, |_| Ok(()));
        assert!(result.error.is_none());
        result
    }

    #[test]
    fn checkpoints_and_final_settlement_count_95_seconds_once() {
        let sessions = PlayTimeSessions::default();
        let handle = sessions.reserve(1).unwrap();
        let now = Instant::now();
        handle.start_at(now, 20261102).unwrap();
        let mut games = games();
        for seconds in [30, 60, 90] {
            saved(&sessions, &mut games, now + Duration::from_secs(seconds));
        }
        handle.finish_at(now + Duration::from_secs(95)).unwrap();
        saved(&sessions, &mut games, now + Duration::from_secs(100));
        assert!(saved(&sessions, &mut games, now + Duration::from_secs(150))
            .updates
            .is_empty());
        assert_eq!(games.games[&1].play_time, 95);
        assert_eq!(games.games[&1].daily_play_times[0].play_time, 95);
        assert_eq!(games.games[&1].daily_play_times[0].play_date, 20261102);
        assert!(sessions.lock().unwrap().entries.is_empty());
    }

    #[test]
    fn preserves_fractional_seconds_and_independent_games() {
        let sessions = PlayTimeSessions::default();
        let first = sessions.reserve(1).unwrap();
        let second = sessions.reserve(2).unwrap();
        let now = Instant::now();
        first.start_at(now, 20261102).unwrap();
        second
            .start_at(now + Duration::from_millis(500), 20261103)
            .unwrap();
        let mut games = games();
        saved(&sessions, &mut games, now + Duration::from_millis(1500));
        saved(&sessions, &mut games, now + Duration::from_millis(2200));
        assert_eq!(games.games[&1].play_time, 2);
        assert_eq!(games.games[&2].play_time, 1);
        assert_eq!(games.games[&2].daily_play_times[0].play_date, 20261103);
    }

    #[test]
    fn pending_and_cancelled_launches_never_count() {
        let sessions = PlayTimeSessions::default();
        let handle = sessions.reserve(1).unwrap();
        let mut games = games();
        assert!(saved(
            &sessions,
            &mut games,
            Instant::now() + Duration::from_secs(120)
        )
        .updates
        .is_empty());
        drop(handle);
        assert!(sessions.lock().unwrap().entries.is_empty());
        assert_eq!(games.games[&1].play_time, 0);
    }

    #[test]
    fn failed_final_save_retries_without_advancing_memory_or_clock() {
        let sessions = PlayTimeSessions::default();
        let handle = sessions.reserve(1).unwrap();
        let now = Instant::now();
        handle.start_at(now, 20261102).unwrap();
        handle.finish_at(now + Duration::from_secs(95)).unwrap();
        let mut games = games();
        let failed =
            sessions
                .lock()
                .unwrap()
                .checkpoint(&mut games, now + Duration::from_secs(100), |_| {
                    Err("disk unavailable".into())
                });
        assert!(failed.error.is_some());
        assert_eq!(games.games[&1].play_time, 0);
        drop(handle);
        saved(&sessions, &mut games, now + Duration::from_secs(200));
        assert_eq!(games.games[&1].play_time, 95);
    }

    #[test]
    fn concurrent_flushes_do_not_double_count() {
        let sessions = PlayTimeSessions::default();
        let handle = sessions.reserve(1).unwrap();
        let now = Instant::now();
        handle.start_at(now, 20261102).unwrap();
        let games = Mutex::new(games());
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let mut ledger = sessions.lock().unwrap();
                    let mut data = games.lock().unwrap();
                    assert!(ledger
                        .checkpoint(&mut data, now + Duration::from_secs(30), |_| Ok(()))
                        .error
                        .is_none());
                });
            }
        });
        assert_eq!(games.lock().unwrap().games[&1].play_time, 30);
    }

    #[test]
    fn deletion_and_library_replacement_invalidate_pending_and_running_tokens() {
        let sessions = PlayTimeSessions::default();
        let first = sessions.reserve(1).unwrap();
        let pending = sessions.reserve(2).unwrap();
        let now = Instant::now();
        first.start_at(now, 20261102).unwrap();
        sessions.lock().unwrap().invalidate_game(1);
        assert!(!first.is_valid());
        sessions.lock().unwrap().invalidate_all();
        assert!(!pending.start().unwrap());
        let fresh = sessions.reserve(2).unwrap();
        assert_ne!(fresh.id, pending.id);
        let mut games = games();
        assert!(saved(&sessions, &mut games, now + Duration::from_secs(90))
            .updates
            .is_empty());
    }

    struct TestDirectory(std::path::PathBuf);
    impl TestDirectory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "quelplan-play-checkpoint-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TestDirectory {
        fn drop(&mut self) {
            for name in ["log.wal", "games.db", "apps.db", "tokens.db", "settings.db"] {
                let _ = std::fs::remove_file(self.0.join(name));
            }
            let _ = std::fs::remove_dir(&self.0);
        }
    }

    #[test]
    fn wal_recovers_checkpoint_and_replaying_absolute_update_is_idempotent() {
        let directory = TestDirectory::new();
        let mut games = games();
        {
            let mut wal = WalWriter::new(&directory.0).unwrap();
            wal.append_command(CommandRef::AddGame {
                id: 1,
                game: &games.games[&1],
            })
            .unwrap();
            // Legacy records must still decode, in their original enum positions.
            wal.append_command(CommandRef::UpdatePlayTime {
                id: 1,
                play_time: 10,
            })
            .unwrap();
            wal.append_command(CommandRef::UpdateDailyPlayTime {
                id: 1,
                play_date: 20261102,
                play_time: 10,
            })
            .unwrap();
            wal.flush().unwrap();
        }
        let legacy = init_db(&directory.0).unwrap();
        assert_eq!(legacy.games.games[&1].play_time, 10);
        games.games.insert(1, legacy.games.games[&1].clone());
        let sessions = PlayTimeSessions::default();
        let handle = sessions.reserve(1).unwrap();
        let now = Instant::now();
        handle.start_at(now, 20261102).unwrap();
        let result =
            sessions
                .lock()
                .unwrap()
                .checkpoint(&mut games, now + Duration::from_secs(30), |u| {
                    persist_update(&directory.0, u)
                });
        assert!(result.error.is_none());
        let update = &result.updates[0];
        persist_update(&directory.0, update).unwrap();
        WalWriter::new(&directory.0).unwrap().flush().unwrap();
        let recovered = init_db(&directory.0).unwrap();
        assert_eq!(recovered.games.games[&1].play_time, 40);
        assert_eq!(recovered.games.games[&1].daily_play_times[0].play_time, 40);
        // No session replay: a fresh runtime cannot count time while the app was closed.
        assert!(PlayTimeSessions::default()
            .lock()
            .unwrap()
            .entries
            .is_empty());
    }

    #[test]
    fn failed_io_then_snapshot_settlement_preserves_total_and_daily_records() {
        let directory = TestDirectory::new();
        let sessions = PlayTimeSessions::default();
        let handle = sessions.reserve(1).unwrap();
        let now = Instant::now();
        handle.start_at(now, 20261102).unwrap();
        let mut games = games();
        let failed =
            sessions
                .lock()
                .unwrap()
                .checkpoint(&mut games, now + Duration::from_secs(30), |u| {
                    persist_update(&directory.0.join("missing"), u)
                });
        assert!(failed.error.is_some());
        assert_eq!(games.games[&1].play_time, 0);
        let settled =
            sessions
                .lock()
                .unwrap()
                .checkpoint(&mut games, now + Duration::from_secs(95), |u| {
                    persist_update(&directory.0, u)
                });
        assert!(settled.error.is_none());
        save_full_snapshot(
            &games,
            &Apps::new(),
            &Tokens::new(),
            &Settings::new(),
            &directory.0,
        )
        .unwrap();
        let recovered = init_db(&directory.0).unwrap();
        assert_eq!(recovered.games.games[&1].play_time, 95);
        assert_eq!(recovered.games.games[&1].daily_play_times[0].play_time, 95);
        assert!(saved(&sessions, &mut games, now + Duration::from_secs(95))
            .updates
            .is_empty());
    }
}
