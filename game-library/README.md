# Game Library

Enable **Game Library** in the Plugin Store and open it on a machine you own. **Review new game**
creates an original Godot 4 2D/3D or dependency-free Web 2D/WebGL 3D starter in a fresh UUID-suffixed
folder. Choose a default games directory, or choose its parent each time. Godot starters need Godot
4 to run; Web starters open with `index.html`. Creating a starter never downloads dependencies or
starts an agent.

**Bring an existing game** inspects its selected folder and recognizes game roots one child level
below. The native read-only preview shows the game/build root, the actual repository root CADRE
would register (including linked Git worktrees/Perforce), exact new files, nested repositories and
project configuration paths. Large/deep/unreadable scans report that they are incomplete. The picker
and inspection write nothing. Choosing a candidate runs a fresh inspection of that game root.

Every creation/adoption/Open requires explicit trust of the displayed game, repository and parent
configuration scope. This is a folder trust decision, including changes made later by its authors;
it is not a file-content signature. Opening a chat prepares an ordinary draft and requires **Send**
to launch an agent with normal approvals. An existing unsent draft is never replaced. An already-sent, authorized project registration may
finish after the frame closes; stale draft writes remain fenced. Trusted project
settings/hooks can execute when the agent starts. Review again if the displayed inspection changes.
Trust is not remembered as a reusable grant or shared with another viewer.

Adoption creates only an absent `.cadre-game.json` and, when absent, `NOTES.md` inside the selected
game root. Valid G11 idea manifests retain their game ID, notes and archive provenance. Existing
files, nested repositories and VCS state are never overwritten, moved, deleted, initialized or
converted. Duplicate game IDs at different paths and changed/missing manifests at retained library
paths are refused. Starter manifests are written last; an interrupted creation without its manifest
does not become a listed game. Later development can rename or replace the original template files
while keeping its manifest identity. Interrupted operations retain every file and save their partial path for inspection; there
is no automatic repair or cleanup. Inspect and explicitly adopt/restore the retained folder before
another creation/adoption writes into a different path; its recovery record is not silently replaced. The existing filesystem authorizer’s check-then-use symlink race
remains a platform limitation; exclusive creation guarantees no existing target file is overwritten.

New library entries follow the matching project manifest’s game title and cover. Rename creates a
local **display title** override, leaving folders and manifests unchanged; **Use game name** removes
that override. Legacy entries keep their existing local title. A locally uploaded cover wins until
the project cover ID changes; **Reset cover** removes the local override and uses the project cover. Pin/unpin,
Move earlier/later within the displayed pin group and search results, search by title/path, and upload/reset covers organize the library. Unlist hides
the card and retains its metadata, files and chat history. Restore its card under **Show unlisted**,
or inspect its same manifest-bearing folder again. Open always rechecks the folder identity.
Unsaved display-title drafts survive reloads and searches. Rename saves the draft; **Discard display
title draft** restores the displayed saved title. **Use game name** explicitly clears the override.

Library metadata, covers and the default directory live in host IndexedDB, partitioned by connection,
machine and viewer. They do not sync to another browser/device. Clearing site data loses library
organization, but original game files remain and valid manifests can be adopted again. Up to 200
entries and 512 KiB metadata are retained; PNG/JPEG/WebP covers are limited to 512 KiB, 4096 pixels per
side and 16 megapixels. Web Locks coordinate host windows, with CAS revisions refusing stale edits.
A browser without Web Locks refuses mutations visibly. Native inspection requires an updated daemon.

The exported `GameManifestV1` reuses G11's version/id/title/engine/notes/references contract and adds
optional `dimension: "2d" | "3d"` plus `origin: {kind:"starter",starter:"godot-2d"|"godot-3d"|"web-2d"|"web-3d"}`
or `{kind:"adopted"}`. All referenced paths remain relative, forward-slash paths inside the game.

An unresolved folder notice can be explicitly dismissed with **Dismiss notice and keep files**.
This forgets its recovery notice only; it never deletes, repairs or changes the folder. Copy
the shown path before dismissing it if you want to inspect the retained files later.
