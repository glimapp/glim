# 架构治理

[架构与数据流](architecture.zh-CN.md) · [阅读器模块契约](reader-modules.zh-CN.md) · [工程待办与验收缺口](TODO.zh-CN.md)

本页记录各子系统的权威入口、必须维持的契约。具体实现以源码为准，架构正文保留跨模块数据流，已有阅读器和性能待办继续在工程待办中维护。

## 架构与状态归属

```mermaid
flowchart LR
    Inputs["Finder / CLI / Agent / 用户操作"] --> App["glim-app · 入口与协调"]
    App --> Views["工作区、编辑与阅读器实体"]
    Views --> Services["glim-services · I/O、任务、解析"]
    App --> Services
    App --> Core["glim-core · 数据与纯计算"]
    Services --> Core
    Views --> Bridge["Rust / Swift 预览桥接"]
    Bridge --> Native["AppKit / PDFKit / WebKit / Quick Look"]
    Services --> Storage["文档、SQLite、缓存、OpenSSH"]
    Policies["格式、阅读器资源及动作清单"] --> Generated["构建生成的 Rust / Swift / JS 消费者"]
```

| 子系统 | 运行期所有者 | 数据和对外边界 |
| --- | --- | --- |
| 文件类型和能力 | [文档提供者](../crates/glim-services/src/documents/registry.rs)准备内容，[阅读器装配](../crates/glim-app/src/views/reader/construction.rs)选择视图 | [格式目录](../assets/format-catalog.json)生成扩展名、图标、系统关联和格式文档 |
| 窗口与工作区 | [窗口实体](../crates/glim-app/src/views/workspace_window.rs)持有工作区，[工作区](../crates/glim-app/src/views/workspace/mod.rs)持有根目录、Explorer 和标签 | [工作区会话模型](../crates/glim-core/src/session.rs)与[存储](../crates/glim-services/src/storage/sessions.rs)负责重启恢复 |
| 文档、编辑与保存 | [文档会话](../crates/glim-app/src/app/document_session.rs)持有身份、路径、快照与可选的[编辑会话](../crates/glim-app/src/app/edit_session.rs)，[保存协调器](../crates/glim-app/src/views/workspace/editing.rs)持有保存任务 | [本地文件](../crates/glim-services/src/files.rs)、[分页](../crates/glim-services/src/paged.rs)和 [SFTP 操作](../crates/glim-services/src/remote/operations.rs)定义各自写回协议，[草稿](../crates/glim-services/src/drafts.rs)管理未命名笔记检查点 |
| 阅读与界面 | [阅读器契约](../crates/glim-app/src/views/reader/contract.rs)和各阅读器实体持有视图状态，[原生预览](../native/EmbeddedPreview.swift)持有系统控制器 | [阅读动作](../assets/reader-actions.json)声明跨语言动作标识，能力条件和执行分别由 [GPUI](../crates/glim-app/src/views/workspace/reader_actions.rs)和 [AppKit](../native/ReaderActions.swift)路由。主题由现有 UI 工具包提供 |
| 搜索与远端连接 | [工作区](../crates/glim-app/src/views/workspace/search.rs)持有查询和取消状态，[远端应用状态](../crates/glim-app/src/app/remote.rs)持有连接会话 | [内容搜索](../crates/glim-services/src/content_search.rs)与[远端索引](../crates/glim-services/src/remote/search_index.rs)保留不同匹配协议，搜索根目录统一由[工作区服务](../crates/glim-services/src/workspace.rs)规范化，SSH 认证由 OpenSSH 托管 |
| 读写与资源 | [工作空间任务调度](../crates/glim-services/src/work/scheduler.rs)分配工作通道，[资源服务](../crates/glim-services/src/resources.rs)提供共享池，[纯资源模型](../crates/glim-core/src/resources.rs)管理预留 | [阅读器策略](../assets/reader-limits.json)是跨语言资源规则来源，文件监听和读写留在服务层，原生预览经资源句柄协调 |
| 配置、存储和集成 | [存储](../crates/glim-services/src/storage.rs)拥有应用数据库、表结构和迁移，[偏好](../crates/glim-services/src/preferences.rs)暴露业务访问，[集成](../crates/glim-services/src/integrations.rs)持有外部配置编辑规则 | 用[数据表](../crates/glim-services/src/storage/schema.sql)区分工作区、偏好、草稿和恢复记录。图表与 SSH 索引使用独立、可重建的缓存。外部集成需保留未知字段、注释和备份 |
| 错误、重试与可观测性 | [文档读取](../crates/glim-services/src/documents/mod.rs)分类文件失败，[诊断](../crates/glim-services/src/diagnostics.rs)拥有日志及文件故障状态，[遥测](../crates/glim-services/src/telemetry.rs)拥有事件和发送队列 | 应用把错误映射为本地化反馈。远端连接和后台索引分别保留退避策略。原生失败经桥接返回 |
| 构建、更新与验证 | [Cargo 工作区](../Cargo.toml)、[构建脚本](../crates/glim-app/build.rs)和[构建流程](../scripts/bundle-macos.sh)定义本机产物，[原生 Sparkle 桥接](../native/Updater.swift)与[更新服务](../crates/glim-services/src/updates.rs)拥有更新和恢复入口 | [发布工作流](../.github/workflows/ci.yml)处理两种 macOS 架构和打包。[架构检查](../scripts/check-architecture.py)、阅读器契约测试和原生夹具防守各自边界 |

## 技术方案与保留边界

| 技术 | 使用位置 | 依赖与变更证据 |
| --- | --- | --- |
| Rust、GPUI Kit、Tree-sitter | 窗口、文本编辑、语法查询、纯模型与后台服务 | [Cargo 工作区](../Cargo.toml)固定依赖和本地补丁。升级 GPUI 前核对编辑器、Markdown 任务回写及原生窗口回调实际调用的补丁接口 |
| Swift、AppKit 与 macOS 框架 | PDFKit 阅读、AVKit 音视频、WebKit 网页及打印、Quick Look 原生版式、FinderSync 文件入口 | [原生预览清单](../native/preview-sources.txt)覆盖内嵌库生产源。FinderSync 扩展使用[独立构建脚本](../scripts/macos/bundle-finder.py)。[预览请求](../native/PreviewRequest.swift)验证带类型的载荷 |
| Markdown AST、TextView、HTML 导出 | 原文范围与图表资源提取使用 `markdown`，查看器用 GPUI TextView 渲染，独立导出使用 `pulldown-cmark` | [预览准备](../crates/glim-services/src/markdown_preview.rs)拥有空行表格修复、图表识别及公式类型。[排版](../vendor/gpui-base/src/text/format/markdown.rs)处理源码范围和任务回写，[导出](../crates/glim-services/src/markdown_export.rs)逐事件生成 HTML 并独立处理链接和资源 |
| quick-xml 与 roxmltree | 前者流式处理可分页或超大的 XML 投影，后者用于已读取的电子书目录及 draw.io 结构 | [流式地理数据](../crates/glim-services/src/geo.rs)、[书籍](../crates/glim-services/src/books/mod.rs)、[draw.io](../crates/glim-services/src/drawio.rs)。调整解析器需证明峰值内存及错误恢复 |
| SQLite | 应用状态库、可重建缓存、远端路径索引、用户数据库只读浏览 | 状态库保护恢复与偏好，缓存允许回收，用户数据库依赖私有快照。参见[状态库](../crates/glim-services/src/storage.rs)、[缓存存储](../crates/glim-services/src/storage/cache.rs)和[数据库浏览](../crates/glim-services/src/sqlite/browser.rs) |
| OpenSSH、SFTP、Git | OpenSSH 负责认证、主机信任和配置。SFTP 提供传输及目录操作，Git 命令负责仓库协议 | [连接构造](../crates/glim-services/src/remote.rs)区分交互与批处理，[SFTP](../crates/glim-services/src/remote/sftp.rs)拥有协议、取消及子进程 |
| JSON、JSONC、TOML | 版本化桥接、SQLite 记录和外部应用配置 | [集成编辑器](../crates/glim-services/src/integrations.rs)必须保留未知字段和可保留的注释，协议和持久化数据由各自类型验证 |
| 离线图表、日志与遥测 | 内嵌图表资源通过 WebKit 辅助进程运行。日志保存在本地，遥测通过队列使用 Aptabase | [图表资源](../assets/markdown/README.md)、[本地日志](../crates/glim-services/src/diagnostics.rs)和[遥测政策](telemetry.zh-CN.md)各自声明输入与输出 |
| 原生 Cargo、Swift、Python 与 Sparkle | Rust 工作区及生成脚本编译，Swift 提供静态库，签名与 Sparkle 由 macOS 打包流程处理 | [构建与发布](releasing.zh-CN.md)及[更新实现](auto-update-design.zh-CN.md)约束版本映射、签名和双架构产物 |

## 公理设计分析

先分析文档工作区的一轮完整使用。按独立公理，以用户可观察的功能为 FR，以当前能改变该功能的实现决策为 DP。同一编号是主要对应关系。`X` 表示源码证实该 DP 直接约束行功能的结果或可用性，`·` 表示在这组需求及入口下未纳入直接影响。该矩阵基于调用路径的定性判断。macOS 双架构、数据兼容和文件大小策略是约束。SSH 连接、设置与集成、更新和诊断仍有各自的功能需求，下面的矩阵只包含文档工作流。

| 行 | 功能需求 FR | 列 | 设计参数 DP |
| --- | --- | --- | --- |
| FR1 | 打开、切换、关闭和跨窗口移动文档，保护未保存内容 | DP1 | 工作区拥有标签、活动选择和移动编排 |
| FR2 | 在恰当的阅读器查看文档并切换原文与预览 | DP2 | 阅读器装配、视图生命周期和显示模式 |
| FR3 | 编辑 UTF-8 文本、撤销、保存并处理写回冲突 | DP3 | 编辑会话、保存协调及写回版本契约 |
| FR4 | 查找文件和内容，并定位到命中处 | DP4 | 工作区搜索、文档查找及结果导航 |
| FR5 | 重启后恢复本地工作区、标签和阅读模式 | DP5 | 工作区会话快照、串行写入和恢复调度 |
| FR6 | 将当前 Markdown 导出为 HTML 或 PDF | DP6 | Markdown 导出服务及资源封装 |

| FR ∖ DP | DP1 | DP2 | DP3 | DP4 | DP5 | DP6 |
| --- | :-: | :-: | :-: | :-: | :-: | :-: |
| FR1 | X | X | X | · | X | · |
| FR2 | X | X | X | · | · | · |
| FR3 | X | X | X | · | · | · |
| FR4 | X | X | X | X | · | · |
| FR5 | X | X | X | · | X | · |
| FR6 | X | X | X | · | · | X |

- `FR1 × DP2` 来自标签移动前的阅读器能力检查。`FR1 × DP3` 来自写入进行中的移动阻塞和关闭时的未保存保护。会话恢复期间也会阻止移动，因此 `FR1 × DP5` 非零。[标签生命周期](../crates/glim-app/src/views/workspace/tabs.rs) · [恢复会话](../crates/glim-app/src/views/workspace/session.rs)
- `FR2 × DP1` 来自活动页对阅读器的激活与隐藏。`FR2 × DP3` 来自脏分页打开预览前的保存门槛。`FR3 × DP1` 来自工作区选择的活动编辑器和各工作区保存队列。`FR3 × DP2` 源于分页视图是否构造可编辑原文。[工作区呈现](../crates/glim-app/src/views/workspace/render.rs) · [预览切换](../crates/glim-app/src/views/reader/text.rs) · [保存协调](../crates/glim-app/src/views/workspace/editing.rs) · [分页阅读器](../crates/glim-app/src/views/reader/paged.rs)
- 查找结果通过工作区打开目标，依阅读器类型切换到原文或文档内查找，并在编辑器或分页视图中定位。会话快照从工作区与阅读器读取活动项和显示模式。首次保存会将草稿转换为可恢复的文件标签。GUI 导出受活动标签、预览能力与当前编辑文本共同控制，CLI 从文档路径取得输入。[搜索跳转](../crates/glim-app/src/views/workspace/search.rs) · [会话快照](../crates/glim-app/src/views/workspace/session.rs) · [首次保存](../crates/glim-app/src/views/reader/editing.rs) · [导出动作](../crates/glim-app/src/views/workspace/reader_actions.rs)

矩阵存在上三角项。`FR1 × DP3` 与 `FR3 × DP1` 双向非零。只要保留 FR 与主 DP 的匹配，交换编号也无法把这个子块排成下三角。现阶段仍是耦合设计。独立公理的改进方向是让文档会话公开保存与迁移所需的窄契约，工作区继续编排用户操作，阅读器继续拥有显示资源。关闭前的脏状态保护属于真实需求，矩阵应持续保留这项影响。信息公理需要各需求的验收区间和完成概率，目前缺少实机及压力数据，暂不计算信息量。

重构后的复核仍保留上述非零项。工作区集中管理编辑器观察状态，三个导出动作共用原文快照。标签转移仍受保存状态限制，导出仍由活动标签与预览能力决定，并读取当前编辑文本。

Markdown 图表子问题已完成一次迁移。预览和导出共享图表与公式识别，以及表格修复使用的 AST 预处理。预览的原文选择与回写由 TextView 管理，导出的事件和资源由独立流水线管理。共享样例验证了两条链产生的图表数据及导出事件，尚缺实际预览像素与 PDF 输出的对照。可以沿这一边界继续减少重复规则，无需据此推断完整 Markdown 流程已经解耦。

## 架构决策

- **搜索根目录属于工作区服务。** 本地文件名、内容搜索及 SSH 对应入口均按路径组件排序、去重和移除被父目录覆盖的子根。路径归一不需要接触磁盘或远端。缓存键的旧字节契约由固定摘要的测试覆盖。
- **多种写回协议保留各自契约。** 普通文件依赖已保存文本，分页保存依赖文件身份及原区间，SSH 写回依赖远端基线与 SFTP 原子重命名。治理收敛到共同语义时，仍须保留各自的冲突处理与恢复路径。
- **先执行已有边界检查。** 在 main 推送与 PR 上执行仓库已有的架构和本地化检查，复用同一命令，并保留为实际装配过程设置的功能验证。
- **原生预览请求保留两端的类型检查。** Rust 构造并编码，Swift 解码并拒绝非法输入。两端以同一个 [协议样例](../native/tests/fixtures/preview-requests.json) 为兼容基线。
- **Markdown 共用图表语义，保留两条解析链。** 预览依赖 AST 源码位置，导出依赖 HTML 事件及资源处理。图表别名、公式类型和独立的 `\[ … \]` 段落由服务统一识别。两条链对 `$$` 块的边缘换行有不同的解析结果，契约测试保留各自产出的公式原文。

## 进度与优化任务池

未完成的工程与验收统一维护在[工程待办](TODO.zh-CN.md)。历史迁移记录可从本页的 Git 历史查阅。
