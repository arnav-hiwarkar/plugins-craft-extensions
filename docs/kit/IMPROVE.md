# Improvement backlog (ranked; coordinator owns this file)

Ranking from notes/study-delta.md (2026-11-28 03:50) plus the bench. Status: `todo`, `doing (<unit>, <machine>)`,
`done (<sha>, before -> after)`. Release blockers first.

| # | Item | Where | Check | Status |
|---|---|---|---|---|
| 1 | Ship `craft-plugin-helper` in desktop artefacts; a packaged-artefact CI job runs a native fixture through it | EC packaging + CI | native fixture renders from the packaged app dir | done (2722976ee; helper in every desktop artefact, package CI job; Windows/FreeBSD show native as unavailable) |
| 2 | Reject incompatible releases before activation: carry app version through catalogue selection, sideload, update, enable (`Manifest::supports`) | store + manager + EC | a too-new update leaves the installed release active and shows the required version | PARKED on kit-compat 954580c (targeted CI green, run 46106969026); after the pause: Sol review, land, then EffectCraft + launcher adopt `StoreBackend::open(Vec<App>)`, `Registry::for_app_at`, `Refusal::Incompatible` |
| 3 | Stage permission-widening updates; each app keeps its approved digest until consent | store + manager | decline, interrupted activation, rollback tests | CI green on kit-immutable 374bd11; Sol review at 05:59, then EC adapts to the new API |
| 4 | Revocation changes restart only the affected plugins | EC manage.rs | disabled plugin stops; an unrelated instance keeps identity and task state | done (2722976ee; restart only bundles whose stored outcome changed) |
| 0 | (Mac proof done: notes/mac-proof.md; store e2e 13/13 on the Mac) End-to-end proof in CI: dev catalogue from the 13 reference plugins -> install through the store into an isolated EffectCraft -> headless render each against its golden frame -> per-plugin render time next to the matching built-in (target <= 1.2x) | EC CI + kit cli | e2e job green with timings | todo (after ec-store2) |
| 5 | App GPU counters (uploads, readbacks, dispatches, uniform allocations) + a mixed-stack CI fixture vs the CPU oracle | EC gpu | CI caps transfer bytes and dispatches, pixel parity | doing (ec-gpu-measure, archbox) |
| 6 | Viewer ROI stays on the GPU (adapt #4135 with conservative plugin padding) | EC gpu | ROI pixels == full-frame crop; fewer processed pixels and bytes | todo |
| 7 | Suballocate plugin uniforms in an encoder-local ring (#3577 approach, slots >= 512 B, device alignment) | EC gpu | allocations per encoder; pixel parity across slot reuse | todo |
| 8 | Reuse lowered kernel programs: cache WGSL structure apart from animated values | kit + EC | zero steady-state WGSL builds in the fused bench case | done (2a3bf10; warm fused WGSL builds 1 -> 0; key = fingerprint of wgsl + entry) |
| 9 | Author checks outside EffectCraft: named fixtures with expected outputs; diagnostics naming contribution and phase; CI scaffolds, packs and checks a plugin in an empty dir | kit cli | CI job on an empty dir catches a broken fixture | done (author CI job green; fixtures, bless, one-line diagnostics) |
| 10 | Keyboard and screen-reader coverage across whole plugin panels and forms (Tab, Shift-Tab, Escape, names, focus order) | kit plugin-ui + EC | kittest through a docked panel and modal form | todo |
| 11 | Reproduce the aux band-edge cold-run mismatch: pooled vs fresh vs single-band oracle across worker counts | kit | deterministic test | todo |
| 12 | Large helper frames over reusable shared mappings | kit helper | 4K socket bytes, copies, crash cleanup, parity | later (L) |
| 14 | Capabilities: param supervision (one param drives others) and value-to-text; GPU device-lost event with CPU fallback; shared compute cache | kit + EC | tests per capability | doing (caps2, archbox: supervision, value-to-text, GPU loss) |
| 15 | Author publishing GitHub Action: check, pack, attest, open the catalogue PR | kit + craft-plugins | template repo builds and opens a PR | todo |
| 16 | Catalogue trust without the owner's laptop: CI re-signs every 6 h with a short-lived timestamp key; then TUF 2-of-3 offline roots (owner picks key holders) | craft-plugins + ext-core | index never expires while CI runs | todo (key holders: owner) |
| 17 | Store through automation: EffectCraft CLI/automation commands to browse, search, install, update, roll back and remove plugins from the catalogue (today only the UI can) | EC engine cmd + kit manager | CLI e2e installs from a file:// catalogue | todo (after ec-store2) |
| 18 | NATIVE plugins 10x slower than wasm through the helper (crt 198.6 vs 19.2 ms; 667k context switches / 10 frames): batch band I/O, no per-row round trips | kit helper | native within 1.2x of wasm; messages per frame | doing (native-batch, mac) |
| 19 | A CPU-only plugin inside a GPU comp adds 4.5-5.9 ms (readback + upload per effect): batch consecutive CPU effects into one round trip (speed.md S6); express simple reference plugins (tint, curves, posterize, edges, ramp, spotlight) as host kernel plans so they run native/GPU | EC gpu + plugins | per-effect transfers in the GPU bench; plugin/built-in <= 1.2x | todo (after ec-gpu-measure) |
| 20 | Per-effect GPU timing with timestamp queries at pass boundaries (M5 supports them) | EC gpu | per-effect GPU ms in the bench | todo |
| 21 | Small EC fixes from the Mac proof: WGSL f32-max literal, GL test under REQUIRE_GPU, e2e.sh golden compare + release CLI, xtask plugin with CARGO_TARGET_DIR, shared plugin target, stale retro lock, empty plugin path warning | EC | CI green | doing (ec-proof-fixes, archbox) |
| 13 | Sparse generators clear only rows a pooled buffer's last use touched | kit | sparse-generator-4k back to ~8.8 ms, digests unchanged | done (eeec370; sparse-generator-4k Mac 11.4 -> 9.75 ms; pool budgets by capacity) |

## Done
- Measurement: counters, 8-case bench, CI bench check (0eb9b4f + baseline).
- Banded render no longer copies a blank output into plugin memory: bytes to plugin 66,541,137 -> 33,363,537, pixels 4,158,720 -> 2,085,120; Mac 4.43 -> 3.99 ms (27f1c8f). Output frames pooled (2 buffers, 128 MiB); blank targets cleared by every engine.
- Dropped: removing the second cold-start instantiation (by design: cold describe on Main keeps cold and warm state the same).
