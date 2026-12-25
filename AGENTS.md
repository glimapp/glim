# Glim 开发原则

- Glim 只面向 Apple Silicon 与 Intel macOS。阅读器以内容为主，编辑限定在现有支持范围。保留现有发布资产。
- 保持 `glim-app → glim-services → glim-core` 单向依赖。Core 保持纯逻辑，后台执行 I/O 并支持取消。阅读大型文件用按需处理和有界资源，文件总大小上限须经用户明确要求。阅读策略集中在 `assets/reader-limits.json`。[架构](docs/architecture.md) · [阅读器模块](docs/reader-modules.md)
- 布局、控件、视觉样式或交互设计的改动须经用户明确批准，功能修复沿用现有设计。复用现有组件、主题和操作入口，保持内容优先、紧凑、可达。[界面与本地迭代约定](docs/local-development.zh-CN.md)
- 代码改动前 fetch 并同步当前分支，保留已有本地改动。按项目必要检查验收，默认提交并推送本任务。代码交付后用已纳入最新 `origin/main` 的干净提交构建并覆盖安装 `/Applications/Glim.app`，记录实际版本和验证结果。检查深度、备份和发布按 [本地开发约定](docs/local-development.zh-CN.md) 执行。
