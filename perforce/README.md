# Perforce (`cadre.perforce`)

A session's Perforce context, as a section of its **Summary** panel — and, more usefully, as a set
of tools an agent can call.

It is the second consumer of the plugin panel API after `cadre.git-panel`, and the first one whose
data comes from its **own service** rather than from `plugin.data.*`. That is not a shortcut: the
`plugin.data.vcs.*` family is answered by running `git` in the daemon
(`crates/cadred/src/git_view.rs`) and has no Perforce arm behind it. A plugin that read it would be
reading git's answer about a Perforce tree.

## What it shows, and nothing else

One `status` call, then one `changelist` call for the bound change. Both go through the bridge's
service forward to this package's own Node service.

| state | what the panel draws | what a person does |
|---|---|---|
| not a client workspace | "No Perforce client workspace here." | `p4 client`, or set the server and client in the plugin's settings |
| `p4` not installed | "Perforce is not installed on this machine." | install the command line |
| not logged in | a muted "not logged in" beside the workspace | `p4 login` |
| a real failure | the server's own sentence, in the error tone | read it |

The four are drawn differently on purpose. Collapsing them into "nothing here" would report a
broken tool as an empty changelist, which is the same class of mistake the git panel made in `#1116`.

## The session → changelist binding

This is the part that needed a daemon change, and the part worth understanding.

A Perforce client workspace is one directory tree, and CADRE runs **several chats in one checkout**
— that is what a multi-agent control plane is for. Their `p4 opened` lists are shared. A binding
keyed by directory would therefore say "this checkout is on CL 4792" and be wrong for every chat
but the first, so the panel would lie about which changelist the work in front of you lands in.

So the binding is keyed by **session id**. The daemon already knew which session a call was for
(`crates/cadred/src/plugins/node_service.rs`) but dropped it before the child; it now passes it as
`body.sessionId`. The service stores `{ sessionId: { change, boundAt } }` in
`.cadre/perforce/bindings.json` — beside the other CADRE plugin data, in the workspace the daemon
authorised, written atomically and bounded (256 bindings, 30 days).

A call with **no** session (a project-level call) gets no binding rather than a shared one. A
model reading another chat's changelist is the failure this exists to prevent, and quietly
substituting one would be worse than reporting none.

## The connection is resolved here, not inherited

The daemon spawns a plugin service with `env_clear()` and an OS-minimum allowlist
(`crates/cadred/src/asset_studio/supervisor.rs`). `P4PORT`, `P4USER`, `P4CLIENT` and `P4PASSWD` are
**not** on it, and should not be: that allowlist is what stops a plugin reading the machine's
provider keys, and widening it for one tool widens it for all of them.

So the service resolves the connection itself, in this order:

1. the plugin's settings (`p4Port`, `p4User`, `p4Client`, `p4Path`, and the secret `p4Passwd`);
2. `.p4config` in the workspace or any folder above it, read the way `p4` reads it — so a UE
   project inside a larger client root finds the file at the client's top, exactly as the `p4` the
   service then runs would;
3. `P4CHARSET=utf8` by default, which a unicode-enabled server requires.

The server, user and client are passed as `-p`/`-u`/`-c` on every command, because `p4` ranks a
`.p4config` above its environment: a value typed into the settings has to outrank the file, and only
the command line does. The password travels as `P4PASSWD` in the child's environment, and only from
the plugin's stored secret (`p4` itself still honours a `P4PASSWD` written in `.p4config`).

## Parsing

Every command runs as `p4 -Mj -ztag`. `-ztag` is Perforce's machine-readable form and `-Mj` wraps
each record in JSON on its own line; together they are the one combination that keeps a multi-line
`desc` intact, since plain `-ztag` writes continuation lines with no prefix and plain `-Mj` returns a
single English sentence that would have to be re-read as text.

Errors are **data**: `p4` reports a warning or error as a record carrying `severity` and `generic`,
on stdout, usually with exit code 0. Treating a non-zero exit as the only failure would report an
empty changelist for a server that answered "no such changelist", so records are classified by
shape and `severity >= 3` is what fails a call.

## Tools

Every service method is also an agent tool (`mcp__cadre__perforce__<name>`), so the model and the
panel run the same code:

| tool | access | what it does |
|---|---|---|
| `p4_status` | read | server, user, client, stream, login, bound changelist |
| `p4_changelists` | read | pending changelists in this client |
| `p4_changelist` | read | one changelist and its files (defaults to the bound one) |
| `p4_shelves` | read | shelved changes |
| `p4_locks` | read | who holds one path open, and with what lock |
| `p4_bind` / `p4_unbind` | write | record / forget this chat's changelist |
| `p4_create_changelist` | write | create one and bind this chat to it |
| `p4_open` | write | `p4 edit` one file into the bound changelist |
| `p4_revert` | write | revert one file **this chat opened** |

A write tool raises the daemon's ordinary approval prompt before it runs. `p4_revert` additionally
refuses a file that is not open in this chat's changelist, so one chat cannot clean up another's
work in a shared checkout.

The `perforce-workflow` skill is shipped with the package so an agent knows the order to call them
in, and why a binary asset needs a lock.

## Deliberately not here

- **`p4 submit`.** Submitting is a person's decision. The panel and the tools stop at the point
  where the changelist is ready.
- **`p4 sync`, `p4 resolve`, `p4 merge`.** These change the checkout under every chat in it, and
  a wrong default here loses work. They belong behind a UI that shows what will change first.
- **A depot browser.** Useful, but it is a different surface (a tab, not a summary section), and
  it needs `p4 dirs`/`fstat` paging that a Summary section has no room for.
