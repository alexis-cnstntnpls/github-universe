//! Benches du moteur spatial : octree 100k points, culling, picking.
//! Lancer : cargo bench -p gu-spatial

use criterion::{Criterion, criterion_group, criterion_main};
use glam::DVec3;
use gu_spatial::{
    Frustum, NodeCode, Octree, Ray, UNIVERSE_HALF_EXTENT, morton_decode, morton_encode,
};
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};

fn rand_points(n: usize, seed: u64) -> Vec<(u64, [f64; 3])> {
    let mut r = StdRng::seed_from_u64(seed);
    (0..n)
        .map(|i| {
            let p = [
                (r.random::<f64>() * 2.0 - 1.0) * UNIVERSE_HALF_EXTENT,
                (r.random::<f64>() * 2.0 - 1.0) * UNIVERSE_HALF_EXTENT,
                (r.random::<f64>() * 2.0 - 1.0) * UNIVERSE_HALF_EXTENT,
            ];
            (i as u64 + 1, p)
        })
        .collect()
}

fn c(c: &mut Criterion) {
    let mut g = c.benchmark_group("spatial");

    g.bench_function("morton_encode_decode_1M", |b| {
        let mut i = 0u64;
        b.iter(|| {
            let m = morton_encode(i & 0x1F_FFFF, (i >> 21) & 0x1F_FFFF, (i >> 42) & 0x1F_FFFF);
            let d = morton_decode(m);
            i = i.wrapping_add(1);
            std::hint::black_box(d);
        })
    });

    let pts = rand_points(100_000, 42);
    g.bench_function("octree_build_100k", |b| {
        b.iter(|| std::hint::black_box(Octree::build(std::hint::black_box(&pts), 12, 32)))
    });

    let tree = Octree::build(&pts, 12, 32);
    // frustum depuis une caméra éloignée (voit tout) puis proche (culling partiel)
    let vp_far = glam::camera::rh::proj::directx::perspective(1.0, 16.0 / 9.0, 1.0, 8_000_000.0)
        * glam::camera::rh::view::look_at_mat4(
            glam::Vec3::new(0.0, 0.0, 6_000_000.0),
            glam::Vec3::ZERO,
            glam::Vec3::Y,
        );
    let frustum = Frustum::from_view_proj(vp_far);
    g.bench_function("octree_traverse_visible_far", |b| {
        b.iter(|| {
            let mut out = Vec::new();
            tree.traverse_visible(&frustum, DVec3::new(0.0, 0.0, 6_000_000.0), &mut out);
            std::hint::black_box(out.len())
        })
    });
    let vp_near = glam::camera::rh::proj::directx::perspective(1.0, 16.0 / 9.0, 1.0, 8_000_000.0)
        * glam::camera::rh::view::look_at_mat4(
            glam::Vec3::new(0.0, 0.0, 50_000.0),
            glam::Vec3::ZERO,
            glam::Vec3::Y,
        );
    let frustum_near = Frustum::from_view_proj(vp_near);
    g.bench_function("octree_traverse_visible_near", |b| {
        b.iter(|| {
            let mut out = Vec::new();
            tree.traverse_visible(&frustum_near, DVec3::new(0.0, 0.0, 50_000.0), &mut out);
            std::hint::black_box(out.len())
        })
    });

    let ray = Ray::new(
        DVec3::new(0.0, 0.0, 6_000_000.0),
        DVec3::new(0.0, 0.0, -1.0),
    );
    g.bench_function("octree_pick_100k", |b| {
        b.iter(|| std::hint::black_box(tree.pick(&ray, std::hint::black_box(&pts), 5_000.0)))
    });

    g.bench_function("nodecode_child_parent_1M", |b| {
        let mut code = NodeCode::ROOT;
        b.iter(|| {
            code = code.child(3).parent();
            std::hint::black_box(code);
        })
    });

    g.bench_function("frustum_from_view_proj", |b| {
        b.iter(|| std::hint::black_box(Frustum::from_view_proj(vp_far)))
    });

    g.finish();
}

criterion_group!(benches, c);
criterion_main!(benches);
