# Gear Zero Sync

独立的 macOS 本机插件，包 ID `gear-zero-sync`。入口只有两个操作：**上传到云端**与**下载到本地**。首页只连接账号，不读取或扫描本地项目。目录已删除时也能选择云端游戏；“选择其他本地目录”复用 Gear Cadre 的目录选择器，注册并打开所选目录的 Sync 面板。

已上传版本可在结果下方“上传自己的封面”：选择不超过 8 MiB 的静态 PNG、JPEG 或 WebP，预览后点击“保存封面”。只修改所显示的版本，不重新构建或上传源码，不改变公开状态；若该版本已经公开，其公开封面也会更新。失败保留当前选图，账号、环境、项目或版本改变时清除选图。云端封面发生冲突时，刷新结果并重新选图后再保存。需要云端 `customCoverUpload: 1` 能力与支持二进制传输的新版 Gear Cadre。

上传必须先通过本机 Web 构建和本版实机截图；没有有效的 `index.html`、构建工具缺失、导出配置错误或构建失败时，停止在本地，不创建云端项目、不上传源码。构建和截图通过后，首次上传才创建私有项目，并同时提交源码、可试玩资源与 `reference: promo/screenshot.png`。需先确认源码清单，并登录支持 `sourcePush: true` 的服务。

- Godot：安装 Godot 和匹配的 Web export templates，配置主场景、Compatibility 渲染器及名称为 `Web` 的导出预设；可在本插件设置中指定 Godot 路径。
- npm / pnpm：安装对应工具，提交锁文件并提供 `package.json` 的 `build` script；先安装锁定依赖，再执行构建。
- 静态网页：源码中需包含可直接运行的 `index.html` 和资源。

构建类型自动识别，默认 Godot 输出到 `build`、npm / pnpm 输出到 `dist`、静态网页使用根目录。需要自定义时配置 `gear-zero.build.json` 的 `kind` 与 `outputDir`；非静态构建目录必须与源码根目录分开。构建只在独立快照中进行，不复用本地旧构建目录，不改写用户源码。

上传页自动检查选定目录，选择“创建新游戏”或“上传已有游戏的新版本”。点击“确认并上传”后展示目标和覆盖范围；确认后自动保存配置、关联目标并构建上传，不再单独点击保存或确认清单。取消不会保存配置或启动任务。已关联时显示云端名称、游戏 ID 与环境，通过“更换云端游戏”重选目标。

“云端游戏名称”仅用于首次上传创建私有云端游戏，不决定本地目录名。已关联后显示云端目标摘要，保存设置不修改云端名称或介绍。未关联时，名称优先读取 `project.godot` 的 `config/name`，其次读取 HTML 标题、`package.json` 的 `productName` / `name` 和 README。文件夹名只作缺省提示。六个语言名称默认沿用主名称，已有名称保留，语言与简介在折叠的高级设置中编辑；普通配置保存保留完整 `presentation`。游戏界面语言仅从 `locales/catalog.json` 的已有语言键检测，未检测到时不会声称游戏支持六种语言。

上传前卡片展示源码文件数、大小、排除文件数、构建类型和目标。排除统计只读取文件元数据、不跟随符号链接，最多遍历 100,000 个条目；超过上限或部分排除内容无法读取时明确显示“至少”，其他统计失败可重试。上传完成必须取得可试玩版本 ID，显示私有试玩版本和“打开云端游戏”。

macOS 构建后、上传前用临时 Chrome 打开 `?lang=en`，观察启动代码是否通过 `URLSearchParams.get("lang")` 读取传入值，显示“已检测到读取”“未检测到读取”或“无法判断”。只检查参数读取，不验证翻译内容、不更改云端语言标识。页面就绪后最多观察 15 秒；其他解析方式或更晚读取会显示“未检测到”，不能据此认定游戏不支持。语言检测失败时只记录原因；随后的必需实机截图仍必须通过，缺少 Chrome 或 Node.js 会阻止上传。结果绑定本次构建与上传任务；恢复已保存清单的上传保留原结果，清单保存前中断则重建并重新检查。

新上传使用 `task.start` 的 `upload` 动作，daemon 内部仍以 `push` 保存个人同步任务，兼容旧恢复记录；使用 `mode: "playable"` 导入协议。冻结源码后，在独立目录构建并校验 Web 入口，再一起上传源码与试玩清单。不执行公开发布，本包携带独立截图 worker 和运行依赖，不依赖接单助手安装。上传是本地完整覆盖云端；云端 head 在任务开始后变化时会拒绝任务并要求重新确认。拉取则完整覆盖本地受管理文件，保留被安全规则排除的本地内容。

下载页独立展示云端游戏与下载位置，不要求配置上传项目、不扫描上传清单，完成后保留下载结果。下载位置默认使用当前选定项目目录，可选择“直接到此目录”或“在此目录新建子目录”，默认新建子目录，并显示最终目标路径。直接导出要求目录完全为空，隐藏文件、`.git` 和空子目录均算非空；目录非空时保留用户输入并提示选择空目录或新建子目录，不提供覆盖入口。需要支持 `emptyDirectoryDownload` 的新版 daemon。下载期间新增文件会阻止写回，重试与恢复仅识别本次任务自己的文件和日志，不覆盖后来出现的用户内容。已关联目录可在下载页展开“用云端版本更新当前本地项目”，确认覆盖范围后更新。拉取完整覆盖本地受管理文件，上传完整覆盖云端源码，不做三方合并。取消或重启后可重试原任务。用户 Git index、分支、remote 和历史保持不变。

上传前，页面会检查根目录和嵌套目录中的 `.gitignore`，并展示源码清单和排除范围。没有 `.gitignore` 时仍可上传，内置安全规则继续排除敏感目录、凭据、依赖缓存、符号链接。超限源码会阻止上传，不会静默丢弃。规则不必命中当前已有文件。例如，可用根目录规则持久排除本地验收产物：

```text
# 截图、录屏和验收记录留在本机
/artifacts/
```

支持 Git 完整语法，包括通配符、`!` 例外、转义和子目录规则；被排除目录下的规则不参与匹配。每份最多 16 KiB、最多 256 份、合计最多 256 KiB。由 Git 在隔离临时仓库中匹配，不读取全局配置或 `.git/info/exclude`，项目无需初始化 Git。源码同步对历史已跟踪文件也执行排除。生效的规则文件和 `gear-zero.build.json` 始终保留在源码中；试玩产物使用独立清单，安全过滤仍生效。

检查清单会展示排除规则和统计信息。上传前确认“本地覆盖云端”，拉取前确认“云端覆盖本地”；云端 head 并发变化时任务会被拒绝，不会静默覆盖。中断后继续使用原快照和写前日志。

此功能需要 `/desktop/me` 声明 `sourceIgnoreVersion: 1`。服务先提供路径和规则，再按客户端确认的范围返回固定版本源码；旧客户端访问含规则的项目会收到升级提示。升级边界包括原本已经携带 `.gitignore` 的项目。应先部署服务端，再用配套客户端完成 Staging 验收后发布客户端；过渡期间旧客户端不能同步含 `.gitignore` 的项目。

重新纳入目录时，先读取该目录新生效的云端规则并处理冲突，再下载普通文件。上传和重试均检查冻结源码中的规则及清单；尚未完成且不符合要求的旧任务必须取消，补齐后重新上传，不能通过后来修改本地文件放行旧清单。已进入云端处理或完成的任务仍可查询结果、对账及恢复本地文件。下载和拉取无 `.gitignore` 的旧项目仍可使用。若历史云端规则编码或大小不受支持，错误会指明文件，可在云端房间修正后重试；有效的新源码上传也可以替换它，历史版本保留。

## 必需实机截图与恢复

从本轮冻结源码构建并运行最终 `playable` 目录。Chrome 使用独立临时配置，截图总时限 120 秒。worker 等待可见 Canvas 绘制或可确认的 DOM 游戏画面、加载层消失及显式加载协议 ready；有明确开始按钮时点击一次。运行错误、本地构建资源加载失败、黑屏、纯色或无法确认游戏画面均阻止上传。透明 HUD、已经淡出的加载层和失败的可选外部统计请求不会遮蔽已确认的游戏画面。PNG 固定为 1280×720，完整解码、校验 CRC，且不超过 8 MiB；不以压缩后图片大小猜测画面有效性。

截图收据绑定本地操作 ID、冻结清单指纹和 PNG SHA-256，传输及提交前复核。构建中的旧 `promo/screenshot.png` 不进入试玩目录，源码中的原文件保留。此路径专用于本版实机截图；游戏运行时若依赖这里的旧素材，会因资源缺失而阻止上传，应将运行素材改用其他路径后开始新任务。截图失败前不创建项目、导入或上传文件。个人 Sync 与接单交付使用相同检查，保留既有文件压缩行为。

- **重新截图**：运行同一冻结产物，成功后等待上传。
- **重试上传**：缺图时先补拍；截图有效时继续原任务。网络断开或响应丢失后，通过原导入 ID 对账。
- 更改配置或上传新的本地修改前，先取消当前任务并重新开始。冻结源码、上传配置和恢复记录保留；重试不读取后续本地修改。
- 服务端只有返回 `ready` 和非空 `versionId` 后才显示可玩版本成功。截图生成成功本身不表示上传成功。

## 登录与升级

同一环境的代码同步与接单助手共享登录。每个面板独立选择 Staging、Prod 或配置的 PR Preview；两环境的绑定、共同版本、任务和通知隔离。退出账号作用于同环境两包；停用插件不退出账号，只停止本包任务。

升级一次性继承旧合包启用状态和接单配置，此后两包分别安装、启停。接单项目在旧同步入口显示迁移按钮，跳转接单助手的项目交付页。旧纯源码任务按原清单恢复，完成后明确显示尚未构建试玩。旧可玩任务在转移或提交前必须补拍；已创建但未提交的清单变更会先取消旧导入，再以新导入 ID 注册相同冻结内容。已经排队或提交的任务只查询原结果，避免重复生成版本。凭据、绑定、共同版本、操作目录与 `.gear-zero/sync-recovery/` 保留。

本包包含本机 Web 构建和私有试玩上传。独立的 Gear Zero Arcade 编辑器可在每次宿主确认后公开当前已上传的试玩版本，或修改房主的 remix 权限；普通同步页不自动公开，名称翻译仍独立。需要接单时独立安装 `gear-zero-help`，接单授权不能通过个人同步入口使用。

## 开发与验证

界面和契约在本包，两个包使用 `../gear-zero-shared/` 的编译期源码；每个浏览器入口构建成独立 HTML，安装后不依赖另一个包。daemon 内部共享同步、凭据和恢复引擎，分别检查插件身份、贡献入口、方法和启用状态，同一真实目录共用写入锁。

`pnpm --filter @cadre/gear-zero-sync-plugin test`；daemon 的 `gear_zero_sync` 测试覆盖路径、排除规则、冲突、恢复与源码导入。Cadre 集成和 GUI 验收见 `docs/reviews/2026-09-10-zero-plugin-split.md`。普通源码同步与接单授权边界保持独立。

## 界面语言

支持 English 和简体中文，打开面板时跟随 Gear Cadre 的语言设置。切换语言后重新打开面板即可生效。游戏名称、对话、代码和构建日志保留原文。商店与标签页使用固定英文名称，启动按钮统一为 **Open**。

Production uses `https://gearzero.ai`; Legacy production remains selectable at `https://zero.alayalab.ai`. Credentials are isolated by origin and are never copied automatically.

## Arcade review

The separate **Gear Zero Arcade** editor reads the current personal Sync binding. Connect/upload in Sync first, then refresh Arcade. Public publication and remix changes each require a host confirmation naming the native account, origin, game and uploaded version/effect. The local macOS owner and current cloud owner/capabilities are rechecked. Player notifications are disabled. Help delivery is excluded. Each review expires after two minutes and can be committed once; changed state requires a fresh review. Uncertain public writes are never automatically retried. OAuth is outside this package change.


### Review cloud changes locally

For an existing private project with a pinned source base, **Merge cloud changes
(review first)** prepares base/local/cloud snapshots. Resolve text, binary,
delete/modify or tree conflicts, then inspect the added/modified/deleted paths.
**Apply reviewed merge** confirms the folder, account and exact versions before
conditionally writing local files. No upload or publication occurs. Typed tuning
values can merge independently while preserving other metadata and text layout.
References removed remotely remain local. Agreed exclusion rules protect local
excluded files. Over-limit required source refuses preparation rather than being
silently omitted. Folder-case aliases across versions require a consistent rename.

**Undo this merge** conditionally restores both local files and the previous
source base. Later edits refuse undo; a successful upload retires it. Recover an
interrupted write before starting another task. The controls stay hidden with an
older daemon or in Help delivery. OAuth and protected workspaces are outside this
feature.


### 源码上传计划

上传与接单交付先检查路径和实际大小：最多 20,000 个源码文件、单文件 256 MiB、总计 512 MiB。
超限时仅可舍弃的 `references/` 参考资料能留在本机，按聊天/链接、散放参考、图板顺序，优先考虑较大文件。
笔记（md/txt/json）、隐藏路径、关键帧、截图、必要源码和云端已有路径始终受保护。
页面列出包含与留在本机的文件、大小及最大阻塞文件，需要明确确认后才能继续。
必要文件仍超限时请调整项目或明确排除规则，取消后重新检查。本地文件不会删除。

接受的计划随任务持久保存，路径、大小、规则或固定云端元数据变化后重新检查；复制期间内容变化会拒绝快照。
冻结后的重试只用已冻结源码。上传完整替换云端源码，不自动保留仅在云端的文件；构建设置只在清单中传递，不新增源码文件。
有留在本机或超限文件时仅检查元数据，不显示内容改动数量。独立云端合并仍扫描完整范围，不执行参考裁剪。
