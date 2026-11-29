use super::models::{Command, CommandRef};
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

pub const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;
pub const WAL_BUFFER_LIMIT: usize = 4 * 1024;

// Writers are short-lived; pending frames must survive between commands.
// One lock serializes buffering, disk writes, replays, and snapshot checkpoints.
static WAL_BUFFERS: Mutex<BTreeMap<PathBuf, WalBuffer>> = Mutex::new(BTreeMap::new());

struct WalBuffer {
    bytes: Vec<u8>,
    rollback_to: Option<u64>,
}

impl Default for WalBuffer {
    fn default() -> Self {
        Self {
            bytes: Vec::with_capacity(WAL_BUFFER_LIMIT),
            rollback_to: None,
        }
    }
}

fn lock_wal() -> Result<MutexGuard<'static, BTreeMap<PathBuf, WalBuffer>>, String> {
    WAL_BUFFERS.lock().map_err(|_| "无法锁定 WAL".to_string())
}

fn wal_path(path: &Path) -> Result<PathBuf, String> {
    // Resolve directory aliases so they share the same buffer.
    path.canonicalize()
        .map(|path| path.join("log.wal"))
        .map_err(|e| e.to_string())
}

fn rollback(file: &mut File, buffer: &mut WalBuffer) -> io::Result<()> {
    if let Some(length) = buffer.rollback_to {
        file.set_len(length)?;
        file.seek(SeekFrom::Start(length))?;
        file.sync_all()?;
        buffer.rollback_to = None;
    }
    Ok(())
}

fn flush_buffer(file: &mut File, buffer: &mut WalBuffer) -> Result<(), String> {
    // A failed rollback must be retried before any later append can reach disk.
    rollback(file, buffer).map_err(|e| format!("修复 WAL 写入失败: {e}"))?;
    if buffer.bytes.is_empty() {
        return Ok(());
    }
    let original_length = file.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
    if let Err(error) = file.write_all(&buffer.bytes).and_then(|_| file.sync_data()) {
        buffer.rollback_to = Some(original_length);
        rollback(file, buffer)
            .map_err(|rollback| format!("WAL 写入失败: {error}; 回滚失败: {rollback}"))?;
        return Err(error.to_string());
    }
    buffer.bytes.clear();
    // Do not retain a large allocation after an unusually large record.
    buffer.bytes.shrink_to(WAL_BUFFER_LIMIT);
    Ok(())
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
    file: File,
    path: PathBuf,
    buffers: MutexGuard<'static, BTreeMap<PathBuf, WalBuffer>>,
}

impl WalWriter {
    pub fn new(path: &Path) -> Result<Self, String> {
        let buffers = lock_wal()?;
        let path = wal_path(path)?;

        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|e| e.to_string())?;

        if cfg!(debug_assertions) {
            println!("获取WAL文件成功");
        }

        Ok(Self {
            file,
            path,
            buffers,
        })
    }

    pub fn append_command(&mut self, cmd: CommandRef) -> Result<(), String> {
        let payload = bincode::serialize(&cmd).map_err(|e| e.to_string())?;
        if payload.is_empty() || payload.len() > MAX_FRAME_LEN {
            return Err("WAL 记录长度异常".to_string());
        }

        let len = payload.len() as u32;
        let checksum = crc32(&payload);

        let buffer = self.buffers.entry(self.path.clone()).or_default();
        rollback(&mut self.file, buffer).map_err(|e| format!("修复 WAL 写入失败: {e}"))?;
        let previous_len = buffer.bytes.len();
        buffer.bytes.extend_from_slice(&len.to_le_bytes());
        buffer.bytes.extend_from_slice(&checksum.to_le_bytes());
        buffer.bytes.extend_from_slice(&payload);

        // Count actual encoded bytes, including the 8-byte header. Keep frames whole.
        if buffer.bytes.len() >= WAL_BUFFER_LIMIT {
            if let Err(error) = flush_buffer(&mut self.file, buffer) {
                // Earlier commands already succeeded; retain them for retry, but
                // reject this command because its caller will not update memory.
                buffer.bytes.truncate(previous_len);
                return Err(error);
            }
        }

        if cfg!(debug_assertions) {
            println!("已经接收一条WAL，待落盘 {} 字节", buffer.bytes.len());
        }

        Ok(())
    }

    // Explicitly drain the tail on orderly shutdown / before replacing snapshots.
    // Dropping a writer deliberately leaves small batches in the shared buffer.
    pub fn flush(&mut self) -> Result<(), String> {
        if let Some(buffer) = self.buffers.get_mut(&self.path) {
            flush_buffer(&mut self.file, buffer)?;
        }
        Ok(())
    }

    // Call only after a durable snapshot contains all accepted commands.
    pub fn clear(&mut self) -> Result<(), String> {
        self.file
            .set_len(0)
            .map_err(|e| format!("清空 WAL 失败: {e}"))?;
        self.file
            .sync_all()
            .map_err(|e| format!("同步清空后的 WAL 失败: {e}"))?;
        self.buffers.remove(&self.path);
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

pub fn replay_wal(path: &Path, mut apply: impl FnMut(Command)) -> Result<WalReplayResult, String> {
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
                corrupted_warning = Some(
                    "检测到上次异常退出导致日志解析失败，已丢弃损坏的最后一条记录".to_string(),
                );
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

// After a successful library replacement, old pending commands must not be
// appended to the imported library. On a failed replacement, retain them.
pub fn discard_wal_buffer(path: &Path) -> Result<(), String> {
    let mut buffers = lock_wal()?;
    buffers.remove(&wal_path(path)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::DailyPlayTime;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "quelplan-wal-buffer-{}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                NEXT_ID.fetch_add(1, Ordering::Relaxed),
            ));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn len(&self) -> u64 {
            std::fs::metadata(self.0.join("log.wal")).unwrap().len()
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = discard_wal_buffer(&self.0);
            let _ = std::fs::remove_file(self.0.join("log.wal"));
            let _ = std::fs::remove_dir(&self.0);
        }
    }

    fn deleted_ids(path: &Path) -> Vec<u32> {
        let mut ids = Vec::new();
        let result = replay_wal(path, |cmd| match cmd {
            Command::DeleteGame { id } => ids.push(id),
            _ => panic!("unexpected record"),
        })
        .unwrap();
        assert!(result.corrupted_warning.is_none());
        assert_eq!(result.replayed_count, ids.len());
        ids
    }

    #[test]
    fn encoded_sizes_include_frame_headers() {
        let size = |cmd: CommandRef| 8 + bincode::serialize(&cmd).unwrap().len();
        assert_eq!(size(CommandRef::UpdateAutoStart { yes: true }), 13);
        assert_eq!(size(CommandRef::DeleteGame { id: 1 }), 16);
        assert_eq!(size(CommandRef::UpdateLike { id: 1, like: true }), 17);
        assert_eq!(
            size(CommandRef::UpdateName {
                id: 1,
                name: "中文"
            }),
            30
        );
        assert_eq!(
            size(CommandRef::SetPlayTime {
                id: 1,
                play_time: 30,
                daily_play_times: [DailyPlayTime {
                    play_date: 0,
                    play_time: 0
                }; 7],
            }),
            136
        );
    }

    #[test]
    fn small_records_survive_writer_drops_and_flush_at_exact_threshold() {
        let dir = TestDirectory::new();
        for id in 0..255 {
            WalWriter::new(&dir.0)
                .unwrap()
                .append_command(CommandRef::DeleteGame { id })
                .unwrap();
        }
        assert_eq!(dir.len(), 0);
        assert!(deleted_ids(&dir.0).is_empty());
        // A directory alias must use the same buffer (256 * 16 = 4096).
        WalWriter::new(&dir.0.join("."))
            .unwrap()
            .append_command(CommandRef::DeleteGame { id: 255 })
            .unwrap();
        assert_eq!(dir.len(), 4096);
        assert_eq!(deleted_ids(&dir.0), (0..256).collect::<Vec<_>>());

        WalWriter::new(&dir.0)
            .unwrap()
            .append_command(CommandRef::DeleteGame { id: 256 })
            .unwrap();
        assert_eq!(dir.len(), 4096);
        WalWriter::new(&dir.0).unwrap().flush().unwrap();
        assert_eq!(dir.len(), 4112);
        WalWriter::new(&dir.0).unwrap().flush().unwrap();
        assert_eq!(deleted_ids(&dir.0), (0..257).collect::<Vec<_>>());
    }

    #[test]
    fn crossing_threshold_and_oversized_records_keep_complete_frames() {
        let dir = TestDirectory::new();
        for _ in 0..315 {
            WalWriter::new(&dir.0)
                .unwrap()
                .append_command(CommandRef::UpdateAutoStart { yes: true })
                .unwrap();
        }
        assert_eq!(dir.len(), 0); // 315 * 13 = 4095.
        WalWriter::new(&dir.0)
            .unwrap()
            .append_command(CommandRef::UpdateAutoStart { yes: false })
            .unwrap();
        assert_eq!(dir.len(), 4108);
        let name = "x".repeat(8192);
        WalWriter::new(&dir.0)
            .unwrap()
            .append_command(CommandRef::UpdateName { id: 1, name: &name })
            .unwrap();
        assert_eq!(dir.len(), 4108 + 8192 + 24);
        let mut last_name = None;
        let result = replay_wal(&dir.0, |cmd| {
            if let Command::UpdateName { name, .. } = cmd {
                last_name = Some(name);
            }
        })
        .unwrap();
        assert!(result.corrupted_warning.is_none());
        assert_eq!(result.replayed_count, 317);
        assert_eq!(last_name.as_deref(), Some(name.as_str()));
    }

    #[test]
    fn failed_batch_retains_accepted_records_and_excludes_rejected_command() {
        let dir = TestDirectory::new();
        let mut wal = WalWriter::new(&dir.0).unwrap();
        wal.append_command(CommandRef::DeleteGame { id: 1 })
            .unwrap();
        // A read-only handle deterministically fails both writing and rollback.
        wal.file = File::open(dir.0.join("log.wal")).unwrap();
        let failed = wal.append_command(CommandRef::UpdateName {
            id: 2,
            name: &"x".repeat(4096),
        });
        drop(wal);
        assert!(failed.is_err());
        assert_eq!(dir.len(), 0);
        // Reopening restores a writable handle; retry repairs and drains once.
        WalWriter::new(&dir.0).unwrap().flush().unwrap();
        assert_eq!(deleted_ids(&dir.0), vec![1]);
        WalWriter::new(&dir.0).unwrap().flush().unwrap();
        assert_eq!(dir.len(), 16);
    }

    #[test]
    fn concurrent_writers_share_one_batch_without_losing_records() {
        let dir = TestDirectory::new();
        std::thread::scope(|scope| {
            for worker in 0..4 {
                let path = &dir.0;
                scope.spawn(move || {
                    for offset in 0..64 {
                        WalWriter::new(path)
                            .unwrap()
                            .append_command(CommandRef::DeleteGame {
                                id: worker * 64 + offset,
                            })
                            .unwrap();
                    }
                });
            }
        });
        assert_eq!(dir.len(), 4096);
        let mut ids = deleted_ids(&dir.0);
        ids.sort_unstable();
        assert_eq!(ids, (0..256).collect::<Vec<_>>());
    }

    #[test]
    fn buffers_are_isolated_and_library_replacement_discards_only_old_pending_data() {
        let first = TestDirectory::new();
        let second = TestDirectory::new();
        WalWriter::new(&first.0)
            .unwrap()
            .append_command(CommandRef::DeleteGame { id: 1 })
            .unwrap();
        WalWriter::new(&second.0)
            .unwrap()
            .append_command(CommandRef::DeleteGame { id: 2 })
            .unwrap();
        discard_wal_buffer(&first.0).unwrap();
        WalWriter::new(&first.0)
            .unwrap()
            .append_command(CommandRef::DeleteGame { id: 3 })
            .unwrap();
        WalWriter::new(&first.0).unwrap().flush().unwrap();
        assert_eq!(deleted_ids(&first.0), vec![3]);
        assert_eq!(second.len(), 0);
        WalWriter::new(&second.0).unwrap().flush().unwrap();
        assert_eq!(deleted_ids(&second.0), vec![2]);
    }
}
