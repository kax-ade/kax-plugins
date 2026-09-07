# Gear Zero Sync

macOS 本机 Gear Cadre 插件。首次确认项目目录、源码清单和构建配置后，支持一键上传私有游戏、拉取云端源码、解决冲突及独立发布到 Arcade。

默认服务器是 **Staging**。本功能的端到端验收只允许在 Staging 使用专用测试账号和测试游戏；不得运行 Production 晋级或修改生产游戏。

构建类型：Godot 4.7 官方编辑器（需对应 Web templates 及 Web preset）、npm/Vite（package-lock.json）、pnpm/Vite（pnpm-lock.yaml）、静态 HTML。构建依赖在临时副本中按锁文件安装。源码历史、缓存、凭据、符号链接、submodule 和 Git LFS 不同步。

Vite 项目需将 `base` 配置为 `'./'`，确保导出资源使用相对路径。服务端会拒绝入口引用的 `/assets/...` 绝对路径及清单中缺失的资源；插件不会自动修改原项目配置。

实现分工：本目录持有界面与契约；gear-cadre 的 `cadred::gear_zero_sync` 持有权限、快照、Git 三方合并、任务和凭据；gear-zero 的 `/desktop` API 持有设备授权和可恢复导入。

任务、共同版本和凭据分别保存在 daemon state directory 与现有 secret store。写回时的真实文件备份保存在项目 `.gear-zero/sync-recovery/`，此目录不上传；处理中断时使用“恢复中断的本地写回”。不改动用户的 Git index、branch 或 remote。上传后的源码仍为私有，只有“发布到 Arcade”更新公开游戏。

## 当前验收边界

代码已获准合并并部署到 staging。服务端授权、导入和指定提交源码读取已部署；Host 的 npm 临时目录权限修复已合并，等待 Runtime 2.26 部署。完整验收仍在进行，不能将下述部分通过报告为首版全量交付。

实际 staging 已验证：

- Godot Bus Jam、npm/Vite 和静态 HTML 首次上传、私有试玩及独立公开发布；Bus Jam 真实加载 WASM/PCK，Vite 的 Three.js 场景可交互，静态游戏在手机尺寸可玩。
- 静态 HTML 完成云端 AI 构建、拉回、冲突解决、再上传和发布。文本手动合并、二进制选择、删除冲突、取消不写回，以及合并期间本地继续编辑后的拒绝写回均通过。
- Vite 的云端源码已拉回并再次上传，已有 Git 分支、HEAD、remote、暂存区、未暂存笔记与排除的凭据测试文件保持原样；云端试玩构建因 Host 权限问题失败，须在 Runtime 2.26 重试。
- Bus Jam 上传中重启专用 daemon 后继续同一个任务，没有重复创建游戏或版本。测试使用独立副本，不修改原始项目。
- 指定历史提交下载及哈希校验、重复请求、上传中哈希不符、路径穿越、敏感文件和超限文件拒绝、活动云端 Build 拒绝上传、非成员访问拒绝与设备撤销均通过。已有公开版本在后续私有上传后保持不变。
- 最新真实插件面板在上传完成后将本地变化数从 1 自动刷新为 0；沙盒 iframe 的 1280px 和 720px 渲染检查通过。

剩余主链路是 Runtime 2.26 的 Vite 云端可玩构建，以及 Bus Jam 云端构建后的拉回与再上传。尚未在共享 staging 上主动重启后端或注入 Git 更新后数据库崩溃；这些恢复情形由本地后端回归覆盖，不能称为真实 staging 故障演练。Production 晋级未获授权，也不属于此次验收。
