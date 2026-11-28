# Mac proof (2026-11-28, Apple M5, Metal, release)

- Kit suite min ms: pointwise 5.80, bands 4.36, host-blur 11.26, fused 4.67, sparse-gen-4k 9.98, host-calls-1000 0.59, cold 99.8, warm 2.33. Helper tests 12/12 (macOS sandbox).
- e2e.sh 25/25 PASS; store e2e 13/13 installed+approved+running, 11 renders byte-identical (kit CLI at a3dd698; kit 53ae3c9's store.json layout not yet readable by EC).
- GPU tests 367 pass / 2 fail (wgsl literal 3.40282347e+38 > f32::MAX at crates/gpu/src/shaders/plugin_kernels.wgsl:464; opengl test under REQUIRE_GPU on macOS); plugin GPU 41/41; UI plugin 78/78.
- GPU caps: timestamps yes (not inside passes), f16 yes, subgroups 4-64, immediates 256 B, f32 atomics.
- Plugin vs built-in at 1080p: within 1.2x on CPU 3/13, on GPU 6/13. Worst CPU: neon 9.19, posterize 6.54, spotlight 4.55, ramp 2.84, beam 2.30. Worst GPU: spotlight 5.40, beam 2.73, ramp/edges/curves ~2.1.
- A CPU-only plugin inside a GPU comp adds 4.5-5.9 ms (frame readback + upload).
- NATIVE plugins 10x slower than wasm: retro crt native 198.6 ms vs wasm 19.2 (was 12.3 native in-process on 11-23); 667k context switches per 10 frames -> per-row/band messages over the helper socket.
- Tooling: e2e.sh checks size not goldens; bench scripts hardcode the debug CLI; xtask plugin breaks with CARGO_TARGET_DIR; retro/check/Cargo.lock stale; 13 plugin builds share no target; bench --quick peaks 2.5 GB; spurious warning on empty EFFECTCRAFT_PLUGIN_PATH; EC CLI cannot drive the store.
