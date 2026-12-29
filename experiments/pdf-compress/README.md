# PDF compression prototype

A throwaway prototype that shows how qpdf, mozjpeg, and lossless JBIG2 work
together. It is not part of the workspace or CI.

```sh
bash scripts/fetch-corpus.sh
cd experiments/pdf-compress
cargo run --release -- INPUT OUTPUT [DPI] [QUALITY]
```

What it does:

- Resamples images to 150 DPI at their drawn size and encodes them with mozjpeg.
- Encodes 1-bit scans as JBIG2, and decodes each result to check that no pixel
  changed. Lossy JBIG2 can swap similar characters, so it is not used.
- Packs streams and objects with libdeflate and qpdf.
- Keeps the original when the result is not smaller.

What the engine still needs:

- Font subsetting. Fonts are most of the size of text documents.
- Recompression of images that are already JBIG2.
- Images in Indexed, Separation, and other color spaces.
- A warning for signed files.
