# Gear Zero Sync

macOS 本机 Gear Cadre 插件。首次确认项目目录、源码清单和构建配置后，支持一键上传私有游戏、拉取云端源码、解决冲突及独立发布到 Arcade。

点击“从 Gear Zero 下载”可以搜索当前环境中拥有 Owner/Editor 权限的未归档主游戏，包括直接在 Zero 创建的游戏。选择父目录和一个不存在的新目录名称后，插件下载源码并关联原游戏；下载不安装依赖、不执行构建，也不复制 Git 历史。首次上传前确认构建配置，后续上传继续更新同一个游戏。已有本地目录不会被覆盖。

下载使用固定源码快照；网络中断或取消后可“继续 / 重试”，本地新修改按现有冲突流程处理。账号、环境改变后刷新游戏列表。此入口需要服务端支持 `GET /desktop/games`；旧服务端会显示升级提示。

项目目录旁的“浏览目录…”可逐层打开工作区内的文件夹、返回上一级或根目录。点击“选择此目录”后自动检查项目，取消保留原选择；同步进行中不能切换目录。也可继续手动输入相对路径。

默认服务器是 **Staging**。本功能的端到端验收只允许在 Staging 使用专用测试账号和测试游戏；不得运行 Production 晋级或修改生产游戏。

构建类型：Godot 4.7 官方编辑器（需对应 Web templates 及 Web preset）、npm/Vite（package-lock.json）、pnpm/Vite（pnpm-lock.yaml）、静态 HTML。构建依赖在临时副本中按锁文件安装。源码历史、缓存、凭据、符号链接、submodule 和 Git LFS 不同步。

配置面板从 Godot `config/name`、网页 `<title>` 或项目说明读取正式名称，并展示可编辑的语言、玩法简介和已知本地化名称。目录名只作提示。首次创建使用这些名称；后续上传保留云端人工改名，导入版本保存自己的说明。

名称语言选择“简体中文”后，可在“已知本地化名称”点击“根据中文名生成其他语言”。插件以正式名称和玩法简介生成英文、繁体中文、日文、韩文和西班牙文名称，替换这五个输入框；简体中文始终跟随正式名称。生成后可继续编辑，点击“确认清单和配置”才会保存。此操作只生成预览，不创建游戏或修改云端名称；上传仍保留云端已有名称。需先连接 Gear Zero，服务端须支持 `POST /desktop/presentation/localize` 且已配置 Manager 模型。生成失败保留原内容，可手动重试。

本机隔离构建后，Rust daemon 启动独立 Chrome 实例及 Playwright 上下文，截取 1280×720 实机参考图，作为 `promo/screenshot.png` 上传。需要 macOS 已安装 Google Chrome，以及设置中可用的 Node.js 22 或更新版本。取消或超时会清理截图进程；截图失败仍能上传和试玩，但封面暂停生成。修好游戏加载或本机环境后重新上传即可补拍。截图过程不使用日常 Chrome 的用户配置。

服务端需支持可选 `presentation` 和 `reference` 文件类型，才能接收新版上传；旧客户端仍可连接新版服务端。上传完成和发布成功分别在房间写入去重的系统提示，版本封面生成前使用该版本实机图。

Vite 项目需将 `base` 配置为 `'./'`，确保导出资源使用相对路径。服务端会拒绝入口引用的 `/assets/...` 绝对路径及清单中缺失的资源；插件不会自动修改原项目配置。

实现分工：本目录持有界面与契约；gear-cadre 的 `cadred::gear_zero_sync` 持有权限、快照、Git 三方合并、任务和凭据；gear-zero 的 `/desktop` API 持有设备授权和可恢复导入。

任务、共同版本和凭据分别保存在 daemon state directory 与现有 secret store。写回时的真实文件备份保存在项目 `.gear-zero/sync-recovery/`，此目录不上传；处理中断时使用“恢复中断的本地写回”。不改动用户的 Git index、branch 或 remote。上传后的源码仍为私有，只有“发布到 Arcade”更新公开游戏。

## 运行与验收

服务端授权、导入与源码读取位于 Gear Zero [PR #910](https://github.com/AlayaGear/gear-zero/pull/910) 及后续修复；导入项目接续构建需要 `sourceBuildProtocolVersion: 1`。npm/pnpm 云端构建使用 Runtime **2.26 或更新版本**，其中 [PR #917](https://github.com/AlayaGear/gear-zero/pull/917) 修复了受限 Host 上临时目录的访问与清理权限。

先在 Staging 登录并使用项目副本确认源码清单、构建方式与产物目录，再上传。每次验收包含：私有试玩、云端 AI 修改并构建、拉回、保留本地修改后再上传，以及单独发布。已有 Git 项目应比较 branch、HEAD、remote、index 与排除文件；无 Git 项目走相同的文件同步流程。

还应验证文本、二进制和删除冲突，取消及同步期间的本地编辑，活动云端 Build，daemon 重启续传、重复请求、权限、路径和文件哈希。分别检查 Godot 的 WASM/PCK 与 Web 相对资源在桌面和手机尺寸的实际加载及交互。

实际测试证据与部署状态见 [Cadre PR #633](https://github.com/AlayaGear/gear-cadre/pull/633)。完整本地检查、CI、真实 Staging 试玩与故障演练分别记录；本地模拟崩溃恢复通过不表示在共享 Staging 中重启过后端。Production 晋级遵循 Gear Zero 的人工流程，不属于插件上传或 Staging 验收步骤。
