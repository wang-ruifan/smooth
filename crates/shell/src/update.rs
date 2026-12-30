//! 同步正式版或个人分支并验证定制构建，启动失败时恢复旧程序。
mod custom;
pub use custom::{revision, should_sync, source_root};

use crate::jobs::{Link, Msg};
use crate::{guard, win};
use smooth_core::i18n::tr;
use smooth_core::release::{self, Memory, Release, REPO};
use smooth_core::store;
use smooth_platform::util::thread;
use smooth_platform::web;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use windows::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, DETACHED_PROCESS};

/// What came of looking for a new version.
pub enum Answer {
    Newest(Release),
    /// There is no release, or none this program could use.
    Nothing,
    Silence,
}

/// What is remembered between two runs.
pub fn memory_file() -> PathBuf {
    crate::app::file("update.json")
}
fn exe() -> PathBuf {
    std::env::current_exe().unwrap_or_default()
}
/// The files next to the program that updating needs: the one to come and the one before.
fn new(exe: &Path) -> PathBuf {
    exe.with_extension("new.exe")
}
fn old(exe: &Path) -> PathBuf {
    exe.with_extension("old.exe")
}
/// Once nobody needs them any more.
pub fn clean() {
    clean_beside(&exe());
}
pub fn clean_beside(exe: &Path) {
    for f in [new(exe), old(exe)] {
        let _ = std::fs::remove_file(f);
    }
}

/// 仅在正式版接口请求失败且未返回 404 时改查发布页。
fn official_release(result: windows::core::Result<String>, fallback: impl FnOnce() -> Option<Release>) -> Answer {
    match result {
        Ok(text) => release::read(&text).map_or(Answer::Nothing, Answer::Newest),
        Err(e) if web::missing(&e) => Answer::Nothing,
        Err(_) => fallback().map_or(Answer::Silence, Answer::Newest),
    }
}

pub fn look(link: &Link) {
    let link = link.clone();
    thread("update", move || {
        let result = web::get(&format!("https://api.github.com/repos/{REPO}/releases/latest"));
        link.send(Msg::Release(official_release(result, custom::latest)));
    });
}

pub fn look_custom(link: &Link) {
    let link = link.clone();
    thread("custom-update", move || link.send(Msg::CustomHead(custom::remote_commit())));
}

pub fn sync_custom(link: &Link, commit: String, trial: bool) {
    let link = link.clone();
    thread("custom-update", move || {
        let done = custom::download_commit(&link, &commit).and_then(|b| replace(&exe(), &b, trial));
        link.send(Msg::Updated(done));
    });
}

/// 只安装通过检查的本地构建。
pub fn fetch(link: &Link, r: Release, trial: bool) {
    let link = link.clone();
    thread("update", move || {
        let done = custom::build(&link, r.version).and_then(|b| replace(&exe(), &b, trial));
        link.send(Msg::Updated(done));
    });
}

fn replace(exe: &Path, candidate: &custom::Candidate, trial: bool) -> Result<(), String> {
    let (new, old) = (new(exe), old(exe));
    let write = || {
        use std::io::Write;
        let mut f = std::fs::File::create(&new)?;
        f.write_all(&candidate.bytes)?;
        f.sync_all()
    };
    // A folder that belongs to administrators, for example.
    write().map_err(|e| format!("{} {e}", tr("Smooth cannot change its own file:")))?;
    if says(&new, "--version").as_deref() != Some(&format!("{} {}", smooth_core::APP, candidate.version)) || says(&new, "--custom-commit").as_ref() != Some(&candidate.commit) {
        let _ = std::fs::remove_file(&new);
        return Err(tr("The new version does not start on this computer").into());
    }
    make_room(&old, Duration::from_secs(30));
    // Windows lets a program that is running be renamed, but not overwritten.
    let swapped = std::fs::rename(exe, &old).and_then(|_| std::fs::rename(&new, exe).inspect_err(|_| drop(std::fs::rename(&old, exe))));
    swapped.map_err(|e| format!("{} {e}", tr("Smooth cannot change its own file:")))?;
    let mut c = Command::new(&old);
    c.args(["--handover", &std::process::id().to_string(), &candidate.version.to_string(), &candidate.commit]).args(trial.then_some("--try"));
    c.creation_flags(CREATE_NEW_PROCESS_GROUP.0 | DETACHED_PROCESS.0).spawn().map(drop).map_err(|e| {
        let _ = std::fs::rename(exe, &new);
        let _ = std::fs::rename(&old, exe);
        e.to_string()
    })
}
/// Right after an update the program before it still watches over this one, and Windows keeps the file of whatever is running.
fn make_room(old: &Path, time: Duration) {
    let since = Instant::now();
    while std::fs::remove_file(old).is_err() && old.exists() && since.elapsed() < time {
        std::thread::sleep(Duration::from_millis(200));
    }
}
/// 限时读取候选程序的版本或提交号。
fn says(exe: &Path, arg: &str) -> Option<String> {
    let mut p = Command::new(exe).arg(arg).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).creation_flags(CREATE_NO_WINDOW.0).spawn().ok()?;
    // Whoever looks for viruses wants to see a new program first, and may take a while.
    let end = wait(&mut p, Duration::from_secs(20));
    if end.is_none() {
        let _ = p.kill();
    }
    let out = p.wait_with_output().ok()?;
    end.filter(|ok| *ok).map(|_| String::from_utf8_lossy(&out.stdout).trim().to_string())
}
/// `Some(true)`: it has ended well. `None`: it is still running after that time.
fn wait(p: &mut Child, time: Duration) -> Option<bool> {
    let since = Instant::now();
    loop {
        if let Ok(Some(s)) = p.try_wait() {
            return Some(s.success());
        }
        if since.elapsed() > time {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The old program, started under its new name: wait for the running copy to end, start the new one,
/// and take its place again if it ends badly or never gets anywhere.
pub fn hand_over(pid: u32, version: &str, commit: &str, args: &[String]) {
    if !guard::ended(pid, Duration::from_secs(20)) {
        smooth_platform::wins::end(pid);
    }
    let me = exe();
    // smooth.old.exe → smooth.exe
    let exe = me.with_extension("").with_extension("exe");
    if exe == me {
        return;
    }
    let start = || Command::new(&exe).args(args).creation_flags(CREATE_NEW_PROCESS_GROUP.0 | DETACHED_PROCESS.0).spawn();
    let ok = start().is_ok_and(|mut p| match wait(&mut p, Duration::from_secs(20)) {
        // Somebody may have closed it already.
        Some(ok) => ok,
        None if win::there() => true,
        None => {
            let _ = p.kill();
            false
        }
    });
    if ok {
        return;
    }
    // Its guard may still be busy with the taskbar, so the file can be renamed but not deleted.
    let _ = std::fs::remove_file(new(&exe));
    if std::fs::rename(&exe, new(&exe)).and_then(|_| std::fs::rename(&me, &exe)).is_ok() {
        let mut m: Memory = store::load(&memory_file());
        m.failed = version.into();
        m.failed_commit = commit.into();
        let _ = store::save(&memory_file(), &m);
    }
    let _ = start();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_release_skips_fallback_on_404() {
        use windows::core::{Error, HRESULT};
        let failed = |code: u32| Err(Error::from_hresult(HRESULT(code as i32)));
        assert!(matches!(official_release(failed(0x8019_0194), || panic!()), Answer::Nothing));
        assert!(matches!(official_release(Ok("{}".into()), || panic!()), Answer::Nothing));
        for code in [0x8019_01ad, 0x8007_2ee2] {
            let mut checked = false;
            let answer = official_release(failed(code), || {
                checked = true;
                None
            });
            assert!(checked && matches!(answer, Answer::Silence));
        }
    }
    #[test]
    fn names_of_the_files() {
        let exe = Path::new(r"C:\Some.folder\smooth.exe");
        assert_eq!(new(exe), Path::new(r"C:\Some.folder\smooth.new.exe"));
        assert_eq!(old(exe).with_extension("").with_extension("exe"), exe);
    }
    /// Two updates in a row: the second one waits for the watch of the first to end.
    #[test]
    fn waits_for_a_file_in_use() {
        use std::os::windows::fs::OpenOptionsExt;
        let old = std::env::temp_dir().join(format!("smooth-room-{}.exe", std::process::id()));
        std::fs::write(&old, "the one before").unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&old).unwrap();
        make_room(&old, Duration::from_millis(100));
        assert!(old.exists());
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(held);
        });
        make_room(&old, Duration::from_secs(20));
        assert!(!old.exists());
        t.join().unwrap();
    }
    /// Something that is not the program must leave the running one alone.
    #[test]
    fn a_wrong_file_changes_nothing() {
        let dir = std::env::temp_dir().join(format!("smooth-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("smooth.exe");
        std::fs::write(&exe, "the old one").unwrap();
        let candidate = custom::Candidate { bytes: b"not a program".to_vec(), version: release::Version(9, 9, 9), commit: "a".repeat(40) };
        assert!(replace(&exe, &candidate, false).is_err());
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "the old one");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
