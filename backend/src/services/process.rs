//! Everything platform-specific about running a shell command line, in one place —
//! `services::job_store` and `tools::os::execute_command` both build their processes
//! through this, so supporting another platform means touching exactly this file. Only
//! the `unix` and `windows` branches are written; every other target is treated like
//! Unix.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

/// Environment variables set with `os.env_write`, given to every command this backend runs from then on (until
/// it restarts). Kept here and not in the backend's own environment: changing that while other threads may be
/// reading it is undefined behaviour (which is why `std::env::set_var` is `unsafe`), and the backend itself has
/// no use for them.
static COMMAND_ENV: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

/// Sets `key` for the commands run from now on, returning the value they would have seen before.
pub fn set_command_env(key: &str, value: &str) -> Option<String> {
    let previous = command_env_var(key);
    COMMAND_ENV.lock().unwrap().insert(key.to_string(), value.to_string());
    previous
}

/// The value of `key` a command run now would see.
pub fn command_env_var(key: &str) -> Option<String> {
    COMMAND_ENV.lock().unwrap().get(key).cloned().or_else(|| std::env::var(key).ok())
}

/// Every variable a command run now would see.
pub fn command_env() -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = std::env::vars().collect();
    env.extend(COMMAND_ENV.lock().unwrap().clone());
    env
}

/// A `Command` that runs `command_line` through the platform's shell: `sh -c` on
/// everything but Windows, `cmd /C` there. `workdir`, when given, is where it starts.
pub fn shell_command(command_line: &str, workdir: Option<PathBuf>) -> tokio::process::Command {
    #[cfg(windows)]
    let mut command = {
        let mut command = tokio::process::Command::new("cmd");
        command.arg("/C").arg(command_line);
        command
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut command = tokio::process::Command::new("sh");
        command.arg("-c").arg(command_line);
        command
    };

    if let Some(workdir) = workdir {
        command.current_dir(workdir);
    }
    command.envs(COMMAND_ENV.lock().unwrap().clone());
    command
}

/// Puts the command in a process group/tree of its own, so [`kill_process_tree`] can
/// later take out everything it started without touching anything else — and so a
/// terminal-style signal aimed at the backend's own group never reaches it.
pub fn detach(command: &mut tokio::process::Command) {
    #[cfg(unix)]
    command.process_group(0);

    #[cfg(windows)]
    {
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }

    #[cfg(not(any(unix, windows)))]
    let _ = command;
}

/// Asks `pid` and everything it started to exit cleanly (`SIGTERM` to the whole process
/// group on Unix, where `detach` made `pid` its leader). Best-effort — a process that's
/// already gone is not an error.
pub async fn terminate_process_tree(pid: u32) {
    #[cfg(unix)]
    {
        let _ = tokio::process::Command::new("sh")
            .arg("-c")
            .arg(format!("kill -s TERM -- -{pid}"))
            .status()
            .await;
    }

    #[cfg(not(unix))]
    {
        let _ = tokio::task::spawn_blocking(move || kill_descendants(pid)).await;
    }
}

/// Kills `pid` and everything it started. On Unix that's the whole process group
/// (`detach` made `pid` its leader), which also reaches anything the tree re-parented
/// away from it; elsewhere it walks parent links to find the descendants. Best-effort
/// — a process that's already gone is not an error.
pub async fn kill_process_tree(pid: u32) {
    #[cfg(unix)]
    {
        // `kill -s KILL -- -PID` (not `-9`, and not `-9 --`): the only spelling that
        // both dash and bash accept for a process-group target.
        let _ = tokio::process::Command::new("sh")
            .arg("-c")
            .arg(format!("kill -s KILL -- -{pid}"))
            .status()
            .await;
    }

    #[cfg(not(unix))]
    {
        let _ = tokio::task::spawn_blocking(move || kill_descendants(pid)).await;
    }
}

/// Kills `root` and every process descending from it, deepest first so a parent can't
/// respawn a child that was just killed.
#[cfg_attr(unix, allow(dead_code))]
fn kill_descendants(root: u32) {
    use sysinfo::{Pid, ProcessesToUpdate, System};

    let mut system = System::new();
    system.refresh_processes(ProcessesToUpdate::All, true);

    let mut tree = vec![Pid::from_u32(root)];
    let mut index = 0;
    while index < tree.len() {
        let parent = tree[index];
        for (pid, process) in system.processes() {
            if process.parent() == Some(parent) && !tree.contains(pid) {
                tree.push(*pid);
            }
        }
        index += 1;
    }

    for pid in tree.into_iter().rev() {
        if let Some(process) = system.process(pid) {
            process.kill();
        }
    }
}

/// Whether process `pid` is the one that started at `started_at` (within a few seconds): a pid recorded before a
/// restart can by now belong to another program, after a reboot most of all, and a process group is only ever
/// killed when its leader is the one that was recorded.
pub fn started_around(pid: u32, started_at: chrono::DateTime<chrono::Utc>) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

    const TOLERANCE_SECS: i64 = 10;
    let pid = Pid::from_u32(pid);
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, ProcessRefreshKind::nothing());
    system
        .process(pid)
        .is_some_and(|process| (process.start_time() as i64 - started_at.timestamp()).abs() <= TOLERANCE_SECS)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_process_is_recognised_by_when_it_started() {
        let started_at = chrono::Utc::now();
        let mut child = shell_command("sleep 30", None).spawn().unwrap();
        let pid = child.id().unwrap();
        assert!(started_around(pid, started_at));
        assert!(!started_around(pid, started_at - chrono::Duration::hours(1)), "the same pid, started another time");
        child.kill().await.unwrap();
        let _ = child.wait().await;
        assert!(!started_around(pid, started_at), "a process that's gone");
    }
}
