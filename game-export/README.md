# Game Export

On the macOS desktop, open this plugin for a local project or chat. Enter an existing static Web output directory relative to that workspace (`dist`, or `.` for a deliberately prepared public root). It must contain `index.html`.

Review included files, exact raw/ZIP bytes and held-back entries. Acknowledge the review, then save the immutable ZIP using the host save dialog. A cancelled dialog is not a saved export. Reviews expire after ten minutes and are released when the local connection closes or the plugin is disabled.

Limits: 64 MiB per file, 128 MiB of included content, 136 MiB ZIP, 4096 included files, 8192 inspected entries, 32 directory levels, 512-byte paths and 1 MiB of reviewed path names. Symlinks, hard links and special files are refused. Case collisions and filenames incompatible with Windows are refused.

Hidden entries, recognized source/reference files and development directories are held back by filename policy. Excluded directories are named without inspecting their contents or calculating their sizes. Files outside the selected output are not inspected. This is not general secret detection; inspect the complete included list before saving. Runtime files are otherwise preserved when slimming is unchecked. Do not use reserved source/reference directory names for runtime assets.

The source is unchanged. No commands, build hooks, uploads, authentication or publishing run. External URLs, server requirements, omitted references, mobile controls, physical-phone performance and save durability are not validated. Actual ZIP bytes are reported, with no network download estimate or compression assumption. After extraction, use a static HTTP server where your game requires one.

Enable **Slim captured output** before review to omit media not named in bounded captured text, reduce eligible embedded GLB JPEG/PNG pictures to at most 2048 pixels and subset eligible standalone TTF/OTF fonts. Captured/final bytes, optimized copies, warnings and held-back paths appear in the review. Changing this choice invalidates the review and acknowledgement. Only the copy changes; test the extracted game.

This name/suffix scan is not runtime analysis. Directory enumeration, uncertain loaders, remote scripts, opaque packs, invalid UTF-8 or oversized text retain media; dynamic/external text retains whole fonts. Unsupported GLB/font layouts, embedding restrictions and nonshrinking results retain original bytes. Packed Godot content and WOFF fonts are unchanged. Capture limits apply before slimming.
