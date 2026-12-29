# Ciut

**Shrink your files. Keep them yours.**

Ciut is a terminal app to compress and edit PDFs, images, video, and audio on
Linux, macOS, and Windows. Files are processed on your own computer. *Ciut*
means "to shrink" in Indonesian.

> **Status:** early development, with no release yet. Compressing JPG and PNG
> files and downloading video work from the command line.

```sh
ciut compress photo.jpg                       # saves photo-compressed.jpg
ciut compress photos/*.jpg -p max --out small # light, balanced, or max
ciut compress photo.jpg --json                # for scripts
ciut download URL --info                      # shows what is available
ciut download URL --quality 1080p             # or --audio-only
ciut download URL --compress                  # saves only the smaller file
ciut doctor                                   # checks FFmpeg and yt-dlp
```

Ciut never overwrites a file, unless you use `--in-place`.

## Planned for 1.0

- **PDF:** compress, merge, split, organize pages, convert, passwords, metadata
- **Images:** compress, resize, convert, strip metadata, rotate, crop
- **Video and audio:** compress, convert, trim (uses your FFmpeg)
- **Downloads:** save video from a URL (uses your yt-dlp)
- **Three ways to use it:** terminal UI, scriptable CLI, and a local web page

## Build from source

You need [Rust](https://rustup.rs), a C compiler, `bash`, `curl`, and `unzip`.
On Windows, use the MSVC toolchain and Git Bash, which includes the last three.
With [NASM](https://nasm.us), JPG compression is faster on x86 computers.

```sh
bash scripts/fetch-opentui.sh
cargo run
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for the project layout and checks.

## License

[MIT](LICENSE)
