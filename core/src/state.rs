//! Persistent state, separate from settings: `%APPDATA%\rView\state.toml`.
//! Window geometry, recent files and colors, firstlaunch, configversion, shortcuts.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Window placement as saved by `GetWindowPlacement` (normal rectangle + maximized flag).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Geometry {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub maximized: bool,
}

/// One entry of Open Recent: menu text + path.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Recent {
    pub name: String,
    pub path: PathBuf,
}

/// Entries kept in Open Recent.
pub const MAX_RECENTS: usize = 10;

/// Colors kept in the Color Picker's history.
pub const MAX_COLORS: usize = 10;

/// Images kept in Markup's recent watermarks.
pub const MAX_WATERMARKS: usize = 2;

/// Version of the settings/state format written by this build.
pub const CONFIG_VERSION: u32 = 1;

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub geometry: Option<Geometry>,
    /// Most recent first (`recents.recentFiles`).
    pub recents: Vec<Recent>,
    /// The Welcome window has not been shown yet.
    #[serde(rename = "firstlaunch")]
    pub first_launch: bool,
    #[serde(rename = "configversion")]
    pub config_version: u32,
    /// Folder the Open dialog starts in (`recents.lastFileDialogDir`).
    #[serde(rename = "lastfiledialogdir")]
    pub last_file_dialog_dir: Option<PathBuf>,
    /// Custom shortcuts: action key → key sequences, replacing that action's defaults.
    pub shortcuts: std::collections::BTreeMap<String, Vec<String>>,
    /// Color Picker history (sRGB), most recent first.
    #[serde(rename = "recentcolors")]
    pub recent_colors: Vec<[u8; 3]>,
    /// Markup's last inserted watermarks (paths only: a moved file shows as unavailable).
    #[serde(rename = "recentwatermarks")]
    pub recent_watermarks: Vec<PathBuf>,
}

impl Default for State {
    fn default() -> Self {
        State {
            geometry: None,
            recents: Vec::new(),
            first_launch: true,
            config_version: CONFIG_VERSION,
            last_file_dialog_dir: None,
            shortcuts: Default::default(),
            recent_colors: Vec::new(),
            recent_watermarks: Vec::new(),
        }
    }
}

impl State {
    /// `path` becomes the first entry (moved up if already present; same file = ordinal
    /// case-insensitive path), at most MAX_RECENTS. Returns true if the list changed.
    pub fn add_recent(&mut self, path: &Path) -> bool {
        let same = |r: &Recent| crate::folder::same_path_ordinal(&r.path, path);
        if path.to_str().is_none() || self.recents.first().is_some_and(same) {
            return false;
        }
        self.recents.retain(|r| !same(r));
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        self.recents.insert(
            0,
            Recent {
                name,
                path: path.to_path_buf(),
            },
        );
        self.recents.truncate(MAX_RECENTS);
        true
    }

    /// `rgb` becomes the first color of the history (moved up if already there), at most
    /// MAX_COLORS. Returns true if the list changed.
    pub fn add_color(&mut self, rgb: [u8; 3]) -> bool {
        if self.recent_colors.first() == Some(&rgb) {
            return false;
        }
        self.recent_colors.retain(|c| *c != rgb);
        self.recent_colors.insert(0, rgb);
        self.recent_colors.truncate(MAX_COLORS);
        true
    }

    /// `path` becomes the first recent watermark (moved up if already there), at most
    /// MAX_WATERMARKS. Returns true if the list changed.
    pub fn add_watermark(&mut self, path: &Path) -> bool {
        let same = |p: &PathBuf| crate::folder::same_path_ordinal(p, path);
        if path.to_str().is_none() || self.recent_watermarks.first().is_some_and(same) {
            return false;
        }
        self.recent_watermarks.retain(|p| !same(p));
        self.recent_watermarks.insert(0, path.to_path_buf());
        self.recent_watermarks.truncate(MAX_WATERMARKS);
        true
    }

    /// Drop `path` from the recent watermarks. Returns true if the list changed.
    pub fn forget_watermark(&mut self, path: &Path) -> bool {
        let n = self.recent_watermarks.len();
        self.recent_watermarks
            .retain(|p| !crate::folder::same_path_ordinal(p, path));
        self.recent_watermarks.len() != n
    }

    /// Entries whose file no longer exists are dropped. Returns true if the list changed.
    /// One `exists()` per entry: call it off the UI thread (a network share can take seconds).
    pub fn prune_recents(&mut self) -> bool {
        let missing: Vec<PathBuf> = self
            .recents
            .iter()
            .filter(|r| !r.path.exists())
            .map(|r| r.path.clone())
            .collect();
        self.forget_recents(&missing)
    }

    /// Drop these paths from the recents. Returns true if the list changed.
    pub fn forget_recents(&mut self, paths: &[PathBuf]) -> bool {
        let n = self.recents.len();
        self.recents
            .retain(|r| !paths.iter().any(|p| crate::folder::same_path_ordinal(p, &r.path)));
        self.recents.len() != n
    }
}

/// `%APPDATA%\rView\state.toml` (Roaming AppData via `SHGetKnownFolderPath`).
pub fn default_path() -> Option<PathBuf> {
    use windows::Win32::UI::Shell::{FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    // SAFETY: the returned PWSTR is freed with CoTaskMemFree after being copied.
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, None).ok()?;
        let dir = PathBuf::from(p.to_string().ok()?);
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
        Some(dir.join("rView").join("state.toml"))
    }
}

/// Missing or unreadable file → defaults (never fails: state is a convenience). A key whose value
/// can't be read gets its default; the others are kept (the file is rewritten from what is read).
pub fn load(path: &Path) -> State {
    let Ok(text) = std::fs::read_to_string(path) else {
        return State::default();
    };
    let table: toml::Table = match toml::from_str(&text) {
        Ok(t) => t,
        Err(e) => {
            log::warn!("{}: {e}; using defaults", path.display());
            return State::default();
        }
    };
    let mut kept = toml::Table::new();
    for (key, value) in table {
        let one = toml::Table::from_iter([(key.clone(), value.clone())]);
        match toml::Value::Table(one).try_into::<State>() {
            Ok(_) => {
                kept.insert(key, value);
            }
            Err(e) => log::warn!("{}: {key}: {e}; using its default", path.display()),
        }
    }
    toml::Value::Table(kept).try_into().unwrap_or_default()
}

/// Atomic write (no decoder verification), creating the folder if needed.
pub fn save(path: &Path, state: &State) -> Result<(), crate::atomic::SaveError> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = toml::to_string(state).map_err(std::io::Error::other)?;
    crate::atomic::write_atomic(path, text.as_bytes(), |b| {
        toml::from_str::<State>(&String::from_utf8_lossy(b)).is_ok()
    })
}

pub struct Saver {
    path: PathBuf,
    tx: Option<std::sync::mpsc::Sender<State>>,
    thread: Option<std::thread::JoinHandle<()>>,
    pending: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl Saver {
    pub fn new(path: PathBuf) -> Saver {
        use std::sync::atomic::Ordering;
        let (tx, rx) = std::sync::mpsc::channel::<State>();
        let pending = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (p, left) = (path.clone(), pending.clone());
        let thread = std::thread::Builder::new()
            .name("state".into())
            .spawn(move || {
                while let Ok(mut s) = rx.recv() {
                    let mut taken = 1;
                    while let Ok(newer) = rx.try_recv() {
                        s = newer;
                        taken += 1;
                    }
                    if let Err(e) = save(&p, &s) {
                        log::warn!("saving {}: {e}", p.display());
                    }
                    left.fetch_sub(taken, Ordering::SeqCst);
                }
            })
            .ok();
        Saver {
            path,
            tx: Some(tx),
            thread,
            pending,
        }
    }

    pub fn save(&self, s: &State) {
        use std::sync::atomic::Ordering;
        if let Some(tx) = &self.tx {
            self.pending.fetch_add(1, Ordering::SeqCst);
            if tx.send(s.clone()).is_ok() {
                return;
            }
            self.pending.fetch_sub(1, Ordering::SeqCst);
        }
        if let Err(e) = save(&self.path, s) {
            log::warn!("saving {}: {e}", self.path.display());
        }
    }

    pub fn pending(&self) -> bool {
        self.pending.load(std::sync::atomic::Ordering::SeqCst) > 0
    }

    pub fn finish(&mut self) {
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Saver {
    fn drop(&mut self) {
        self.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saver_writes_the_latest_state_off_the_caller() {
        let dir = std::env::temp_dir().join(format!("rview-state-saver-{}", std::process::id()));
        let p = dir.join("state.toml");
        let mut saver = Saver::new(p.clone());
        let mut s = State::default();
        for i in 0..200 {
            s.add_recent(&dir.join(format!("photo-{i}.jpg")));
            saver.save(&s);
        }
        let t = std::time::Instant::now();
        while saver.pending() {
            assert!(t.elapsed() < std::time::Duration::from_secs(20), "never written");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(load(&p), s, "the last state is on disk once nothing is pending");
        s.first_launch = false;
        saver.save(&s);
        saver.finish();
        assert!(!saver.pending());
        assert_eq!(load(&p), s, "finish waits for the queued save");
        s.add_recent(&dir.join("after.jpg"));
        saver.save(&s);
        assert_eq!(load(&p), s, "after finish a save is direct");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn round_trip_and_tolerance() {
        let dir = std::env::temp_dir().join(format!("rview-state-{}", std::process::id()));
        let p = dir.join("sub").join("state.toml");
        assert_eq!(load(&p), State::default(), "missing file → defaults");
        let s = State {
            geometry: Some(Geometry {
                left: -10,
                top: 20,
                right: 1000,
                bottom: 800,
                maximized: true,
            }),
            recents: vec![Recent {
                name: "foto è.jpg".into(),
                path: PathBuf::from(r"C:\x\foto è.jpg"),
            }],
            first_launch: false,
            config_version: CONFIG_VERSION,
            last_file_dialog_dir: Some(PathBuf::from(r"C:\Foto")),
            shortcuts: [("nextfile".to_string(), vec!["Space".to_string()])].into(),
            recent_colors: vec![[10, 132, 255], [0, 0, 0]],
            recent_watermarks: vec![PathBuf::from(r"C:\Loghi\firma.png")],
        };
        save(&p, &s).unwrap();
        assert_eq!(load(&p), s);
        // unknown keys (newer versions) and missing keys are tolerated
        std::fs::write(&p, "future_key = 3\n").unwrap();
        assert_eq!(load(&p), State::default());
        std::fs::write(&p, "not toml [[[").unwrap();
        assert_eq!(load(&p), State::default());
        // one bad value loses only that key
        std::fs::write(
            &p,
            "firstlaunch = \"yes\"\nrecentcolors = [[1, 2, 3]]\nconfigversion = -4\n",
        )
        .unwrap();
        let partly = load(&p);
        assert_eq!(partly.recent_colors, vec![[1, 2, 3]]);
        assert_eq!(
            (partly.first_launch, partly.config_version),
            (State::default().first_launch, CONFIG_VERSION)
        );
        let _ = std::fs::remove_dir_all(&dir);
        assert!(default_path().is_some_and(|p| p.ends_with("rView\\state.toml")));
    }

    #[test]
    fn colors_order_dedup_limit() {
        let mut s = State::default();
        for i in 0..12u8 {
            assert!(s.add_color([i, 0, 0]));
        }
        assert_eq!(s.recent_colors.len(), MAX_COLORS);
        assert_eq!(s.recent_colors[0], [11, 0, 0]);
        assert_eq!(s.recent_colors[9], [2, 0, 0], "oldest dropped");
        assert!(s.add_color([5, 0, 0]), "moved up");
        assert_eq!(s.recent_colors[..2], [[5, 0, 0], [11, 0, 0]]);
        assert_eq!(s.recent_colors.len(), MAX_COLORS, "not duplicated");
        assert!(!s.add_color([5, 0, 0]), "already first: no change");
    }

    #[test]
    fn recents_order_dedup_limit_prune() {
        let dir = std::env::temp_dir().join(format!("rview-recents-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = State::default();
        let files: Vec<PathBuf> = (0..12).map(|i| dir.join(format!("f{i}.png"))).collect();
        for f in &files {
            std::fs::write(f, b"x").unwrap();
            assert!(s.add_recent(f));
        }
        assert_eq!(s.recents.len(), MAX_RECENTS);
        assert_eq!(s.recents[0].name, "f11.png");
        assert_eq!(s.recents[9].name, "f2.png", "oldest dropped");
        // the same file in another case: moved to the top, not duplicated
        let upper = PathBuf::from(files[5].to_string_lossy().to_uppercase());
        assert!(s.add_recent(&upper));
        assert_eq!(s.recents.len(), MAX_RECENTS);
        assert!(crate::folder::same_path_ordinal(&s.recents[0].path, &files[5]));
        assert!(!s.add_recent(&files[5]), "already first: no change");
        std::fs::remove_file(&files[11]).unwrap();
        assert!(s.prune_recents());
        assert!(s.recents.iter().all(|r| r.name != "f11.png"));
        assert!(!s.prune_recents());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn paths_toml_cannot_hold_are_not_kept() {
        use std::os::windows::ffi::OsStringExt;
        let dir = std::env::temp_dir().join(format!("rview-state-wtf-{}", std::process::id()));
        let bad = dir.join(std::ffi::OsString::from_wide(&[0x61, 0xD800, 0x2E, 0x70, 0x6E, 0x67]));
        let mut s = State::default();
        assert!(s.add_recent(&dir.join("good.png")));
        assert!(!s.add_recent(&bad), "lone surrogate: not a recent");
        assert!(!s.add_watermark(&bad));
        assert_eq!(s.recents.len(), 1);
        save(&dir.join("state.toml"), &s).unwrap();
        assert_eq!(load(&dir.join("state.toml")), s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recent_watermarks_keep_two() {
        let mut s = State::default();
        assert!(s.add_watermark(Path::new(r"C:\a.png")));
        assert!(s.add_watermark(Path::new(r"C:\b.png")));
        assert!(
            !s.add_watermark(Path::new(r"C:\B.PNG")),
            "already first (same file, other case)"
        );
        assert!(s.add_watermark(Path::new(r"C:\c.png")));
        assert_eq!(
            s.recent_watermarks,
            [PathBuf::from(r"C:\c.png"), PathBuf::from(r"C:\b.png")]
        );
        assert!(s.add_watermark(Path::new(r"C:\b.png")), "moved up");
        assert_eq!(s.recent_watermarks[0], PathBuf::from(r"C:\b.png"));
        assert!(s.forget_watermark(Path::new(r"C:\C.png")));
        assert!(!s.forget_watermark(Path::new(r"C:\c.png")));
        assert_eq!(s.recent_watermarks, [PathBuf::from(r"C:\b.png")]);
    }
}
