use std::path::Path;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

pub fn normalized_exe_path(path: &Path) -> Option<String> {
    if path.as_os_str().is_empty() {
        return None;
    }
    let resolved = path
        .canonicalize()
        .or_else(|_| std::path::absolute(path))
        .ok()?;
    #[cfg(windows)]
    return Some(normalize_path_text(resolved.to_str()?));
    #[cfg(not(windows))]
    resolved.into_os_string().into_string().ok()
}

#[cfg(windows)]
fn normalize_path_text(path: &str) -> String {
    let text = path.replace('\\', "/").to_lowercase();
    if let Some(unc) = text.strip_prefix("//?/unc/") {
        format!("//{unc}")
    } else {
        text.strip_prefix("//?/").unwrap_or(&text).to_string()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessIdentity {
    pub pid: Pid,
    pub started: u64,
}

pub fn refresh(system: &mut System, identity: Option<ProcessIdentity>) {
    let pids = identity.map(|i| [i.pid]);
    let selection = pids
        .as_ref()
        .map(|p| ProcessesToUpdate::Some(p.as_slice()))
        .unwrap_or(ProcessesToUpdate::All);
    let fields = ProcessRefreshKind::nothing()
        .without_tasks()
        .with_exe(UpdateKind::OnlyIfNotSet);
    #[cfg(target_os = "linux")]
    let fields = fields.with_environ(UpdateKind::OnlyIfNotSet);
    system.refresh_processes_specifics(selection, true, fields);
}

fn select_process<'a>(
    expected: &str,
    candidates: impl Iterator<Item = (ProcessIdentity, Option<&'a Path>)>,
) -> Option<ProcessIdentity> {
    candidates
        .filter_map(|(identity, path)| {
            if identity.started == 0 {
                return None;
            }
            (normalized_exe_path(path?)?.as_str() == expected).then_some(identity)
        })
        .min_by_key(|i| (i.started, i.pid.as_u32()))
}

pub fn find_process(system: &System, expected: &str, _steam_id: u32) -> Option<ProcessIdentity> {
    // Proton runs a Wine executable. Steam tags its game processes with the app ID.
    #[cfg(target_os = "linux")]
    {
        let tag = std::ffi::OsString::from(format!("SteamAppId={_steam_id}"));
        if let Some(p) = system
            .processes()
            .values()
            .filter(|p| p.start_time() > 0 && p.environ().contains(&tag))
            .min_by_key(|p| (p.start_time(), p.pid().as_u32()))
        {
            return Some(ProcessIdentity {
                pid: p.pid(),
                started: p.start_time(),
            });
        }
    }
    select_process(
        expected,
        system.processes().values().map(|p| {
            (
                ProcessIdentity {
                    pid: p.pid(),
                    started: p.start_time(),
                },
                p.exe(),
            )
        }),
    )
}

pub fn is_running(system: &System, identity: ProcessIdentity) -> bool {
    system
        .process(identity.pid)
        .is_some_and(|p| p.start_time() == identity.started)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn normalizes_windows_path_forms() {
        let expected = normalized_exe_path(Path::new(r"C:\Games\中文\Game.exe"));
        for path in ["c:/games/中文/game.EXE", r"\\?\C:\Games\中文\GAME.exe"] {
            assert_eq!(normalized_exe_path(Path::new(path)), expected);
        }
        assert_eq!(
            normalize_path_text(r"\\?\UNC\server\share\game.exe"),
            normalize_path_text(r"\\server\share\GAME.exe")
        );
        assert_eq!(normalized_exe_path(Path::new("")), None);
    }

    #[test]
    fn matches_path_not_name_and_selects_oldest_then_pid() {
        let path = Path::new(r"C:\Games\One\game.exe");
        let expected = normalized_exe_path(path).unwrap();
        let identity = |pid, started| ProcessIdentity {
            pid: Pid::from_u32(pid),
            started,
        };
        let candidates = [
            (identity(1, 1), Some(Path::new(r"D:\Other\game.exe"))),
            (identity(2, 1), None),
            (identity(3, 20), Some(path)),
            (identity(5, 10), Some(path)),
            (identity(4, 10), Some(path)),
        ];
        assert_eq!(
            select_process(&expected, candidates.into_iter()),
            Some(identity(4, 10))
        );
        assert_eq!(
            select_process(&expected, candidates[..2].iter().copied()),
            None
        );
    }

    #[test]
    fn rejects_a_reused_pid() {
        let mut system = System::new();
        refresh(&mut system, None);
        let pid = Pid::from_u32(std::process::id());
        let identity = ProcessIdentity {
            pid,
            started: system.process(pid).unwrap().start_time(),
        };
        assert!(is_running(&system, identity));
        assert!(!is_running(
            &system,
            ProcessIdentity {
                started: identity.started + 1,
                ..identity
            }
        ));
    }

    #[test]
    fn live_process_is_found_only_at_its_actual_path() {
        let mut system = System::new();
        refresh(&mut system, None);
        let actual = std::env::current_exe().unwrap();
        let actual_path = normalized_exe_path(&actual).unwrap();
        assert!(find_process(&system, &actual_path, u32::MAX).is_some());
        let wrong_directory = std::env::temp_dir()
            .join("not-the-running-game")
            .join(actual.file_name().unwrap());
        assert!(find_process(
            &system,
            &normalized_exe_path(&wrong_directory).unwrap(),
            u32::MAX
        )
        .is_none());
    }
}
