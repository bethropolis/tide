# Phase 0 Release-Profile Measurement — 2026-12-11

Measured experiment for `phase0-contracts.md` §10.3 (guide §10.7): the
proposed `[profile.release]` (`lto = "thin"`, `codegen-units = 1`,
`strip = "symbols"`), decomposed so the integrator can adopt each knob on
its own merits. **`panic = "abort"` stays out** per §10.3 until a
panic-hook + restore-under-panic test exists (Phase 6 proposal); it was
not measured here.

Root `Cargo.toml`/`Cargo.lock` were edited only inside the measuring
worktree and reverted before commit — landing the profile itself is an
integrator change (snippet at the end).

## Method

- Base: `dev` @ `886a0cf`, Linux x86_64 (`Linux 7.3.6-15-omarchy`),
  rustc/cargo 1.100.0, 4 cores. This host routes `cargo`/`rustc` through
  the `mbx` content-addressed cache wrapper; cache accounting differs
  per build and is reported per variant.
- Command per variant: `cargo build --release -p tide-cli`; size from
  `stat -c %s target/release/tide`; build time is cargo's own
  `Finished … in Xs` (single run each — indicative, host-dependent).
- Strip-only was measured without a rebuild: `strip --strip-all` on a
  copy of the default binary. Cargo's `strip = "symbols"` removes the
  same sections, but treat that row as approximate (±0.9% method noise
  is visible in the table).
- Dependency graph per variant: `cargo tree -p tide-cli --edges normal
  --prefix none | sort -u | wc -l` → **221** before and after (a profile
  changes no packages; workspace normal-edge count also 221).
- Every variant binary smoke-tested: `tide --help` exits 0.

## Results (`tide` binary, bytes)

| Variant | Profile | Size | Δ vs default | Build time (cargo) |
|---|---|---:|---:|---|
| A. Default | *(no `[profile]` anywhere)* | 8,620,736 | — | 7m 21s (216 cache misses — cold compile) |
| B. Strip only | post-hoc `strip --strip-all` on A | 6,489,800 | −2,130,936 (−24.7%) | 0 (no rebuild) |
| D. Thin LTO + strip | `lto="thin", strip="symbols"` | 6,546,960 | −2,073,776 (−24.0%) | 3m 33s (**211 cache hits — warm; not comparable as a cold time**) |
| C. Full §10.3 proposal | `lto="thin", codegen-units=1, strip="symbols"` | 5,843,424 | −2,777,312 (−32.2%) | 10m 33s (0 hits — cold compile) |

Decomposition:

- **Strip is the dominant, free win**: −24.7% with zero build-time cost
  and identical code sections (`size` text/data/bss unchanged by
  stripping).
- **Thin LTO alone is size-neutral**: D is 57,160 B (+0.9%) *larger*
  than strip-only B (within the strip-method caveat above, but
  certainly not a size win). Any runtime-performance benefit of LTO was
  **not measured** (no benchmark harness in Phase 0 scope).
- **`codegen-units = 1` is a further −10.7%** vs thin-LTO+strip
  (C vs D: −703,536 B) and −10.0% vs strip-only. The cold-build cost of
  LTO+codegen-units together (strip costs nothing) is **+43%**
  (C 10m 33s vs A 7m 21s, both cold). D's cold build time could not be
  measured on this host because `mbx` served all 211 rustc invocations
  from cache; the LTO-only share of the +43% is therefore unknown.

The A size reproduces exactly the 8,620,736 B "before" figure recorded
by the arboard and pulldown-cmark Phase 0 slices, cross-checking the
method.

## Recommendation to the integrator

Adopt in the root manifest, in order of confidence:

1. `strip = "symbols"` — adopt unconditionally (−24.7%, free).
2. `codegen-units = 1` — adopt if distribution size matters more than
   the cold-build-time cost (further −10.7% of the stripped binary).
3. `lto = "thin"` — size-neutral here; adopt only with a runtime
   measurement (Phase 6 profiling) or accept it as part of the full
   §10.3 profile knowing its isolated size effect is ≈0.

```toml
# Root Cargo.toml — integrator-owned; proposed, not committed by this slice.
[profile.release]
lto = "thin"
codegen-units = 1
strip = "symbols"
# panic = "abort" deliberately absent (phase0-contracts §10.3).
```

## Independent reproduction (2026-12-12)

Re-run in this worktree (same host/toolchain; root profile re-applied
temporarily and reverted again, `git status` clean except this file):

- A rebuilt: **8,620,736 B**; `strip --strip-all` copy: **6,489,800 B**
  (identical text/data/bss by `size`, both `--help` exit 0).
- C rebuilt: **5,843,424 B**, byte-identical to the stored variant-C
  binary. D rebuilt (`lto="thin", strip="symbols"`):
  **6,546,960 B**; `tide --help` exit 0.
- `cargo tree -p tide-cli --edges normal --prefix none | sort -u | wc -l`
  → **221**, unchanged.
- Re-run wall times (A 1m04s cargo / 49 mbx misses, C 0.28s
  cache-restored, D 1m46s / 10 misses) are **not** cold-build times and
  do not replace the table above; sizes are the reproducible part.

## Limitations

- Single run per variant on one 4-core host behind the `mbx` cache;
  build times are indicative (cold for A and C, warm for D — labelled
  in the table). Sizes are deterministic and reproduced across slices.
- No runtime-performance measurement; LTO's value beyond size is
  unproven either way.
- Strip-only size measured with external `strip(1)`, not a cargo
  `strip="symbols"` rebuild (the other rows use cargo's own strip).
- musl/cross targets, debug-info packaging, and symbols-upload
  workflows not covered; stripping removes symbols some crash-report
  pipelines expect — integrator call.
