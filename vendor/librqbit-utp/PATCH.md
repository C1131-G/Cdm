# Temporary librqbit-utp dependency patch

Source: the crates.io `librqbit-utp` 0.7.0 release, from
https://github.com/ikatson/librqbit-utp (Apache-2.0; see LICENSE).
The release records upstream commit `c26f57b2debbe35ed0ace1ad419de529f7a5bf95`.
The source, examples, manifests and license are retained here.

Local changes:

- Require `ringbuf` 0.5.2 or newer within the 0.5 series, instead of 0.4.7.
  The root lockfile currently resolves 0.5.3. This removes
  https://rustsec.org/advisories/RUSTSEC-2026-0293.html without suppressing it.
  The uTP ring-buffer API needs no source adaptation.
- Remove the deprecated `std::f64` module import in `congestion/cubic.rs`,
  allowing `f64::INFINITY` to resolve to the primitive's associated constant.

The root Cargo.toml patches crates.io to this directory. Remove this directory
and the patch when a compatible upstream uTP release requires ringbuf >=0.5.2,
then update the lockfile and rerun dependency checks and the local uTP swarm test
(`cargo test -p core_api --test torrent`).
