use super::models::CommandRef;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

// Serialize complete appends, including rollback of a failed partial write.
static APPEND_LOCK: Mutex<()> = Mutex::new(());

pub struct WalWriter {
    pub file: File,
    _append_guard: MutexGuard<'static, ()>,
}

impl WalWriter {
    pub fn new(path: &Path) -> Result<Self, String> {
        let append_guard = APPEND_LOCK.lock().map_err(|_| "无法锁定 WAL")?;
        let path = path.join("log.wal");

        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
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
        let bytes = bincode::serialize(&cmd).map_err(|e| e.to_string())?;

        let original_length = self.file.metadata().map_err(|e| e.to_string())?.len();
        if let Err(error) = self.file.write_all(&bytes) {
            self.file
                .set_len(original_length)
                .map_err(|rollback| format!("WAL 写入失败: {error}; 回滚失败: {rollback}"))?;
            return Err(error.to_string());
        }
        if cfg!(debug_assertions) {
            println!("已经写入");
        }

        Ok(())
    }
}
