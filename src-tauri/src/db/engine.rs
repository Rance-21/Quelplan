use super::models::Command;
use super::wal::{replay_wal, WalWriter};
use crate::models::{Apps, Games, LinkExe, Settings, Tokens};
use crate::services::game::*;
use bincode;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::sync::Arc;

#[derive(serde::Deserialize, serde::Serialize)]
struct LegacySettings {
    auto_start: bool,
    hide_on_launch: bool,
    close_tary: bool,
    avatar_path: Option<String>,
}

#[derive(serde::Deserialize, serde::Serialize)]
struct LegacyTokens {
    bgm: Option<String>,
    bgm_refresh: Option<String>,
    vndb: Option<String>,
}

fn deserialize_settings(mut reader: impl Read) -> Settings {
    let mut bytes = Vec::new();
    if reader.read_to_end(&mut bytes).is_err() {
        return Settings::new();
    }

    bincode::deserialize(&bytes).unwrap_or_else(|_| {
        bincode::deserialize::<LegacySettings>(&bytes)
            .map(|legacy_settings| Settings {
                auto_start: legacy_settings.auto_start,
                hide_on_launch: legacy_settings.hide_on_launch,
                close_tary: legacy_settings.close_tary,
                avatar_path: legacy_settings.avatar_path,
                launch_key: "F9".to_string(),
            })
            .unwrap_or_else(|_| Settings::new())
    })
}

fn deserialize_tokens(mut reader: impl Read) -> Tokens {
    let mut bytes = Vec::new();
    if reader.read_to_end(&mut bytes).is_err() {
        return Tokens::new();
    }

    bincode::deserialize(&bytes).unwrap_or_else(|_| {
        bincode::deserialize::<LegacyTokens>(&bytes)
            .map(|legacy_tokens| Tokens {
                bgm: legacy_tokens.bgm,
                bgm_refresh: legacy_tokens.bgm_refresh,
                vndb: legacy_tokens.vndb,
                igdb: None,
            })
            .unwrap_or_else(|_| Tokens::new())
    })
}

pub struct DataBase {
    pub games: Games,
    pub apps: Apps,
    pub tokens: Tokens,
    pub settings: Settings,
    pub wal_replayed: usize,
    pub wal_warning: Option<String>,
}

pub fn init_db(path: &Path) -> Result<DataBase, String> {
    for temp_name in [
        "games_temp.db",
        "apps_temp.db",
        "tokens_temp.db",
        "settings_temp.db",
    ] {
        let temp_path = path.join(temp_name);
        if temp_path.exists() {
            let _ = std::fs::remove_file(temp_path);
        }
    }

    let game_path = path.join("games.db");
    let app_path = path.join("apps.db");
    let token_path = path.join("tokens.db");
    let setting_path = path.join("settings.db");

    let mut games: Games = if game_path.exists() {
        let file = File::open(&game_path).map_err(|e| format!("无法打开游戏信息存储文件 {}", e))?;
        let reader = BufReader::new(file);

        bincode::deserialize_from(reader).unwrap_or_else(|_| Games::new())
    } else {
        Games::new()
    };

    let mut apps: Apps = if app_path.exists() {
        let file = File::open(&app_path).map_err(|e| format!("无法打开App信息存储文件 {}", e))?;
        let reader = BufReader::new(file);

        bincode::deserialize_from(reader).unwrap_or_else(|_| Apps::new())
    } else {
        Apps::new()
    };

    let mut tokens: Tokens = if token_path.exists() {
        let file =
            File::open(&token_path).map_err(|e| format!("无法打开Token信息存储文件 {}", e))?;
        let reader = BufReader::new(file);

        deserialize_tokens(reader)
    } else {
        Tokens::new()
    };

    let mut settings: Settings = if setting_path.exists() {
        let file =
            File::open(&setting_path).map_err(|e| format!("无法打开设置信息存储文件 {}", e))?;
        let reader = BufReader::new(file);

        deserialize_settings(reader)
    } else {
        Settings::new()
    };

    let replay_result = replay_wal(path, |cmd| {
        apply_cmd(&mut apps, &mut games, &mut tokens, &mut settings, cmd);
    })?;

    if let Some(&max_game_id) = games.games.keys().max() {
        games.next_id = games.next_id.max(max_game_id.saturating_add(1));
    }
    if let Some(&max_app_id) = apps.apps.keys().max() {
        apps.next_id = apps.next_id.max(max_app_id.saturating_add(1));
    }

    Ok(DataBase {
        games,
        apps,
        tokens,
        settings,
        wal_replayed: replay_result.replayed_count,
        wal_warning: replay_result.corrupted_warning,
    })
}

#[inline]
fn apply_cmd(
    apps: &mut Apps,
    games: &mut Games,
    tokens: &mut Tokens,
    settings: &mut Settings,
    cmd: Command,
) {
    //编译器会优化成jmp，而不是一个个匹配
    match cmd {
        Command::AddGame { id, game } => {
            games.games.insert(id, game);
            games.next_id = games.next_id.max(id.saturating_add(1));
            if cfg!(debug_assertions) {
                println!("已经插入  {}", id);
            }
        }
        Command::DeleteGame { id } => {
            games.games.remove(&id);
            if games.main_game_id == Some(id) {
                games.main_game_id = None;
            }
        }
        Command::UpdateName { id, name } => {
            if let Some(game) = games.games.get_mut(&id) {
                game.name = Arc::from(name);
            }
        }
        Command::UpdatePlayTime { id, play_time } => {
            if let Some(game) = games.games.get_mut(&id) {
                game.play_time = game.play_time.saturating_add(play_time);
            }
        }
        Command::UpdateDailyPlayTime {
            id,
            play_date,
            play_time,
        } => {
            if let Some(game) = games.games.get_mut(&id) {
                update_daily_play_time(game, play_date, play_time);
            }
        }
        Command::UpdateFinish { id, finish } => {
            if let Some(game) = games.games.get_mut(&id) {
                game.if_finished = finish;
            }
        }
        Command::UpdateLike { id, like } => {
            if let Some(game) = games.games.get_mut(&id) {
                game.liked = like;
            }
        }
        Command::UpdateExePath { id, path } => {
            if let Some(game) = games.games.get_mut(&id) {
                replace_exe_path(game, Arc::from(path));
            }
        }
        Command::UpdateCover { id, cover } => {
            if let Some(game) = games.games.get_mut(&id) {
                game.cover = Arc::from(cover);
            }
        }
        Command::UpdateLastPlay { id, last_play } => {
            if let Some(game) = games.games.get_mut(&id) {
                game.last_played = last_play;
            }
        }
        Command::UpdateMainGameId { id } => {
            if games.games.contains_key(&id) {
                games.main_game_id = Some(id);
            }
        }
        Command::UpdateLinkExe {
            change_link_exe_params,
        } => {
            let link_ids = [
                change_link_exe_params.first_id,
                change_link_exe_params.second_id,
                change_link_exe_params.third_id,
            ];
            let Some(which_index) = change_link_exe_params
                .which_is_game
                .checked_sub(1)
                .and_then(|idx| usize::try_from(idx).ok())
                .filter(|&idx| idx < link_ids.len())
            else {
                return;
            };
            let id = link_ids[which_index];

            let Some(game) = games.games.get_mut(&id) else {
                return;
            };

            let mut next_link_exe = std::array::from_fn(|_| LinkExe::empty());

            for (index, link_id) in link_ids.iter().enumerate() {
                if index == which_index {
                    next_link_exe[index] = LinkExe::new(game.path.clone(), game.steam_id);
                } else if *link_id == 0 {
                    next_link_exe[index] = LinkExe::empty();
                } else if let Some(app) = apps.apps.get(link_id) {
                    next_link_exe[index] = LinkExe::new(Arc::clone(&app.exe_path), app.steam_id);
                } else {
                    next_link_exe[index] = LinkExe::empty();
                }
            }

            game.link_exe = next_link_exe;
        }
        Command::AddApp { id, app } => {
            apps.apps.insert(id, app);
            apps.next_id = apps.next_id.max(id.saturating_add(1));
        }
        Command::DeleteApp { id } => {
            apps.apps.remove(&id);
        }
        Command::UpdateBgmToken { token } => tokens.bgm = Some(token),
        Command::UpdateVndbToken { token } => tokens.vndb = Some(token),
        Command::UpdateAutoStart { yes } => settings.auto_start = yes,
        Command::UpdateCloseTary { yes } => settings.close_tary = yes,
        Command::UpdateHideonLaunch { yes } => settings.hide_on_launch = yes,
        Command::UpdateAvatarPath { avatar_path } => settings.avatar_path = avatar_path,
        Command::UpdateSteamId { id, steam_id } => {
            if let Some(game) = games.games.get_mut(&id) {
                game.steam_id = steam_id;
            }
        }
        Command::UpdateLaunchKey { launch_key } => settings.launch_key = launch_key,
        Command::UpdateBgmRefreshToken { token } => tokens.bgm_refresh = Some(token),
        Command::UpdateIgdbToken { token } => tokens.igdb = Some(token),
        Command::UpdateDeveloper { id, developer } => {
            if let Some(game) = games.games.get_mut(&id) {
                game.developer = Arc::from(developer);
            }
        }
        Command::UpdateScore { id, score } => {
            if let Some(game) = games.games.get_mut(&id) {
                game.score = score;
            }
        }
        Command::UpdatePublishDate { id, publish_date } => {
            if let Some(game) = games.games.get_mut(&id) {
                game.publish_date = publish_date;
            }
        }
        Command::SetPlayTime {
            id,
            play_time,
            daily_play_times,
        } => {
            if let Some(game) = games.games.get_mut(&id) {
                game.play_time = play_time;
                game.daily_play_times = daily_play_times;
            }
        }
    }
}

fn write_snapshot_file<T: serde::Serialize>(temp_path: &Path, value: &T) -> Result<(), String> {
    let temp_file = File::create(temp_path)
        .map_err(|e| format!("创建快照 {} 失败: {e}", temp_path.display()))?;
    let mut writer = BufWriter::new(temp_file);
    bincode::serialize_into(&mut writer, value).map_err(|e| e.to_string())?;
    writer.flush().map_err(|e| e.to_string())?;
    let file = writer.into_inner().map_err(|e| e.error().to_string())?;
    file.sync_all()
        .map_err(|e| format!("同步快照 {} 失败: {e}", temp_path.display()))
}

#[inline]
fn replace_file(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::rename(from, to)
        .map_err(|e| format!("替换快照 {} -> {} 失败: {e}", from.display(), to.display()))
}

pub fn save_full_snapshot(
    games: &Games,
    apps: &Apps,
    tokens: &Tokens,
    settings: &Settings,
    path: &Path,
) -> Result<(), String> {
    // Keep the WAL locked until the snapshot is durable and its log is cleared.
    // If snapshot writing fails, the flushed WAL remains available for recovery.
    let mut wal = WalWriter::new(path)?;
    wal.flush()?;
    let games_temp_path = path.join("games_temp.db");
    let apps_temp_path = path.join("apps_temp.db");
    let tokens_temp_path = path.join("tokens_temp.db");
    let settings_temp_path = path.join("settings_temp.db");

    write_snapshot_file(&games_temp_path, games)?;
    write_snapshot_file(&apps_temp_path, apps)?;
    write_snapshot_file(&tokens_temp_path, tokens)?;
    write_snapshot_file(&settings_temp_path, settings)?;

    let apps_path = path.join("apps.db");
    let games_path = path.join("games.db");
    let tokens_path = path.join("tokens.db");
    let settings_path = path.join("settings.db");

    replace_file(&games_temp_path, &games_path)?;
    replace_file(&apps_temp_path, &apps_path)?;
    replace_file(&tokens_temp_path, &tokens_path)?;
    replace_file(&settings_temp_path, &settings_path)?;

    wal.clear()?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::models::CommandRef;
    use crate::db::wal::WalWriter;
    use crate::models::{App, DailyPlayTime, Game};
    use std::fs::OpenOptions;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "quelplan-wal-test-{}-{}-{}",
                tag,
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sample_game(id: u32, path: &str) -> Game {
        Game {
            id,
            name: Arc::from("Sample"),
            path: Arc::from(path),
            cover: Arc::from("cover.jpg"),
            last_played: 0,
            play_time: 0,
            added_time: 0,
            score: 8.5,
            developer: Arc::from("Dev"),
            publish_date: 20260101,
            liked: false,
            if_finished: false,
            steam_id: None,
            link_exe: [
                LinkExe::new(Arc::from(path), None),
                LinkExe::empty(),
                LinkExe::empty(),
            ],
            daily_play_times: [DailyPlayTime {
                play_date: 0,
                play_time: 0,
            }; 7],
        }
    }

    #[test]
    fn replay_updates_app_next_id_and_exe_path_links_and_ignores_orphans() {
        let dir = TempDir::new("replay-bugs");
        let game = sample_game(1, "C:/old/game.exe");
        let app = App {
            id: 1,
            exe_path: Arc::from("C:/tool/helper.exe"),
            name: Arc::from("helper"),
            steam_id: None,
        };

        {
            let mut wal = WalWriter::new(&dir.0).unwrap();
            wal.append_command(CommandRef::AddGame { id: 1, game: &game })
                .unwrap();
            wal.append_command(CommandRef::AddApp { id: 1, app: &app })
                .unwrap();
            wal.append_command(CommandRef::UpdateExePath {
                id: 1,
                path: "C:/new/game.exe",
            })
            .unwrap();
            // Orphan update for a non-existent game ID must not panic.
            wal.append_command(CommandRef::UpdateName {
                id: 999,
                name: "ghost",
            })
            .unwrap();
            wal.flush().unwrap();
        }

        let db = init_db(&dir.0).unwrap();
        assert!(db.wal_warning.is_none());
        assert_eq!(db.wal_replayed, 4);
        assert_eq!(db.games.next_id, 2);
        assert_eq!(db.apps.next_id, 2);
        assert_eq!(db.games.games[&1].path.as_ref(), "C:/new/game.exe");
        assert_eq!(
            db.games.games[&1].link_exe[0].path.as_ref(),
            "C:/new/game.exe"
        );
    }

    #[test]
    fn torn_half_frame_is_truncated_reported_and_allows_subsequent_writes() {
        let dir = TempDir::new("torn-frame");
        let game1 = sample_game(1, "C:/g1.exe");
        let game2 = sample_game(2, "C:/g2.exe");

        {
            let mut wal = WalWriter::new(&dir.0).unwrap();
            wal.append_command(CommandRef::AddGame {
                id: 1,
                game: &game1,
            })
            .unwrap();
            wal.flush().unwrap();
        }

        let valid_len = std::fs::metadata(dir.0.join("log.wal")).unwrap().len();

        // Simulate a crash mid-write of a second record (half frame at tail).
        {
            let mut file = OpenOptions::new()
                .append(true)
                .open(dir.0.join("log.wal"))
                .unwrap();
            file.write_all(&[50, 0, 0, 0, 0x12, 0x34, 0x56, 0x78, 1, 2, 3])
                .unwrap();
            file.sync_all().unwrap();
        }

        let db = init_db(&dir.0).unwrap();
        assert!(db.wal_warning.is_some());
        assert_eq!(db.wal_replayed, 1);
        assert!(db.games.games.contains_key(&1));

        // The corrupt tail must have been truncated back to `valid_len`.
        let truncated_len = std::fs::metadata(dir.0.join("log.wal")).unwrap().len();
        assert_eq!(truncated_len, valid_len);

        // Appending a new command after recovery must succeed and replay cleanly.
        {
            let mut wal = WalWriter::new(&dir.0).unwrap();
            wal.append_command(CommandRef::AddGame {
                id: 2,
                game: &game2,
            })
            .unwrap();
            wal.flush().unwrap();
        }

        let db2 = init_db(&dir.0).unwrap();
        assert!(db2.wal_warning.is_none());
        assert_eq!(db2.wal_replayed, 2);
        assert!(db2.games.games.contains_key(&1));
        assert!(db2.games.games.contains_key(&2));
        assert_eq!(db2.games.next_id, 3);
    }

    #[test]
    fn failed_snapshot_keeps_buffered_commands_recoverable_and_retry_clears_them() {
        let dir = TempDir::new("buffered-snapshot");
        let game = sample_game(1, "C:/g1.exe");
        let mut games = Games::new();
        games.games.insert(1, game.clone());
        {
            let mut wal = WalWriter::new(&dir.0).unwrap();
            wal.append_command(CommandRef::AddGame { id: 1, game: &game })
                .unwrap();
        }
        assert_eq!(std::fs::metadata(dir.0.join("log.wal")).unwrap().len(), 0);
        // Fail after the WAL has been drained but before any snapshot replacement.
        std::fs::create_dir(dir.0.join("apps_temp.db")).unwrap();
        assert!(save_full_snapshot(
            &games,
            &Apps::new(),
            &Tokens::new(),
            &Settings::new(),
            &dir.0
        )
        .is_err());
        let recovered = init_db(&dir.0).unwrap();
        assert_eq!(recovered.wal_replayed, 1);
        assert_eq!(recovered.games.games[&1].name.as_ref(), "Sample");
        std::fs::remove_dir(dir.0.join("apps_temp.db")).unwrap();
        save_full_snapshot(
            &games,
            &Apps::new(),
            &Tokens::new(),
            &Settings::new(),
            &dir.0,
        )
        .unwrap();
        assert_eq!(std::fs::metadata(dir.0.join("log.wal")).unwrap().len(), 0);
        {
            let mut wal = WalWriter::new(&dir.0).unwrap();
            wal.append_command(CommandRef::UpdateName {
                id: 1,
                name: "After snapshot",
            })
            .unwrap();
            wal.flush().unwrap();
        }
        let recovered = init_db(&dir.0).unwrap();
        assert_eq!(recovered.wal_replayed, 1);
        assert_eq!(recovered.games.games[&1].name.as_ref(), "After snapshot");
    }
}
