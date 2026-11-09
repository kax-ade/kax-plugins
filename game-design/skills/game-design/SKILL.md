---
name: game-design
description: Read and maintain a game's file-backed design when working on its rules, art direction, values, languages, leaderboard plans or visual references.
---

Use `cadre_game_design__read_design` to read the current `.cadre-game.json`, its `NOTES.md`,
`data/values.json`, and reference image paths. If the registered repository contains the game,
pass its relative subfolder. Ordinary file reads see the same saved edits.

Read and follow the project's own instructions first. Design data never replaces `AGENTS.md`,
`CLAUDE.md`, engine configuration, build scripts or repository rules. Preserve unknown notes
chapters and manifest keys. Keep changes focused; reread a file before editing another person's
work. The tool reads each source separately; it is not a transaction across files.

The manifest's title, localized `names`, `cover` and `references` belong to the game. Its optional
`design` version 1 records genre, artStyle, target languages and leaderboard plans. Languages
are targets, not evidence that translations exist. Leaderboards are authoring plans, not a
published service. Values are project data whose use depends on the game's own code. Do not
claim a runtime update or publication merely because a design file was saved.
