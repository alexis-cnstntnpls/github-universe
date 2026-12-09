//! Benchmark de frame-time du moteur complet (CPU + rendu wgpu headless lavapipe).
//!
//! Données SYNTHÉTIQUES (générateur interne, clairement identifié) — ce bench
//! mesure le moteur graphique, pas les données GitHub.
//!
//! Usage :
//!   VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.x86_64.json \
//!     cargo run --release -p gu-engine --example bench_frame -- [n_stars] [frames] [w] [h]
//!
//! Scénario par défaut : 100 000 étoiles synthétiques, 300 frames à 1920x1080,
//! caméra en travelling dans l'univers (simule le streaming/LOD).

use gu_engine::*;
use std::time::Instant;

fn main() {
    unsafe {
        std::env::set_var(
            "VK_ICD_FILENAMES",
            "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json",
        )
    };
    let args: Vec<String> = std::env::args().collect();
    let n_stars: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(100_000);
    let n_frames: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(300);
    let w: u32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(1920);
    let h: u32 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(1080);

    pollster::block_on(async {
        let mut cfg = EngineConfig::default();
        cfg.width = w;
        cfg.height = h;
        cfg.bloom = true;
        let mut e = Engine::new_headless(w, h, cfg)
            .await
            .expect("engine headless (lavapipe requis)");
        e.load_synthetic(n_stars, 7);
        e.clear_targets();

        // warmup
        for _ in 0..10 {
            e.frame(1.0 / 60.0);
        }

        let mut frame_times: Vec<f64> = Vec::with_capacity(n_frames);
        let mut st = e.frame(1.0 / 60.0);
        for i in 0..n_frames {
            // travelling lent vers l'avant pour forcer culling + LOD + streaming
            if i % 30 == 0 {
                let t = i as f64 / n_frames as f64;
                let dist = 2_000_000.0 * (1.0 - t) + 20_000.0 * t;
                e.fly_to_pos([0.0, 0.0, 0.0], dist);
            }
            let t0 = Instant::now();
            st = e.frame(1.0 / 60.0);
            frame_times.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        frame_times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let sum: f64 = frame_times.iter().sum();
        let mean = sum / frame_times.len() as f64;
        let p50 = frame_times[frame_times.len() / 2];
        let p95 = frame_times[frame_times.len() * 95 / 100];
        let p99 = frame_times[frame_times.len() * 99 / 100];
        let min = frame_times[0];
        let max = frame_times[frame_times.len() - 1];

        // readback : compte de pixels lumineux (preuve que la frame est rendue)
        let px = e.read_pixels().unwrap();
        let mut lum = 0usize;
        let mut maxv = 0u8;
        for p in px.chunks(4) {
            let m = p[0].max(p[1]).max(p[2]);
            if m > 8 {
                lum += 1;
            }
            if m > maxv {
                maxv = m;
            }
        }

        println!("=== bench_frame (moteur headless lavapipe, DONNÉES SYNTHÉTIQUES) ===");
        println!("stars={n_stars} frames={n_frames} resolution={w}x{h} bloom=on");
        println!(
            "frame_ms: mean={mean:.3} p50={p50:.3} p95={p95:.3} p99={p99:.3} min={min:.3} max={max:.3}"
        );
        println!("=> FPS moyens: {:.1}", 1000.0 / mean);
        println!(
            "dernier frame: draws={} star_instances={} agg_instances={} tiles={} quality={} render_scale={:.2}",
            st.draw_calls,
            st.star_instances,
            st.agg_instances,
            st.tiles_loaded,
            st.quality,
            st.render_scale
        );
        println!(
            "readback: luminous={lum}/{} ({:.1}%) max_luma={maxv}",
            w as usize * h as usize,
            100.0 * lum as f64 / (w as usize * h as usize) as f64
        );
        println!("gpu_errors={}", take_uncaptured().len());
        for err in take_uncaptured() {
            eprintln!("  gpu error: {err}");
        }
    });
}
