//! 从定制分支构建新版本，复用主工作区的更新脚本。
use crate::jobs::{Link, Msg};
use smooth_core::release::{Release, Version, REPO};
use smooth_platform::util::{self, sha256};
use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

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

/// 在接口限流时读取官方正式版页面的跳转目标。
pub fn latest() -> Option<Release> {
    let out = updater().arg("-Check").output().ok()?;
    let tag = std::str::from_utf8(&out.stdout).ok()?.trim();
    let version = Version::parse(tag)?;
    if !out.status.success() || tag != format!("v{version}") {
        return None;
    }
    Some(Release { version, page: format!("https://github.com/{REPO}/releases/tag/{tag}"), notes: vec![], url: String::new(), api: String::new(), size: 0, sum: String::new() })
}

pub fn build(link: &Link, version: Version) -> Result<Vec<u8>, String> {
    let mut child = updater().args(["-ExpectedTag", &format!("v{version}")]).spawn().map_err(|e| format!("无法启动定制更新脚本。{e}"))?;
    let mut error = String::from("更新失败，请查看 out/sync/update.log");
    let mut digest = String::new();
    for line in BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok) {
        if let Some(p) = line.strip_prefix("PROGRESS ").and_then(|s| s.parse::<u8>().ok()) {
            link.send(Msg::Fetched(f32::from(p.min(99)) / 100.0));
        } else if let Some(e) = line.strip_prefix("ERROR ") {
            error = e.chars().take(150).collect();
        } else if let Some(sum) = line.strip_prefix("READY ") {
            digest = sum.into();
        }
    }
    if !child.wait().is_ok_and(|s| s.success()) || digest.is_empty() {
        return Err(error);
    }
    let bytes = std::fs::read(source_root().join("out/sync/candidate.exe")).map_err(|e| e.to_string())?;
    if sha256(&bytes) != digest {
        return Err("构建文件已变化，请重试".into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_updater_uses_the_primary_checkout() {
        assert!(source_root().join("custom/update.ps1").is_file());
        assert!(source_root().join("CUSTOM.md").is_file());
    }
}
