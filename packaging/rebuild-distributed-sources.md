# Third-party sources for the Termior release

Download `termior-<version>-third-party-sources.tar.gz` for Termior and Cargo
sources on every platform. It also contains the x86_64 AppImage inputs.
For the ARM64 AppImage, extract `termior-<version>-linux-aarch64-appimage-sources.tar.gz`
into a separate directory and use its `ubuntu/` and `appimage-runtime/` instead.
Build on a host matching the desired architecture.

`termior-source.tar.gz`
contains the Termior source at the commit used to build those binaries. The
`rust/vendor.tar.gz` archive contains the Cargo dependency sources from that commit's
lock file, including libgit2 and its bundled LibXDiff, and the MPL-covered
dependencies. The `.crate` files in `rust` are the original registry archives
for these components.

## Rebuild or relink Termior

Extract `termior-source.tar.gz`. From the extracted `termior` directory, copy
this archive's `rust` directory to `target/third-party-sources/rust`, extract
`vendor.tar.gz` into that directory, and copy `rust/cargo-config.toml` to
`.cargo/config.toml`. Install the Rust toolchain
specified in `rust-toolchain.toml` and the platform tools listed in the
repository's release instructions. Build with
`cargo build --offline --locked --release -p termior`.

To relink with a different LibXDiff, copy the vendored `libgit2-sys` crate to a
separate directory. Replace its `libgit2/deps/xdiff` sources and add a
`libgit2-sys = { path = "..." }` entry in the workspace's existing
`[patch.crates-io]` table pointing at your copy. Update the lock entry with
`cargo update --offline -p libgit2-sys` and rebuild. The library licenses
permit debugging modifications to the covered libraries, including reverse
engineering for that purpose.

## Rebuild or replace AppImage components

`ubuntu/` contains the exact Debian source packages for the shared libraries
in the AppImage, including their original archives, packaging patches and
`.dsc` manifests. `ubuntu/ubuntu-libraries.tsv` maps each installed library
to its source version and SHA-256. Use `dpkg-source -x` on a source
package's `.dsc` and follow its packaging instructions to rebuild it.
`--appimage-extract` exposes the AppImage's `usr/lib`. After replacing a
library there, run the extracted `AppRun` or rebuild the AppImage from the
modified directory with appimagetool.

`appimage-runtime/` contains the Type 2 runtime source and its libfuse and
squashfuse sources. The runtime source contains the libfuse patch and link
recipe. The `alpine/` directories contain the matching Alpine source recipes,
patches, and upstream inputs for the statically linked libraries. Build using
the Alpine configuration in Termior's `packaging/linux/ci-build.sh` and the
upstream runtime's `scripts/build-runtime.sh`. Apply library changes before
relinking, then use the resulting runtime as appimagetool's `--runtime-file`.
