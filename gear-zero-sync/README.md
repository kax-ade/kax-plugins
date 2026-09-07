# Gear Zero Sync

macOS 本机 Gear Cadre 插件。首次确认项目目录、源码清单和构建配置后，支持一键上传私有游戏、拉取云端源码、解决冲突及独立发布到 Arcade。

默认服务器是 **Staging**。本功能的端到端验收只允许在 Staging 使用专用测试账号和测试游戏；不得运行 Production 晋级或修改生产游戏。

构建类型：Godot 4.7 官方编辑器（需对应 Web templates 及 Web preset）、npm/Vite（package-lock.json）、pnpm/Vite（pnpm-lock.yaml）、静态 HTML。构建依赖在临时副本中按锁文件安装。源码历史、缓存、凭据、符号链接、submodule 和 Git LFS 不同步。

Vite 项目需将 `base` 配置为 `'./'`，确保导出资源使用相对路径。服务端会拒绝入口引用的 `/assets/...` 绝对路径及清单中缺失的资源；插件不会自动修改原项目配置。

实现分工：本目录持有界面与契约；gear-cadre 的 `cadred::gear_zero_sync` 持有权限、快照、Git 三方合并、任务和凭据；gear-zero 的 `/desktop` API 持有设备授权和可恢复导入。

任务、共同版本和凭据分别保存在 daemon state directory 与现有 secret store。写回时的真实文件备份保存在项目 `.gear-zero/sync-recovery/`，此目录不上传；处理中断时使用“恢复中断的本地写回”。不改动用户的 Git index、branch 或 remote。上传后的源码仍为私有，只有“发布到 Arcade”更新公开游戏。

## 当前验收边界

实现尚未完成 staging 全流程验收，不能据本地检查宣布首版交付。仓库的 Promote Staging 只接受 main 中的提交；用户要求当前不合并任何 PR，因此暂不部署 staging，也不触发 Production 晋级。

本地已验证原生 Git 三方合并、文本/二进制/删除/目录冲突、上传中继续编辑、恢复再次中断及可执行权限；官方 Godot 4.7 和匹配模板实际导出 HTML/WASM/PCK；npm 实际安装锁文件并构建。沙盒 iframe 的桌面/窄屏渲染测试使用 daemon fixture，不代表真实 Gear Zero 端到端通过。

后续仅在 staging 使用测试账号完成 Godot、Vite、HTML 的“授权→上传→私有试玩→云端 AI 构建→拉回→再上传→公开发布”，验证真实浏览器资源加载、移动端截图、并发 Build、服务重启和网络故障。公开版本不应因失败或仅上传而改变。
