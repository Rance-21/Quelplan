use super::models::{Command, CommandRef};
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

pub const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;

// Serialize all WAL appends, replays, and truncations across threads.
static WAL_LOCK: Mutex<()> = Mutex::new(());

pub fn lock_wal() -> Result<MutexGuard<'static, ()>, String> {
    WAL_LOCK.lock().map_err(|_| "无法锁定 WAL".to_string())
}

#[inline]
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

pub struct WalReplayResult {
    pub replayed_count: usize,
    pub corrupted_warning: Option<String>,
}

pub struct WalWriter {
    pub file: File,
    _append_guard: MutexGuard<'static, ()>,
}

impl WalWriter {
    pub fn new(path: &Path) -> Result<Self, String> {
        let append_guard = lock_wal()?;
        let wal_path = path.join("log.wal");

        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(wal_path)
            .map_err(|e| e.to_string())?;

        if cfg!(debug_assertions) {
            println!("获取WAL文件成功");
        }

        Ok(Self {
            file,
            _append_guard: append_guard,
        })
    }

    pub fn append_command(&mut self, cmd: CommandRef) -> Result<(), String> {
        let payload = bincode::serialize(&cmd).map_err(|e| e.to_string())?;
        if payload.is_empty() || payload.len() > MAX_FRAME_LEN {
            return Err("WAL 记录长度异常".to_string());
        }

        let len = payload.len() as u32;
        let checksum = crc32(&payload);

        let mut frame = Vec::with_capacity(8 + payload.len());
        frame.extend_from_slice(&len.to_le_bytes());
        frame.extend_from_slice(&checksum.to_le_bytes());
        frame.extend_from_slice(&payload);

        let original_length = self
            .file
            .seek(SeekFrom::End(0))
            .map_err(|e| e.to_string())?;

        if let Err(error) = self
            .file
            .write_all(&frame)
            .and_then(|_| self.file.sync_data())
        {
            self.file
                .set_len(original_length)
                .and_then(|_| self.file.seek(SeekFrom::Start(original_length)).map(|_| ()))
                .and_then(|_| self.file.sync_all())
                .map_err(|rollback| format!("WAL 写入失败: {error}; 回滚失败: {rollback}"))?;
            return Err(error.to_string());
        }

        if cfg!(debug_assertions) {
            println!("已经写入并落盘一条WAL");
        }

        Ok(())
    }
}

fn read_len_prefix(reader: &mut impl Read, buf: &mut [u8; 4]) -> io::Result<usize> {
    let mut read_bytes = 0;
    while read_bytes < 4 {
        match reader.read(&mut buf[read_bytes..]) {
            Ok(0) => break,
            Ok(n) => read_bytes += n,
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(read_bytes)
}

pub fn replay_wal(
    path: &Path,
    mut apply: impl FnMut(Command),
) -> Result<WalReplayResult, String> {
    let _guard = lock_wal()?;
    let wal_path = path.join("log.wal");
    if !wal_path.exists() {
        return Ok(WalReplayResult {
            replayed_count: 0,
            corrupted_warning: None,
        });
    }

    if cfg!(debug_assertions) {
        println!("wal路径存在，开始读取数据");
    }

    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&wal_path)
        .map_err(|e| format!("无法打开wal文件 {}", e))?;
    let mut reader = BufReader::new(file);

    let mut valid_len: u64 = 0;
    let mut replayed_count: usize = 0;
    let mut corrupted_warning: Option<String> = None;

    loop {
        let mut len_bytes = [0u8; 4];
        let read_count = match read_len_prefix(&mut reader, &mut len_bytes) {
            Ok(n) => n,
            Err(_) => {
                corrupted_warning =
                    Some("检测到上次异常退出导致日志半帧，已丢弃未写完的最后一条记录".to_string());
                break;
            }
        };

        if read_count == 0 {
            break;
        }
        if read_count < 4 {
            corrupted_warning =
                Some("检测到上次异常退出导致日志半帧，已丢弃未写完的最后一条记录".to_string());
            break;
        }

        let frame_len = u32::from_le_bytes(len_bytes) as usize;
        if frame_len == 0 || frame_len > MAX_FRAME_LEN {
            corrupted_warning =
                Some("检测到上次异常退出导致日志损坏，已截断损坏的日志尾部".to_string());
            break;
        }

        let mut crc_bytes = [0u8; 4];
        if reader.read_exact(&mut crc_bytes).is_err() {
            corrupted_warning =
                Some("检测到上次异常退出导致日志半帧，已丢弃未写完的最后一条记录".to_string());
            break;
        }
        let expected_crc = u32::from_le_bytes(crc_bytes);

        let mut payload = vec![0u8; frame_len];
        if reader.read_exact(&mut payload).is_err() {
            corrupted_warning =
                Some("检测到上次异常退出导致日志半帧，已丢弃未写完的最后一条记录".to_string());
            break;
        }

        if crc32(&payload) != expected_crc {
            corrupted_warning =
                Some("检测到上次异常退出导致日志校验失败，已丢弃损坏的最后一条记录".to_string());
            break;
        }

        let mut cursor = Cursor::new(&payload);
        match bincode::deserialize_from::<_, Command>(&mut cursor) {
            Ok(cmd) if cursor.position() == payload.len() as u64 => {
                apply(cmd);
                valid_len += (8 + frame_len) as u64;
                replayed_count += 1;
                if cfg!(debug_assertions) {
                    println!("已经读取一条wal");
                }
            }
            _ => {
                corrupted_warning =
                    Some("检测到上次异常退出导致日志解析失败，已丢弃损坏的最后一条记录".to_string());
                break;
            }
        }
    }

    let mut file = reader.into_inner();
    if corrupted_warning.is_some() {
        file.set_len(valid_len)
            .and_then(|_| file.seek(SeekFrom::Start(valid_len)).map(|_| ()))
            .and_then(|_| file.sync_all())
            .map_err(|e| format!("截断修复损坏的 WAL 失败: {}", e))?;
    }

    Ok(WalReplayResult {
        replayed_count,
        corrupted_warning,
    })
}

pub fn clear_wal(path: &Path) -> Result<(), String> {
    let _guard = lock_wal()?;
    let wal_path = path.join("log.wal");
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(wal_path)
        .map_err(|e| format!("清空 WAL 失败: {}", e))?;
    file.sync_all()
        .map_err(|e| format!("同步清空后的 WAL 失败: {}", e))
}
