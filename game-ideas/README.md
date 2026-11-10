# Game Ideas

Open **Game Ideas** on an online, writable machine before choosing a game folder. Keep a conversation, eight-field design brief, chosen Godot 4 or Web engine, and up to four PNG/JPEG/WebP references together. Browser Web Locks coordinate live assistance/handover across windows; hosts without them refuse those actions. Ideas are saved in this client's IndexedDB, separated by connection, machine and signed-in viewer. They are not synced to another browser or computer. Save before closing the tab; switching ideas saves the brief. Up to 24 ideas and 40 conversation messages per idea are retained. Delete a saved idea using its explicit confirmation to free space; created game folders are kept. If another window changed an idea, **Reload saved idea** reads its saved version without overwriting it and keeps this tab’s brief edits available under **Restore my unsaved edits** for review before saving.

Idea assistance uses the machine's existing Prompt enhancement configuration and requires its enabled Claude provider and a daemon advertising tool-free idea support. It has no tools or project access and receives reference **captions only**, never image pixels. Provider failures preserve the sent question. Suggested briefs require explicit adoption; a changed design cannot accept an old suggestion. Conversation/brief storage is bounded to 256 KiB, with a separate 128 KiB check reserve and 64 KiB operation-metadata reserve. The seven-point check remains available when the conversation is full (its result is saved separately), and reports its provider/model and largest risk; engine, brief or selected-reference edits make it stale.

**Make it a game** requires a complete brief and current check. Choose a parent folder in the host picker. The host exclusively creates a fresh folder with a minimal Godot scene or Web page, `NOTES.md`, `.cadre-game.json`, the full frozen `.cadre-idea.json` conversation/check, and the original selected image bytes. Existing folders and unsent chats are preserved. An interrupted handover keeps its partial folder and reports the path; a lost creation acknowledgement says a folder may exist and asks you to inspect that path; it does not claim a finished game. The action prepares a normal new-chat draft. Choose the provider/model and press **Send** to start the game agent with normal tool approvals.

## Shared game manifest

**Retry idea reply** reuses a failed request's saved question, including the final conversation turn. Before calling the provider, chat assistance reserves room for the largest accepted reply (including JSON escaping and its canonical design source); concurrent edits cannot consume that reservation. The reservation is released on completion, failure or interrupted-request recovery. If it cannot fit, no inference starts. Handover retries keep every earlier incomplete folder path visible. When path history fills operation storage, further attempts stop before creating another folder.

`.cadre-game.json` version 1 is the reusable game-library/starter contract (`GameManifestV1` exported from `./model`). `id` is a new game UUID independent of the source idea. Paths are project-relative and use forward slashes. A library can read this file without parsing the idea archive; the archive remains immutable provenance.

```json
{
  "version": 1,
  "id": "game-uuid",
  "title": "Rain garden",
  "engine": "godot",
  "notes": "NOTES.md",
  "references": [{ "id": "reference-uuid", "path": "references/reference-uuid.png", "caption": "Soft light" }],
  "origin": { "kind": "idea", "ideaId": "idea-uuid", "archive": ".cadre-idea.json" }
}
```

Future starters should keep the `version`, stable `id`, `title`, `engine`, `notes` and `references` fields, with an appropriate `origin` discriminator. Consumers should reject unsupported versions and resolve relative paths within the game directory.
