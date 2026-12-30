# Contributing

## Set up

1. Install [Rust](https://rustup.rs). `rust-toolchain.toml` selects the version.
2. Run `bash scripts/fetch-opentui.sh`. On Windows, run it in Git Bash. It
   downloads the OpenTUI native library to `vendor/`, which Git ignores.
3. Run `cargo run`.

## Layout

| Path | Contents |
| --- | --- |
| `crates/ciut-core` | Jobs, engines, and file handling. No UI dependencies |
| `crates/ciut-tui` | Terminal UI. The only crate that may use OpenTUI |
| `crates/ciut-web` | The web page for `ciut serve`, and its server |
| `crates/ciut` | The `ciut` binary and its CLI |
| `corpus` | Rules for the test files |

`cargo test -p ciut-core` works without the OpenTUI library. The video and audio
tests need FFmpeg and are skipped without it.

## Checks

CI runs these on Linux only. If a change depends on the operating system, test it
there yourself:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

CI does not run the download tests, because they need yt-dlp and FFmpeg. They use
a server on your own computer:

```sh
cargo test -p ciut-core --test download -- --ignored
```

## Rules

- Never overwrite or lose the user's original file.
- Never log passwords, tokens, file contents, file names, or download URLs.
- Do not bundle FFmpeg, yt-dlp, or Ghostscript. Their licenses do not fit the
  release package. Ciut calls the FFmpeg and yt-dlp that the user installed.
- Dependencies need a license that `about.toml` accepts. CI checks this with
  `bash scripts/licenses.sh --check`. If a crate bundles C or C++ code, also add
  the license of that code to `scripts/licenses.sh`.
- To update OpenTUI, change the version in `Cargo.toml` and the version and
  checksums in `scripts/fetch-opentui.sh`, and the version and commit in
  `scripts/build-opentui.sh` together.

The downloaded OpenTUI library contains FFmpeg (LGPL) and is for development
only. Release builds must link a library built with `-Dvideo=false`, which
`bash scripts/build-opentui.sh` makes. It needs the Zig version that OpenTUI pins.

## Release

1. Set the version in `Cargo.toml`, and run `cargo check` to update `Cargo.lock`.
2. In `CHANGELOG.md`, rename `Unreleased` to the version, such as
   `## [1.0.0] - 2027-01-31`.
3. Merge this to `main`, then run the **Release** workflow by hand. It builds and
   tests the packages, and publishes nothing.
4. Push the tag, such as `v1.0.0`. The workflow then publishes the release.
