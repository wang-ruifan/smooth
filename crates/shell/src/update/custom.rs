//! 从定制分支构建新版本，复用主工作区的更新脚本。
use crate::jobs::{Link, Msg};
use smooth_core::release::{Release, Version, REPO};
use smooth_platform::util::{self, sha256};
use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

fn valid_commit(id: &str) -> bool {
    id.len() == 40 && id.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

/// 读取构建时写入的提交号，避免把源码进度当作程序版本。
pub fn revision() -> Option<&'static str> {
    option_env!("SMOOTH_CUSTOM_COMMIT").filter(|id| valid_commit(id))
}

/// 固定源仓库路径，避免安装后从程序所在目录执行脚本。
pub fn source_root() -> &'static Path {
    match option_env!("SMOOTH_CUSTOM_ROOT") {
        Some(root) => Path::new(root),
        None => Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).unwrap(),
    }
}

fn updater() -> Command {
    let mut c = Command::new(util::system(r"WindowsPowerShell\v1.0\powershell.exe"));
    c.current_dir(source_root())
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(source_root().join("custom/update.ps1"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0);
    c
}

/// 允许在编辑 custom 时检查更新，避开正在合并的正式版。
fn can_check_custom(root: &Path) -> bool {
    if root.join("out/sync/work").exists() {
        return false;
    }
    Command::new("git")
        .current_dir(root)
        .args(["branch", "--show-current"])
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0)
        .output()
        .is_ok_and(|out| out.status.success() && out.stdout.trim_ascii_end() == b"custom")
}

pub fn remote_commit() -> Option<String> {
    if !can_check_custom(source_root()) {
        return None;
    }
    let out = updater().args(["-Custom", "-Check"]).output().ok()?;
    let id = std::str::from_utf8(&out.stdout).ok()?.trim();
    (out.status.success() && valid_commit(id)).then(|| id.to_owned())
}

pub fn should_sync(running: &str, remote: &str, failed: &str) -> bool {
    valid_commit(running) && valid_commit(remote) && remote != running && remote != failed
}

/// 在接口限流时读取官方正式版页面的跳转目标。
pub fn latest() -> Option<Release> {
    let out = updater().arg("-Check").output().ok()?;
    let tag = std::str::from_utf8(&out.stdout).ok()?.trim();
    let version = Version::parse(tag)?;
    if !out.status.success() || tag != format!("v{version}") {
        return None;
    }
    Some(Release { version, page: format!("https://github.com/{REPO}/releases/tag/{tag}"), notes: vec![], url: String::new(), size: 0, sum: String::new() })
}

pub struct Candidate {
    pub bytes: Vec<u8>,
    pub version: Version,
    pub commit: String,
}

pub fn build(link: &Link, version: Version) -> Result<Candidate, String> {
    let pid = std::process::id().to_string();
    run(link, updater().args(["-ExpectedTag", &format!("v{version}"), "-OwnerPid", &pid]), Some(version), None)
}

pub fn build_commit(link: &Link, commit: &str) -> Result<Candidate, String> {
    let running = revision().ok_or("当前程序缺少定制提交号。")?;
    run(link, updater().args(["-Custom", "-ExpectedCommit", commit, "-RunningCommit", running]), None, Some(commit))
}

fn candidate_id(line: &str, version: Option<Version>, commit: Option<&str>) -> Option<(Version, String)> {
    let (v, id) = line.split_once(' ')?;
    let v = Version::parse(v)?;
    (valid_commit(id) && v >= Version::own() && version.is_none_or(|expected| v == expected) && commit.is_none_or(|expected| id == expected)).then(|| (v, id.into()))
}

fn progress(line: &str) -> Option<Msg> {
    if let Some(status) = line.strip_prefix("REVIEW ") {
        return Some(Msg::Review(status.into()));
    }
    let p = line.strip_prefix("PROGRESS ")?.parse::<u8>().ok()?;
    Some(Msg::Fetched(f32::from(p.min(99)) / 100.0))
}

fn run(link: &Link, command: &mut Command, version: Option<Version>, commit: Option<&str>) -> Result<Candidate, String> {
    let mut child = command.spawn().map_err(|e| format!("无法启动定制更新脚本。{e}"))?;
    let mut error = String::from("更新失败，请查看 out/sync/update.log");
    let mut digest = String::new();
    let mut candidate = None;
    for line in BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok) {
        if let Some(msg) = progress(&line) {
            link.send(msg);
        } else if let Some(e) = line.strip_prefix("ERROR ") {
            error = e.chars().take(150).collect();
        } else if let Some(info) = line.strip_prefix("CANDIDATE ") {
            candidate = candidate_id(info, version, commit);
        } else if let Some(sum) = line.strip_prefix("READY ") {
            digest = sum.into();
        }
    }
    if !child.wait().is_ok_and(|s| s.success()) || digest.is_empty() {
        return Err(error);
    }
    let (version, commit) = candidate.ok_or("构建的版本或提交与更新目标不匹配。")?;
    let bytes = std::fs::read(source_root().join("out/sync/candidate.exe")).map_err(|e| e.to_string())?;
    if sha256(&bytes) != digest {
        return Err("构建文件已变化，请重试".into());
    }
    Ok(Candidate { bytes, version, commit })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_keeps_the_update_busy_until_validation_resumes() {
        use crate::state::{Stage, Update};
        let Some(Msg::Review(status)) = progress("REVIEW 等待选择") else { panic!() };
        assert_eq!(status, "等待选择");
        let update = Update { stage: Stage::Review(status), ..Update::default() };
        assert!(update.busy());
        assert!(matches!(progress("PROGRESS 35"), Some(Msg::Fetched(v)) if v == 0.35));
        assert!(progress("ERROR 比对失败").is_none());
    }

    #[test]
    fn custom_updater_uses_the_primary_checkout() {
        assert!(source_root().join("custom/update.ps1").is_file());
        assert!(source_root().join("CUSTOM.md").is_file());
    }

    #[test]
    fn custom_checks_continue_with_local_edits() {
        let root = std::env::temp_dir().join(format!("smooth-custom-check-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let git = |args: &[&str]| assert!(Command::new("git").current_dir(&root).args(args).output().unwrap().status.success());
        git(&["init", "-b", "custom"]);
        std::fs::write(root.join("tracked"), "staged").unwrap();
        git(&["add", "tracked"]);
        std::fs::write(root.join("tracked"), "editing").unwrap();
        std::fs::write(root.join("new"), "untracked").unwrap();
        assert!(can_check_custom(&root));
        std::fs::create_dir_all(root.join("out/sync/work")).unwrap();
        assert!(!can_check_custom(&root));
        std::fs::remove_dir(root.join("out/sync/work")).unwrap();
        git(&["symbolic-ref", "HEAD", "refs/heads/other"]);
        assert!(!can_check_custom(&root));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn custom_follows_new_commits_and_skips_rolled_back_builds() {
        let (a, b, c) = ("1".repeat(40), "2".repeat(40), "3".repeat(40));
        assert!(should_sync(&a, &b, ""));
        assert!(!should_sync(&b, &b, ""));
        assert!(!should_sync(&a, &b, &b));
        assert!(should_sync(&a, &c, &b));
        for id in ["", "custom", &a[..12], &"z".repeat(40)] {
            assert!(!should_sync(&a, id, ""));
        }
    }

    #[test]
    fn custom_accepts_the_same_version_only_for_the_requested_commit() {
        let (a, b) = ("1".repeat(40), "2".repeat(40));
        let own = Version::own();
        let line = format!("{own} {a}");
        assert_eq!(candidate_id(&line, None, Some(&a)), Some((own, a.clone())));
        assert_eq!(candidate_id(&line, None, Some(&b)), None);
        assert_eq!(candidate_id(&line, Some(Version(9, 9, 9)), None), None);
        assert_eq!(candidate_id(&format!("0.0.0 {a}"), None, Some(&a)), None);
        assert_eq!(candidate_id("1.2.3 bad", None, None), None);
    }
}
