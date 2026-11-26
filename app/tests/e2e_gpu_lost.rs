//! E2E: the GPU device is lost (destroyed here, as a driver update or a reset would lose it): the
//! user is told, the app asks to restart with the same files (recorded, not spawned, under a
//! driver) and keeps running without a panic meanwhile. Own process: one event loop.

use rview::driver::Step;
use rview::{Config, run};
use std::time::Duration;

fn main() {
    let dir = std::env::temp_dir().join(format!("rview-e2e-gpulost-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("photo.png");
    image::RgbaImage::from_pixel(64, 48, image::Rgba([10, 120, 200, 255]))
        .save(&file)
        .unwrap();
    let want = file.clone();
    let r = run(Config {
        files: vec![file],
        software: true,
        driver: Some(vec![
            Step::WaitIdle,
            Step::LoseGpu,
            Step::Sleep(Duration::from_millis(500)),
            Step::Check(Box::new(move |o| {
                let told = o.message.as_deref().is_some_and(|m| m.contains("graphics device"));
                let same = o
                    .restart
                    .as_ref()
                    .is_some_and(|r| r.len() == 1 && rv_core::folder::same_path_ordinal(&r[0], &want));
                if told && same {
                    Ok(())
                } else {
                    Err(format!("message {:?}, restart {:?}", o.message, o.restart))
                }
            })),
        ]),
        ..Default::default()
    });
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(e) = r {
        eprintln!("e2e_gpu_lost FAILED:\n{e:#}");
        std::process::exit(1);
    }
    println!("e2e_gpu_lost: OK");
}
