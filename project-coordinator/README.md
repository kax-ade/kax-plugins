# Project Coordinator

Creates an independent Git worktree for each explicit working request, starts ordinary Cadre workers and records per-turn revisions, changed files, progress and decisions. Stop and checkpoint before previewing a landing. Landing preserves the destination branch and only advances it to the reviewed source. Divergence prepares a separate repair worktree.

Resolved and deleted threads retain their records, worktrees, branches and preservation refs. Reopening restores the thread without reconstructing work. Dirty files remain uncommitted. Gitlinks and nested repositories are currently refused; coordinate those repositories separately. No timed scheduler or OS isolation is provided.
