# Zero room assistance

Open **Gear Zero Assistant** from the plugin store on a local macOS machine. Connect the Zero environment and an account that has the platform's `roomAssistance` capability. The lobby is machine-scoped and works without an active chat or selected project.

Claim a pending request, choose one of the machine's registered project directories as the download parent, and download into a new folder. Cadre registers the downloaded source as an independent project and opens the independent Gear Zero Assistant delivery editor. A new local Git repository keeps a nested download separate from the parent project. Existing directories are never overwritten; normal filesystem permissions still apply.

Edit the code, confirm the build configuration, and select **回传源码与试玩**. Upload completion is separate from returning the room: reopen the lobby, describe the change, and choose **完成并归还**. The daemon refuses return if upload/writeback is incomplete or the source tree has changed since the uploaded snapshot. The helper package has no public publishing entry.

Conversation and attachments are available only while assigned. Communication never triggers Zero's AI. A room owner may reclaim at any time. The local directory remains, but the server rejects further access through the revoked grant. Downloads and sync state survive daemon restart; **继续 / 重试** resumes interrupted work. If local file writeback was interrupted, use **恢复本地文件** first, then resume; an already imported project can still be opened while its sync is interrupted. An import already accepted at the irreversible Git boundary may continue reconciling after revocation, and Zero keeps its existing write fence until that completes.

The service uses the existing desktop device credentials, source download, merge, build, upload, and recovery workflow. Assistance bindings add `helpRequestId`; completed deliveries retain `helpImportId`. An account/environment-specific map locates each request's downloaded project. Changing accounts cannot adopt another account's assistance mapping.

The matching Gear Zero change adds `room_help_requests`, the group capability, room lifecycle endpoints, and protected desktop routes. Deploy that server revision before using this client. The lobby distinguishes an unsupported server from an account lacking permission. Local tests and Playwright scenarios do not establish that either revision is deployed to staging.
