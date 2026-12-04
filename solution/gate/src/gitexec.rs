//! Running git from a hook, safely.
//!
//! gate runs git inside the operator's project, whose own config could make
//! git execute programs (`core.fsmonitor`, hooks) or reach the network. Every
//! git call in gate goes through `run`, which:
//! - turns those off with `-c` flags (`HARDENING`),
//! - passes arguments as argv, never through a shell,
//! - sets `GIT_OPTIONAL_LOCKS=0` (never take the index lock: hooks run in
//!   parallel with the operator's own git) and `GIT_TERMINAL_PROMPT=0`,
//! - gives git no stdin, so it can never wait for input,
//! - kills git after `timeout` and returns an error.
//!
//! Any exit status is returned as `Ok`: callers read it (`merge-base
//! --is-ancestor` answers "no" with exit 1). `check` turns a failure into an
//! error with git's stderr.

use anyhow::Context;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

/// Config overrides on every git call.
pub const HARDENING: &[&str] = &[
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.untrackedCache=false",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "protocol.allow=never",
];

/// The hardened command, not yet started: `git <HARDENING> -C <dir> <args>`.
pub fn command(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("--no-pager")
        .args(HARDENING)
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

/// Run `git <args>` in `dir`, hardened, and return its output whatever the
/// exit status. Errors only when git cannot start or runs longer than
/// `timeout` (git is then killed).
pub fn run(dir: &Path, args: &[&str], timeout: Duration) -> anyhow::Result<Output> {
    let what = format!("git {}", args.join(" "));
    let child = command(dir, args).spawn().with_context(|| format!("cannot start {what}"))?;
    wait_with_timeout(child, timeout, &what)
}

/// `out` if git succeeded, else an error naming the command, the status and
/// git's stderr.
pub fn check(out: Output, args: &[&str]) -> anyhow::Result<Output> {
    anyhow::ensure!(
        out.status.success(),
        "git {} failed ({}): {}",
        args.join(" "),
        out.status,
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(out)
}

/// Wait for `child`, reading its output as it comes (so a full pipe never
/// stalls it); kill it once `timeout` has passed.
fn wait_with_timeout(mut child: Child, timeout: Duration, what: &str) -> anyhow::Result<Output> {
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = vec![];
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            buf
        })
    };
    let stdout = drain(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let stderr = drain(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().with_context(|| format!("waiting for {what}"))? {
            break status;
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("{what} timed out after {timeout:?} and was killed");
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();
    Ok(Output { status, stdout, stderr })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const T: Duration = Duration::from_secs(10);

    #[test]
    fn command_carries_every_hardening_flag_and_env() {
        let cmd = command(Path::new("/x"), &["status"]);
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        for pair in HARDENING.chunks(2) {
            assert!(args.windows(2).any(|w| w[0] == pair[0] && w[1] == pair[1]), "{pair:?} missing from {args:?}");
        }
        let flag_end = args.iter().position(|a| a == "-C").unwrap();
        assert_eq!(&args[flag_end..], ["-C", "/x", "status"], "flags come before the subcommand");
        let envs: Vec<(String, String)> = cmd
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_string_lossy().into_owned(), v?.to_string_lossy().into_owned())))
            .collect();
        assert!(envs.contains(&("GIT_OPTIONAL_LOCKS".into(), "0".into())));
        assert!(envs.contains(&("GIT_TERMINAL_PROMPT".into(), "0".into())));
    }

    #[test]
    fn a_repos_fsmonitor_does_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let plain = |args: &[&str]| Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap();
        assert!(plain(&["init", "-q"]).status.success());
        let marker = dir.path().join("fsmonitor-ran");
        let script = dir.path().join("monitor.sh");
        std::fs::write(&script, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(plain(&["config", "core.fsmonitor", script.to_str().unwrap()]).status.success());
        plain(&["ls-files", "-o"]);
        assert!(marker.exists(), "test setup: plain git should run the fsmonitor");
        std::fs::remove_file(&marker).unwrap();
        run(dir.path(), &["ls-files", "-o"], T).unwrap();
        run(dir.path(), &["status", "--porcelain"], T).unwrap();
        assert!(!marker.exists(), "hardened git ran the repo's core.fsmonitor");
    }

    #[test]
    fn non_zero_exit_is_returned_and_check_reports_it() {
        let dir = tempfile::tempdir().unwrap();
        let out = run(dir.path(), &["rev-parse", "HEAD"], T).unwrap();
        assert!(!out.status.success());
        let err = check(out, &["rev-parse", "HEAD"]).unwrap_err().to_string();
        assert!(err.contains("git rev-parse HEAD failed"), "{err}");
        assert!(err.to_lowercase().contains("not a git repository"), "{err}");
    }

    #[test]
    fn a_slow_child_is_killed_at_the_timeout() {
        let child = Command::new("sleep").arg("5").stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let start = Instant::now();
        let err = wait_with_timeout(child, Duration::from_millis(100), "sleep 5").unwrap_err().to_string();
        assert!(err.contains("timed out"), "{err}");
        assert!(start.elapsed() < Duration::from_secs(2), "not killed: {:?}", start.elapsed());
    }

    #[test]
    fn large_output_does_not_stall() {
        let child = Command::new("sh")
            .args(["-c", "head -c 1000000 /dev/zero; head -c 200000 /dev/zero >&2"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let out = wait_with_timeout(child, T, "sh").unwrap();
        assert_eq!((out.stdout.len(), out.stderr.len()), (1_000_000, 200_000));
    }
}
