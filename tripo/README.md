# Tripo Membership

Off by default. On the local macOS desktop, connect your own Tripo Studio account by
email code. Cadre uses Tripo's unofficial Studio web API with your account's credits;
these are separate from Gear Zero coins. It asks for no password and stores the session
in macOS Keychain. JWTs stay in daemon memory. Disable blocks work; Sign out forgets the
local session and attempts remote revocation.

Open from a writable native chat to review a Tripo operation, its source assets, face count and privacy before
one generation/export. Text, image, multiview, rig, preset-animation, fewer-faces and new-texture operations use the
provider contracts exposed by Tripo Studio. Image paths are read from the bound workspace and
fingerprinted before upload; rig and animation operations require the original provider project id. Basic-plan outputs are public. Unknown plans default private;
unknown balances/prices are displayed honestly. You can approve a request for a model tool
to dispatch in that exact chat within90s. The tool cannot approve or change its inputs.

Model edits require both a retained local job from this plugin and the selected project in
Tripo's current account history; older or missing provider history fails closed for review.

Job receipts survive restart. Sent/uncertain generation and export are never replayed.
Refresh reads real provider progress; Retrieve original uses the existing task's free
download if export was interrupted or membership is required. Models stay in native
storage until explicitly copied/imported in Toolbox. GLB up to32MiB is retained; Toolbox
snapshots currently require self-contained files up to4MiB. Original geometry/compression
is preserved; no universal importer compatibility or grounding is claimed.

Recovery candidates are not proof of the original task's inputs. Explicit adoption binds
one exact original-account operator/project and recovers that output; the original
uncertain charge stays recorded and continues blocking new generation. Inspect Tripo
Studio to resolve ambiguity. Cadre does not infer refunds or cancel sent work locally.
