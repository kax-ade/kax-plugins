# Gear Zero Assistant

包 ID `gear-zero-help`，独立安装、启用，无需安装代码同步包。

商店只提供一个「Gear Zero Assistant」入口。接单后，从任务详情的「打开本地项目」进入该任务的交付面板。

- **Gear Zero Assistant**：机器级“任务市场 / 我的任务”，按真实悬赏金币和发布时间展示开发协助请求，支持关键词和状态筛选。
- **接单交付**：项目级配置构建、回传源码与私有试玩。大厅可下载新项目、打开交付页，交付页可返回大厅并保持环境。
- 订单详情包括求助人、房间、需求、悬赏结算、对话和附件、下载与恢复进度、交付说明和归还。

完成归还需当前协助授权、成功交付记录、本地写回完成、无未上传源码修改和交付说明。房主收回后，服务拒绝继续使用授权；本地文件保留。使用现有订单、金币和支付规则，不引入新的业务系统。

本包拥有独立 manifest、契约、两个浏览器入口和截图 worker。Godot 试玩需要相应 Web preset/templates；npm/pnpm 依赖按锁文件在临时副本安装，静态网页直接打包。Chrome 与 `playwright-core` 用于独立截图进程，不使用日常浏览器配置；本包独立携带这些运行依赖。实机截图必须通过与 Sync 相同的就绪、PNG 解码和版本指纹检查；失败阻止导入，支持重新截图及重试上传。

交付上传前，项目根目录必须有包含至少一条排除规则的 `.gitignore`；空白、注释或仅 `!` 规则不满足要求。缺失时在扫描源码、构建试玩和上传前拦截，需自行补齐后点击“检查”。源码沿用完整 Git 排除语义和范围确认，试玩产物使用独立清单。旧任务重试也检查冻结规则，不合格时须取消并重新上传；下载、拉取、云端结果查询和本地恢复仍可使用。详细规则见 [代码同步说明](../gear-zero-sync/README.md)。daemon 与两个插件需配套更新。

同环境与代码同步共享登录，每个面板独立选择环境。停用本包只停止本包任务；退出账号作用于同环境两包。旧协助映射、绑定和恢复目录继续沿用。

详见 [协助流程](ASSISTANCE.md)。本轮端到端验收仅限专用 Staging 测试账号和测试游戏，不进行 Production 晋级。

验证：`pnpm --filter @cadre/gear-zero-help-plugin test`；在配套 Cadre 中执行 `gear_zero_sync` Rust 测试与 `plugin-gear-zero-*.spec.ts` GUI 测试。源码共享目录只在编译时使用，产物不依赖另一个已安装包。

## 界面语言

支持 English 和简体中文，打开面板时跟随 Gear Cadre 的语言设置。切换语言后重新打开面板即可生效。游戏名称、对话、代码和构建日志保留原文。商店与标签页使用固定英文名称，启动按钮统一为 **Open**。

Production uses `https://gearzero.ai`; Legacy production remains selectable at `https://zero.alayalab.ai`. Credentials are isolated by origin and are never copied automatically.
