//! E2E: a window minimized while a script runs (Show desktop, Win+D) is restored before a
//! snapshot, so the snapshot has the window's size and content instead of a 1×1 surface. Own
//! process: one event loop.

use rview::driver::Step;
use rview::{Config, run};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsIconic, IsWindowVisible, SW_MINIMIZE, ShowWindow,
};
use windows::core::BOOL;

unsafe extern "system" fn collect(h: HWND, out: LPARAM) -> BOOL {
    let mut pid = 0;
    // SAFETY: valid window handle from EnumWindows; `out` points to the Vec below.
    unsafe {
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid == GetCurrentProcessId() && IsWindowVisible(h).as_bool() {
            (*(out.0 as *mut Vec<HWND>)).push(h);
        }
    }
    BOOL(1)
}

fn minimize_own_windows() -> usize {
    let mut found: Vec<HWND> = Vec::new();
    // SAFETY: the callback only pushes into `found`, alive for the call.
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut found as *mut Vec<HWND> as isize));
        for h in &found {
            let _ = ShowWindow(*h, SW_MINIMIZE);
        }
        found.iter().filter(|h| IsIconic(**h).as_bool()).count()
    }
}

fn main() {
    let dir = std::env::temp_dir().join(format!("rview-e2e-min-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("photo.png");
    image::RgbaImage::from_pixel(64, 48, image::Rgba([10, 200, 30, 255]))
        .save(&file)
        .unwrap();
    let before: Arc<Mutex<Option<(u32, u32)>>> = Arc::default();
    let b1 = before.clone();
    let r = run(Config {
        files: vec![file],
        software: true,
        driver: Some(vec![
            Step::WaitIdle,
            Step::Snapshot(Box::new(move |w, h, _| {
                *b1.lock().unwrap() = Some((w, h));
                Ok(())
            })),
            Step::Check(Box::new(|_| match minimize_own_windows() {
                0 => Err("no window of this process got minimized".into()),
                _ => Ok(()),
            })),
            Step::Sleep(Duration::from_millis(200)),
            Step::Snapshot(Box::new(move |w, h, buf| {
                let was = before.lock().unwrap().unwrap_or_default();
                let c = ((h / 2 * w + w / 2) * 4) as usize;
                let green = buf.get(c..c + 3).is_some_and(|p| p[1] > 150 && p[0] < 60);
                if (w, h) == was && green {
                    Ok(())
                } else {
                    Err(format!(
                        "after minimizing: snapshot {w}x{h} (was {was:?}), image at the centre: {green}"
                    ))
                }
            })),
        ]),
        ..Default::default()
    });
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(e) = r {
        eprintln!("e2e_minimized FAILED:\n{e:#}");
        std::process::exit(1);
    }
    println!("e2e_minimized: OK");
}
