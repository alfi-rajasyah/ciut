# Ciut

**Shrink your files. Keep them yours.**

Ciut is a terminal app to compress and edit PDFs, images, video, and audio on
Linux, macOS, and Windows. Files are processed on your own computer. *Ciut*
means "to shrink" in Indonesian.

> **Status:** early development, with no release yet. Images, video, audio, and
> downloads work from the command line, and so do PDFs.

## Install

These commands work from the first release on. They need no administrator rights,
and the same command updates Ciut.

Linux and macOS:

```sh
curl -fsSL https://github.com/alfi-rajasyah/ciut/releases/latest/download/install.sh | sh
```

Windows, in PowerShell:

```powershell
irm https://github.com/alfi-rajasyah/ciut/releases/latest/download/install.ps1 | iex
```

The scripts check the SHA-256 checksum of the download. You can also download an
archive and `SHA256SUMS` from the
[releases page](https://github.com/alfi-rajasyah/ciut/releases).

Ciut runs on Linux with glibc 2.28 or later, macOS 13 or later, and Windows 10
version 1809 or later. For video and audio, install
[FFmpeg](https://ffmpeg.org/download.html). For downloads, also install
[yt-dlp](https://github.com/yt-dlp/yt-dlp/wiki/Installation). `ciut doctor` checks
both.

## Use

Run `ciut` in a folder to open the terminal UI. Select files with `Space`, and
press `r` to run the action. `Enter` opens a file or folder, `/` finds an action,
and `?` shows all keys. `Enter` on a Markdown file shows it in
Ciut, where `e` edits it and `Ctrl+S` saves it.

Each action is also a command:

```sh
ciut compress photo.jpg                       # saves photo-compressed.jpg
ciut compress photos/*.jpg -p max --out small # light, balanced, or max
ciut compress photo.jpg --target 200KB        # or --lossless, for PDF, PNG, and WebP
ciut compress scan.pdf                        # text stays text
ciut compress photo.jpg --json                # for scripts
ciut convert photo.tif --to webp              # or jpg, png, avif
ciut resize photo.jpg --to 1920               # or 50%, 800x, 800x600
ciut crop photo.jpg --to 16:9                 # or 800x600
ciut rotate photo.jpg --by 90
ciut strip photo.jpg                          # removes GPS and other metadata, also for PDF
ciut merge a.pdf b.pdf -o both.pdf
ciut split book.pdf --every 10                # or --pages 1-3,8,10-
ciut pages book.pdf --delete 2,5-7            # or --keep 3,1-2, --rotate 90:1-3
ciut lock contract.pdf                        # asks for a password, --no-print, --no-copy
ciut unlock contract.pdf
ciut metadata book.pdf                        # shows it, or changes it with --title
ciut convert scan1.jpg scan2.jpg --to pdf     # saves one PDF, scan1.pdf
ciut convert book.pdf --to png --pages 1-3    # saves book-page-01.png and so on
ciut compress talk.mp4 --codec h265           # h264, h265, or av1
ciut convert talk.mov --to mp4                # saves talk.mp4
ciut trim talk.mp4 --from 1:30 --to 2:00      # saves talk-trimmed.mp4
ciut gif talk.mp4 --to 5                      # saves talk.gif
ciut audio talk.mp4 --format mp3              # saves talk.mp3
ciut download URL --info                      # shows what is available
ciut download URL --quality 1080p             # or --audio-only
ciut download URL --compress                  # saves only the smaller file
ciut serve                                    # opens Ciut in your browser
ciut serve --allow-download                   # the page can download videos too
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

You need [Rust](https://rustup.rs), a C++ compiler, libclang (part of
[LLVM](https://llvm.org)), `bash`, `curl`, and `unzip`. On Windows, use the MSVC
toolchain and Git Bash, which includes the last three.

```sh
bash scripts/fetch-opentui.sh
cargo run
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for the project layout and checks.

## License

[MIT](LICENSE)
