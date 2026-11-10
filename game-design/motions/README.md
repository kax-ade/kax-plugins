# Quaternius Universal Animation Library 1+2

252 motions and 52-joint rest measurements by [Quaternius](https://quaternius.com), under [CC0-1.0](./LICENSE). The official [first](https://quaternius.com/packs/universalanimationlibrary.html) and [second](https://quaternius.com/packs/universalanimationlibrary2.html) pack pages declare CC0 and allow commercial use.

`tracks.bin` contains quantized world joint rotations followed by hip positions for each action. `index.json` identifies the frames, offsets, original pack/clip names and numeric rest poses. These third-party motion measurements were recovered from the pinned Gear Zero Desktop data recording documented in `provenance.json`; they retain their CC0 terms. Gear Zero application code, authored translations/tags and UI are excluded. Cadre's reader, retargeting and interface are independently authored.

Reproduce from the documented recording with `node plugins/scripts/import-quaternius-motion-data.mjs <recording-directory> plugins/game-design/motions` at the repository root. The script verifies the complete 252-motion inventory, contiguous frame bounds and finite rest data. `provenance.json` records input/output SHA-256; packaged runtime independently checks the binary hash before use. No download, sign-in, model inference or payment occurs during use.

The CC0 licence text is retained from the public upstream mirror at the exact commit and hash in `provenance.json`; the official artist pages establish the pack terms.
