# Ciut

**Shrink your files. Keep them yours.**

Ciut is a terminal app to compress and edit PDFs, images, video, and audio on
Linux, macOS, and Windows. Files are processed on your own computer. *Ciut*
means "to shrink" in Indonesian.

> **Status:** early development. There are no features and no release yet.

## Planned for 1.0

- **PDF:** compress, merge, split, organize pages, convert, passwords, metadata
- **Images:** compress, resize, convert, strip metadata, rotate, crop
- **Video and audio:** compress, convert, trim (uses your FFmpeg)
- **Downloads:** save video from a URL (uses your yt-dlp)
- **Three ways to use it:** terminal UI, scriptable CLI, and a local web page

## Build from source

You need [Rust](https://rustup.rs), plus `bash`, `curl`, and `unzip`. On
Windows, use Git Bash, which is enough by itself, and the MSVC toolchain.

```sh
bash scripts/fetch-opentui.sh
cargo run
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for the project layout and checks.

## License

[MIT](LICENSE)
