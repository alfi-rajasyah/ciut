# Test files

Ciut measures compression and correctness with a fixed set of public files.

- Use only files that you made, public domain files, or CC0 files.
- Never use real documents that belong to a person or a company.
- Record each file in `corpus/manifest.csv` with the columns
  `path,source_url,license,sha256`.
- `corpus/images` holds small images for the automatic tests.
  `corpus/make-images.sh` made them, and they have no URL in the manifest.
- `corpus/make-clips.sh` makes 15 video and audio clips in `corpus/files/clips`
  from the NASA recordings in the manifest.
- Do not commit large files. `bash scripts/fetch-corpus.sh` downloads them to
  `corpus/files/`, which Git ignores.
