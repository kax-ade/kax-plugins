# Project Coordinator

Creates an independent Git worktree for each explicit working request, starts ordinary Cadre workers and records per-turn revisions, changed files, progress and decisions. Stop and checkpoint before previewing a landing. Landing preserves the destination branch and only advances it to the reviewed source. Divergence prepares a separate repair worktree.

Resolved and deleted threads retain their records, worktrees, branches and preservation refs. Reopening restores the thread without reconstructing work. Dirty files remain uncommitted. Clean nested repositories and initialized gitlinks require a frozen snapshot review and separate explicit owner consent. Project Coordinator and Game Build then use file-bearing copies while the original stays intact. First landing always requires explicit owner approval and retains original .git metadata as .git.cadre-backup; files become parent-tracked. This converts one finite snapshot, not an independent multi-repository merge graph. Inspect interrupted landing custody and manually establish an exact original or candidate terminal state before verified reconciliation; native recovery never resets, cleans or replays operations. No timed scheduler or OS isolation is provided.


Adoption supports macOS/Linux, up to 16 repositories, 4,096 files, 4 MiB per file and 64 MiB total.
Standalone repositories must be direct non-output game-folder children; initialized gitlinks are
recursive. A 100,000-entry filesystem inspection bound, staged parent index, dirty bytes, filters,
encoding transformations, unsupported graph, changed identity, different object formats or backup
collision refuses safely. Original index and nested histories remain retained for recovery.

Adoption refuses split indexes and any preexisting nested Git `worktrees` namespace, including stale or interrupted registrations. Landing holds a temporary registration gate through metadata relocation; a gate retained after process death requires manual inspection.

Model-facing tools may inspect or prepare a nested review. Exact snapshot acceptance, recovery reconciliation and first conversion require the owner’s Project Coordinator interface. Ordinary landing after adoption keeps the existing thread controls.

Accept the exact snapshot or verified recovery assertion using its checkbox, then confirm the action in Cadre’s interface. Nested decisions work within the normal sandboxed plugin frame.
