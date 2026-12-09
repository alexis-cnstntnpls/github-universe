//! Benches caméra : boucle update, transitions de vol, picking ray.
//! Lancer : cargo bench -p gu-camera

use criterion::{Criterion, criterion_group, criterion_main};
use glam::DVec3;
use gu_camera::{CameraRig, InputState};

fn c(c: &mut Criterion) {
    let mut g = c.benchmark_group("camera");

    g.bench_function("update_free_100k_frames", |b| {
        let mut rig = CameraRig::new();
        rig.set_mode(gu_camera::CameraMode::Free);
        let mut input = InputState::default();
        input.move_fwd = 1.0;
        input.boost = true;
        b.iter(|| {
            rig.update(1.0 / 60.0, &input);
            std::hint::black_box(rig.position());
        })
    });

    g.bench_function("fly_to_transition", |b| {
        let mut rig = CameraRig::new();
        b.iter(|| {
            rig.fly_to(DVec3::new(1e6, -2e6, 3e6), 5_000.0);
            for _ in 0..600 {
                rig.update(1.0 / 60.0, &InputState::default());
            }
            std::hint::black_box(rig.position());
        })
    });

    g.bench_function("picking_ray_1M", |b| {
        let rig = CameraRig::new();
        let mut x = 0.0f32;
        b.iter(|| {
            x += 0.001;
            std::hint::black_box(rig.picking_ray(x % 1920.0, (x * 2.0) % 1080.0, 1920.0, 1080.0))
        })
    });

    g.finish();
}

criterion_group!(benches, c);
criterion_main!(benches);
