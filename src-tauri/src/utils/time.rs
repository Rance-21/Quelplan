use crate::services::launch::GameProcess;
use crate::services::play_time::{checkpoint, SessionHandle};
use crate::services::process_tracking::{find_process, is_running, normalized_exe_path, refresh};
use chrono::NaiveDate;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use sysinfo::System;
use tauri::AppHandle;
use tokio::task;

pub fn date_string_to_u64(date_str: &str) -> Option<u64> {
    let naive_date = NaiveDate::parse_from_str(date_str, "%Y-%m-%d").ok()?;

    let naive_datetime = naive_date.and_hms_opt(0, 0, 0)?;

    // 获取 Unix 时间戳（返回的是 i64 类型的秒数）
    let timestamp_i64 = naive_datetime.and_utc().timestamp();

    // 1970年之前的日期时间戳是负数，直接转 u64 会溢出报错，所以要加个判断
    if timestamp_i64 >= 0 {
        Some(timestamp_i64 as u64)
    } else {
        None // 如果日期在 1970 年之前，这里选择返回 None
    }
}

pub fn get_current_timestamp() -> u64 {
    let now = SystemTime::now();
    let since_the_epoch = now.duration_since(UNIX_EPOCH).expect("系统时间倒流了！");

    since_the_epoch.as_secs() // 返回 u64 级别的秒数
}

pub async fn record_play_time(
    child: &mut GameProcess,
    app: &AppHandle,
    session: Arc<SessionHandle>,
) -> Result<(), String> {
    // spawn_game returns only after a successful normal/elevated start.
    if !session.start()? {
        return Ok(());
    }
    let result = child.wait_exit().await;
    session.finish()?;
    checkpoint(app)?;
    result
}

pub fn parse_steam_date(date_str: &str) -> Option<u64> {
    // 遍历字符串，以"任何不是 ASCII 数字的字符"作为分隔符进行切割
    let numbers: Vec<u32> = date_str
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty()) // 过滤掉因为连续中文字符切出来的空字符串
        .filter_map(|s| s.parse::<u32>().ok()) // 安全地将其转换为 u32
        .collect();

    //必须严格拿到 3 个数字 (年, 月, 日)
    if numbers.len() >= 3 {
        let year = numbers[0] as i32; // chrono 的年份需要 i32
        let month = numbers[1];
        let day = numbers[2];

        // 防止非法的离谱日期 (比如 2月30日)
        if let Some(date) = NaiveDate::from_ymd_opt(year, month, day) {
            // 将日期强行对齐到当天的午夜 00:00:00 (UTC 时间)
            if let Some(datetime) = date.and_hms_opt(0, 0, 0) {
                // 转换为距离 1970-01-01 的绝对秒数
                let timestamp = datetime.and_utc().timestamp();

                // 确保时间戳是正数 (排除 1970 年之前的古董游戏异常数据)
                if timestamp >= 0 {
                    return Some(timestamp as u64);
                }
            }
        }
    }

    None
}

pub async fn record_steam_time(
    app: &AppHandle,
    steam_id: u32,
    exe_path: &str,
    session: Arc<SessionHandle>,
) -> Result<(), String> {
    let expected = normalized_exe_path(Path::new(exe_path))
        .ok_or_else(|| format!("无法解析 Steam 游戏路径: {exe_path}"))?;
    let tracking_session = Arc::clone(&session);
    let tracking = task::spawn_blocking(move || -> Result<(), String> {
        let mut system = System::new();
        let wait_started = Instant::now();
        let mut identity = loop {
            if !tracking_session.is_valid() {
                return Ok(());
            }
            refresh(&mut system, None);
            if let Some(identity) = find_process(&system, &expected, steam_id) {
                break identity;
            }
            if wait_started.elapsed() >= Duration::from_secs(60) {
                return Err(format!(
                    "等待 Steam 游戏进程启动超时（需核对完整路径）: {expected}"
                ));
            }
            std::thread::sleep(Duration::from_secs(2));
        };
        if !tracking_session.start()? {
            return Ok(());
        }
        loop {
            std::thread::sleep(Duration::from_secs(2));
            if !tracking_session.is_valid() {
                return Ok(());
            }
            refresh(&mut system, Some(identity));
            if is_running(&system, identity) {
                continue;
            }
            if cfg!(target_os = "linux") {
                refresh(&mut system, None);
                if let Some(next) = find_process(&system, &expected, steam_id) {
                    identity = next;
                    continue;
                }
            }
            break;
        }
        tracking_session.finish()
    })
    .await
    .map_err(|e| format!("后台追踪线程崩溃: {e}"));
    session.finish()?;
    checkpoint(app)?;
    tracking?
}
