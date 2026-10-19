---
name: perforce-workflow
description: Use when the user is working in a Perforce (Helix Core / p4) checkout -- a UE project, a studio tree, or any workspace where files are opened, edited and submitted through changelists rather than committed to git. Explains the changelist binding, what to call before opening a file, and why a binary asset needs an exclusive lock.
---

# Working in Perforce

Perforce is not git with a different verb. Three differences change what you should do:

1. ****Editing is not implicit.** A file changed on disk is not "modified" until it is *opened*
   (`p4 edit`). Most clients are `noclobber` or read-only, so writing a file that was not opened
   fails with a permission error, or the edit is invisible to `p4 submit`.
2. **Work is grouped in a changelist, not a commit.** A changelist is created first, files are
   opened *into* it, and the description is written before submitting — unlike a commit message
   written afterwards.
3. **Binary assets take a lock.** A `.uasset`, `.umap`, `.psd` or `.png` opened for edit by one
   client is locked against everyone else. Two agents in one checkout editing one asset collide,
   and the second `p4 edit` fails rather than merging.

## The order to call the tools in

1. `p4_status` — **first, always.** It answers whether this machine is a client workspace at all,
   which server and user it talks to, whether the machine is logged in, and which changelist this
   chat is bound to. If it reports `P4_NO_CLIENT`, stop and tell the person; no other tool will
   work, and guessing a client name writes to the wrong one.
2. `p4_changelists` — look for an existing pending changelist worth adding to before creating one.
   A team member may have already made the changelist for this task.
3. `p4_create_changelist` — only when none fits. It binds this chat by default, which is what
   makes every later `p4_open` land in it. The description is required and should say what the
   change is for, the way you would write a commit message.
4. `p4_open` — before writing a file. Pass the workspace-relative path. If it refuses with
   `P4_LOCKED`, **do not retry and do not try to resolve it yourself**: report who holds the lock
   (`p4_locks` names them) and let the person decide.
5. `p4_changelist` — after opening, to confirm the file list is what you expect and nothing else
   was opened by accident.

## Binding, and why you should not skip it

`p4_bind` records "this chat's work goes in this changelist". It does not move files — it is an
association the panel draws and the other tools default to. **Two chats in one checkout have
separate bindings**, so a binding is not a claim about the directory.

If a call needs a changelist and this chat has none, `default` is the fallback. That is a real
changelist and it works, but it cannot be described or shelved before it is submitted, so prefer
creating one.

## Reverting

`p4_revert` discards local edits and releases the lock; it cannot be undone. It refuses a file
that is not open in this chat's changelist, which is a guard against cleaning up someone else's
work in a shared checkout. **Ask the person before calling it** even when it is allowed.

## Reading a lock

`p4_locks` takes a path and answers who has it open, in which changelist, and with what action.
`heldByOthers` non-empty means somebody else has it. That is the question to ask before any edit
of a binary asset, and it is cheaper than the failed `p4 edit` that answers it otherwise.

## What not to do

- Do not run `p4` yourself through a shell when a tool exists for it. The tools know the
  connection this workspace uses; a bare `p4` in a daemon-spawned process inherits no `P4PORT`.
- Do not `p4 submit`. Submitting is a person's decision, and this plugin does not offer it.
- Do not assume a path is in the depot because it is in the directory. A file that is not under
  a client view is not mapped, and `p4_open` will say so.
