//! E2E: Copy To keeps the file on screen, Move To takes it out of the folder and shows the next
//! one, neither ever replaces a file in the destination. Set as Desktop Background (with a driver)
//! only writes its PNG, the desktop is left alone.

use rview::actions::Action;
use rview::driver::{Observation, Step};
use rview::{Config, run};
use std::path::{Path, PathBuf};

fn png(path: &Path, w: u32, c: [u8; 3]) {
    image::RgbImage::from_pixel(w, 20, image::Rgb(c)).save(path).unwrap();
}

fn check(f: impl Fn(&Observation) -> Result<(), String> + 'static) -> Step {
    Step::Check(Box::new(f))
}

fn on_screen(name: &'static str, folder_len: usize) -> Step {
    check(move |o| {
        let shown = o
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned());
        match (
            shown.as_deref() == Some(name),
            o.folder_len == Some(folder_len),
            &o.message,
        ) {
            (true, true, None) => Ok(()),
            _ => Err(format!(
                "expected {name} of {folder_len}: {:?} of {:?}, message {:?}",
                shown, o.folder_len, o.message
            )),
        }
    })
}

fn main() {
    let root = std::env::temp_dir().join(format!("rview-e2e-copyto-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (src, dst) = (root.join("src"), root.join("dst"));
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dst).unwrap();
    for (i, n) in ["a", "b", "c"].iter().enumerate() {
        png(&src.join(format!("{n}.png")), 10 + i as u32, [i as u8 * 80, 0, 0]);
    }
    png(&dst.join("c.png"), 99, [0, 0, 255]);
    let first: PathBuf = src.join("a.png");
    let d = dst.clone();
    let r = run(Config {
        files: vec![first],
        software: true,
        auto_confirm: Some(true),
        driver: Some(vec![
            Step::WaitIdle,
            on_screen("a.png", 3),
            Step::SavePath(dst.clone()),
            Step::Do(Action::CopyTo),
            Step::Sleep(std::time::Duration::from_millis(300)),
            Step::WaitIdle,
            on_screen("a.png", 3),
            Step::SavePath(dst.clone()),
            Step::Do(Action::NextFile),
            Step::WaitIdle,
            Step::Do(Action::MoveTo),
            Step::Sleep(std::time::Duration::from_millis(300)),
            Step::WaitIdle,
            on_screen("c.png", 2),
            // c.png exists in dst: refused, the file stays
            Step::SavePath(dst.clone()),
            Step::Do(Action::MoveTo),
            Step::Sleep(std::time::Duration::from_millis(300)),
            Step::WaitIdle,
            check(|o| match &o.message {
                Some(m) if m.contains("already exists") && o.folder_len == Some(2) => Ok(()),
                _ => Err(format!("expected a refusal, got {:?} of {:?}", o.message, o.folder_len)),
            }),
            check(move |_| {
                let side = |p: &Path| image::image_dimensions(p).map(|s| s.0).map_err(|e| e.to_string());
                match (
                    side(&d.join("a.png"))?,
                    side(&d.join("b.png"))?,
                    side(&d.join("c.png"))?,
                ) {
                    (10, 11, 99) => Ok(()),
                    s => Err(format!("destination widths {s:?}")),
                }
            }),
            check(|_| {
                let _ = std::fs::remove_file(std::env::temp_dir().join("wallpaper.png"));
                Ok(())
            }),
            Step::Do(Action::WallpaperTile),
            Step::Sleep(std::time::Duration::from_millis(300)),
            Step::WaitIdle,
            check(
                |_| match image::image_dimensions(std::env::temp_dir().join("wallpaper.png")) {
                    Ok((12, 20)) => Ok(()),
                    r => Err(format!("wallpaper.png of c.png: {r:?}")),
                },
            ),
        ]),
        ..Default::default()
    });
    let src_left: Vec<_> = std::fs::read_dir(&src)
        .map(|d| d.flatten().map(|e| e.file_name()).collect())
        .unwrap_or_default();
    let _ = std::fs::remove_dir_all(&root);
    if let Err(e) = r {
        eprintln!("e2e_copyto FAILED:\n{e:#}");
        std::process::exit(1);
    }
    assert_eq!(src_left.len(), 2, "b.png moved out of the source: {src_left:?}");
    println!("e2e_copyto: OK");
}
