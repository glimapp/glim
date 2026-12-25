# Glim 本地开发与验收

## 同步与交付

- 每轮代码改动前检查当前分支、工作区、上游，执行 `git fetch` 并安全同步。优先使用主工作区。并行改动确需隔离或用户要求时，使用 `codex/` 分支及独立 worktree，复用适用的构建缓存。遇到分叉或冲突保留已有改动，无法安全同步时说明阻塞。
- 日常 Rust 验证使用原生 `cargo check --workspace --all-targets --locked`，核对格式，构建包含 Swift 的完整 App，核对安装包和启动结果。完整测试、Clippy 和 UI smoke test 按用户要求、项目专门规则或实际故障需要执行。用户要求完整验证时，使用 `cargo fmt --all --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo test --workspace --locked` 和 `cargo build --locked`。
- 必要验证后提交并推送任务范围，核对远端 SHA。并行会话共用本机安装，先整合并推送已验证的改动，安装前再 fetch，把最新 `origin/main` 纳入干净的构建提交。任务分支的本地、远端提交都进入 `origin/main` 后，可清理已合并任务分支和干净的临时 worktree，用户要求保留时除外。保留其他会话的未提交内容，使用普通推送。
- 验证安装包后直接覆盖 `/Applications/Glim.app` 并启动，用户只要求打包时交付包路径。`/Applications` 只留正式安装路径，恢复副本集中在 `~/Library/Application Support/Glim/LocalInstallBackups`，最多保留最近两份。核对实际二进制及设置页构建提交，汇报实测操作路径和未验证的交互。
- 正式发布以用户验收已安装版本为前提。默认递增补丁版本，验证生产包架构、签名、校验和及更新元数据。GitHub Release 发布对应的中英文说明，包括改动、支持限制、验证及安装要求。发布触发的检查按用户要求和项目约定执行。[发布流程](releasing.zh-CN.md)

## 实现与阅读器

- 入口保持简洁，启动及动作归 `app/`，视图归 `views/`。渲染方法避开阻塞文件读写、扫描及命令。保留可取消的后台任务和跨渲染的 GPUI entity。保留 Cargo.lock 和 GPUI Kit 固定版本，按需启用额外 feature。
- 阅读器优先用普通模块，只有独立版本、依赖隔离或重用需要才拆 crate。GPUI 操作由 `views/workspace/reader_actions.rs` 提供，原生操作由 `native/ReaderActions.swift` 提供，工具栏和上下文菜单共享动作。原生菜单走 `ReaderContextMenu` 与 `ReaderMenu`，保留源码编辑菜单和嵌入 Web、媒体交互。
- 普通 UTF-8 文件的编辑覆盖输入、选择、撤销、重做、自动保存、显式保存。图片、预览及不支持编辑的格式保持只读。当前范围不包含 LSP、外部插件加载或未确认的平台扩展。
- 大文件通过流式读取、分段、分页及按需解码处理，活动内存、缓冲区和并行量各自设限。修改有固定文件大小上限的阅读器时，改用有界的按需处理。阅读器资源策略使用 `assets/reader-limits.json`，Rust、Swift 和图表 JavaScript 读同一份生成策略。修改数值后运行 `python3 scripts/generate-reader-limits.py --docs`，格式合法性由解析器负责。模块边界变化更新 [架构说明](architecture.md)。

## 界面检查

- 复用 GPUI、AppKit 控件、字体与主题色。界面层级服务于当前内容和操作，每个状态保留一个明确的主要操作。图标独立表达动作时提供提示和无障碍名称。
- 查找等临时工具随调用出现并可完全隐藏。加载状态放在所属工作区、标签或控件内。瞬时成功反馈原位消失，失败信息可查、可复制或可重试。异步变化避免挤动正文、窗口和弹层。
- 按钮给出可辨认的操作形态，检查悬停、焦点、按下、禁用和选中状态，保留键盘焦点。交付审查内容、尺寸和间距、长文本及窄窗口、明暗主题、键盘与无障碍、图标和各运行状态。实际 UI smoke test 按用户要求进行并说明未验证交互。

文档保留当前行为、架构和待完成事项。发布说明归 GitHub Releases，个人过程日志和本机盘点留在对应工作环境。
