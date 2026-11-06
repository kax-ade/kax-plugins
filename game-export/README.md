# Game Export

On the macOS desktop, open this plugin for a local project or chat. Enter an existing static Web output directory relative to that workspace (`dist`, or `.` for a deliberately prepared public root). It must contain `index.html`.

Review included files, exact raw/ZIP bytes and held-back entries. Acknowledge the review, then save the immutable ZIP using the host save dialog. A cancelled dialog is not a saved export. Reviews expire after ten minutes and are released when the local connection closes or the plugin is disabled.

Limits: 64 MiB per file, 128 MiB of included content, 136 MiB ZIP, 4096 included files, 8192 inspected entries, 32 directory levels, 512-byte paths and 1 MiB of reviewed path names. Symlinks, hard links and special files are refused. Case collisions and filenames incompatible with Windows are refused.

Hidden entries, recognized source/reference files and development directories are held back by filename policy. Excluded directories are named without inspecting their contents or calculating their sizes. Files outside the selected output are not inspected. This is not general secret detection; inspect the complete included list before saving. Runtime files are otherwise preserved without reachability pruning. Do not use reserved source/reference directory names for runtime assets.

The source is unchanged. No commands, build hooks, uploads, authentication or publishing run. External URLs, server requirements, omitted references, mobile controls, physical-phone performance and save durability are not validated. Actual ZIP bytes are reported, with no network download estimate or compression assumption. After extraction, use a static HTTP server where your game requires one.
