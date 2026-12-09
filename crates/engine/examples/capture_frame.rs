//! Capture a deterministic headless frame with lavapipe.
//!
//! Usage:
//!   cargo run --release -p gu-engine --example capture_frame -- \
//!     [output.ppm] [camera_distance] [stars] [width] [height]
//!     [focus_community] [system]

use gu_engine::{Engine, EngineConfig};
use std::{
    fs::File,
    io::{BufWriter, Write},
    sync::{Arc, Mutex},
};

fn main() {
    unsafe {
        std::env::set_var(
            "VK_ICD_FILENAMES",
            "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json",
        );
    }

    let args: Vec<String> = std::env::args().collect();
    let output = args
        .get(1)
        .map(String::as_str)
        .unwrap_or("github-universe.ppm");
    let distance = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(1.35e6);
    let stars = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(30_000);
    let width = args.get(4).and_then(|v| v.parse().ok()).unwrap_or(1280);
    let height = args.get(5).and_then(|v| v.parse().ok()).unwrap_or(720);
    let focus_community = args.get(6).and_then(|v| v.parse::<u32>().ok());
    let capture_system = args.get(7).is_some_and(|v| v == "system");

    pollster::block_on(async {
        let config = EngineConfig {
            width,
            height,
            bloom: true,
            auto_quality: false,
            ..EngineConfig::default()
        };
        let mut engine = Engine::new_headless(width, height, config)
            .await
            .expect("headless engine (lavapipe required)");
        let labels = Arc::new(Mutex::new(Vec::new()));
        let labels_out = labels.clone();
        engine.callbacks.on_labels = Box::new(move |items| {
            *labels_out.lock().expect("label lock") = items;
        });
        engine.load_synthetic(stars, 7);
        engine.camera.atlas.set_distance(distance);
        engine.camera.set_home_orientation(0.6, 0.35);

        if let Some(community) = focus_community
            && let Some(g) = engine
                .galaxy_catalog()
                .iter()
                .find(|g| g.id == community)
                .cloned()
            {
                engine.fly_to_galaxy(g.id, g.centroid, g.radius);
            }

        let settle_frames = if focus_community.is_some() { 210 } else { 12 };
        for _ in 0..settle_frames {
            engine.frame(1.0 / 60.0);
        }

        if capture_system {
            let repo = labels
                .lock()
                .expect("label lock")
                .iter()
                .find(|label| label.kind == 0)
                .map(|label| label.id)
                .expect("focused galaxy must expose a repository label");
            assert!(engine.fly_to_repo(repo), "fly to repository {repo}");
            for _ in 0..300 {
                engine.frame(1.0 / 60.0);
            }
        }

        let pixels = engine.read_pixels().expect("GPU readback");
        let mut out = BufWriter::new(File::create(output).expect("create capture"));
        writeln!(out, "P6\n{width} {height}\n255").expect("PPM header");
        for bgra in pixels.as_chunks::<4>().0 {
            out.write_all(&[bgra[2], bgra[1], bgra[0]])
                .expect("PPM pixels");
        }
        out.flush().expect("flush capture");

        let stats = engine.stats();
        println!(
            "capture={output} distance={distance:.0} stars={} draws={} scale={:.2} labels={:?}",
            stats.star_instances,
            stats.draw_calls,
            stats.render_scale,
            labels
                .lock()
                .expect("label lock")
                .iter()
                .map(|l| l.name.as_str())
                .collect::<Vec<_>>(),
        );
    });
}
