## 约定

- 修改代码后不要自动部署或重启生产实例（`127.0.0.1:3000`）；完成修改并验证后告知用户自行部署即可（用户运行 `bash deploy.sh`）。

## 变更记录

### 2026-12-19 子代理 aborted 时写入取消原因
- 需求：`role_runs` 状态为 `aborted` 时 `error` 不再为 NULL，便于事后从数据库区分「AI/主代理主动 abort」与「父运行被取消」。
- 实现：
  - `src/core/role.rs`：`ActiveMap` 值由元组改为 `ActiveRole { steers, cancel, reason }`（`#[derive(Clone)]`，`reason: Arc<Mutex<Option<String>>>`，首个原因优先）；新增常量 `ABORT_REASON_MAIN_AGENT="aborted by main agent"`、`ABORT_REASON_PARENT="canceled by parent run"`、`ABORT_REASON_BEFORE_START="canceled before start"`（兜底）；新增 `cancel_active_roles(active, ids, reason)` 统一「先记原因再 `token.cancel()`」；`abort()` 记 `ABORT_REASON_MAIN_AGENT`，`cancel_all()` 与 `spawn_inner` 的 parent_cancel 预取消分支记 `ABORT_REASON_PARENT`；`task_fut` 中 Canceled 分支在 `out.error` 为空时读取原因（缺失时兜底 `ABORT_REASON_PARENT`），queued 取消分支读取原因（缺失时兜底 `canceled before start`）。
  - `src/http/mod.rs`：`cancel_run()` 先 `cancel_roles()` 再取消主 token（子 token 派生自主 token，先取消会让子运行在写入原因前落终态）；`cancel_roles()` 改用 `cancel_active_roles(.., ABORT_REASON_PARENT)`。覆盖 WS `abort`、删除会话（`delete_session`/`cancel_roles_and_wait`）、定时任务取消。
  - `src/core/run.rs`：非 `Done` 收尾时先 `roles.cancel_all()` 记原因并取消子 token，再 `opts.cancel.cancel()`。
  - 未改 `store.update_role_run` 与 `recover_interrupted_roles`（重启恢复仍写 `interrupted by restart`）。
- 测试：`core::role` 新增/更新断言：显式 abort 的 detached 子运行 `error == "aborted by main agent"`；父 token 取消（wait 与 detached）`error == "canceled by parent run"`；`cancel_active_roles` 记录首个原因；`pre_start_cancel_records_parent_reason`（预取消写 `canceled by parent run`）。
- 验证：`TMPDIR=/home/cc/ema/target/tmp cargo test --all-targets` 288 passed；`cargo build --release` 成功。隔离实例（`target/tmp/verify_role_abort`，端口 3197，mock LLM 3198）WS 端到端 13 项行为断言通过：agent 工具 abort → `aborted by main agent`；父 Done 后 detached 子运行仍 running，WS abort 后 → `canceled by parent run`；父运行流错误后子 → `canceled by parent run`；父运行被 WS abort 时等待中的子 → `canceled by parent run`；父 Done 后 detached 子正常 `settled` 且 error 为 NULL；`GET /api/roles?session_id=` 与 `/api/roles/{id}` 返回 `error` 字段。验证实例与目录已清理。
- 历史数据：修复前已产生的 5 条 `aborted` 且 `error` 为 NULL 的记录不会自动回填（无法可靠区分来源），如需回填另行确认。
- 生产实例 `127.0.0.1:3000` 未由本 agent 重启或部署，需用户运行 `bash deploy.sh` 后生效。

### 2026-12-19 子代理面板：inspector 区块排序 + 对话展示与主 chat 一致 + 信息区高度约束
- 需求：1）inspector 的「子代理」区块移到「当前运行」上方（`#inspector/div[4]`）；2）子代理 aside 对话展示与主 chat 一致，能看清工具执行过程；3）修复长任务文本把 `.rw-info` 撑高、挤压对话滚动区的缺陷。
- 实现：
  - `web/assets/chat.js`：`renderInspector` 中「子代理」整体移到「当前运行」之前；共享渲染改造 `messageHtml(ctx.noEdit)`、`assistantBodyHtml(ctx.owner)`、`toolCardHtml(t,live,keyPrefix,owner)`、`toggleToolCard(owner,t)`、`streamHtml({items,running,owner,keyPrefix})`；`createRoleView` 增 `hasMore/loadingOlder/olderFailedAt/follow/scrollBuilt/msgDirty/expandedTools/collapsedTools`；role aside 支持 `messages?limit=51` 尾 50 条 + 上滚懒加载更早（`maybeLoadOlderChild/loadOlderChild/onRoleScroll`）、`toggleToolCard`、回到底部；`renderRoleMain` 按 `run_id:tab:view` 复用骨架，仅 `msgDirty` 时重建消息、否则只更新流槽；`childConversationHtml` 复用 `messageHtml` + 更早哨兵 + `streamHtml`；`.rw-info-task` 增加 `title` 属性显示完整任务。
  - `web/assets/app.css`：新增 `.rw-scroll-area`；`.rw-scroll` 增 `overflow-x:hidden`；`.rw-conv` gap 18（移动 15）；`.rw-scroll-bottom` bottom 16（移动 12）；`.rw-info` 增 `max-height:42%; overflow:hidden`；`.rw-info-task` 2 行截断（`-webkit-line-clamp:2`），保证 `.rw-scroll-area` 在桌面/移动端都有足够高度。
- 验证：`node --check web/assets/chat.js` 通过；`TMPDIR=/home/cc/ema/target/tmp cargo build --release` 退出 0；隔离实例（`target/tmp/verify_role_conv`，端口 3191，只读导入 `target/release/ema.db` 富数据）Playwright：inspector 顺序 `会话概览/上下文占用/用量统计/子代理/当前运行/会话 ID/操作`；富样例 `792e4ce8ba030895d570726dd0368fdc` role 面板 25 msg / 24 tool / 15 thinking，工具卡展开 false→true，上滚加载更早 25→83 条，回到底部距离 0，报告 tab 正常，无 page/console/4xx-5xx；几何 1280×900 info 179 / scroll 657（ch=sh 容器高度，原 53），1280×650 scroll 407，1024×768 scroll 525，390×844 info 169 / scroll 318，各视口 `scrollWidth<=clientWidth`、`rwOver=false`。验证实例已停止，`target/tmp/verify_role_conv` 已删除；3000/3100/3101 未误动。
- 生产实例 `127.0.0.1:3000` 未由本 agent 重启或部署（前端 include_bytes! 内嵌于二进制），需用户运行 `bash deploy.sh` 后生效。

### 2026-12-19 子代理（role）面板视觉重塑为「指挥日志」+ 移动端侧栏阴影修正
- 需求：按 frontend-design 方向重塑子代理面板：深松绿顶栏色带（唯一记忆点）、白/纸面/细线、时间轴式运行记录侧栏、无 `·` 拼接、无箭头图标、无全大写 eyebrow。
- 实现：
  - `web/assets/app.css`：`.role-window` 新增局部令牌 `--rw-band/--rw-band-line/--rw-paper/--rw-sheet/--rw-rail/--rw-mute/--rw-signal` 与作用域内 `--ink-3: #62736b`（全局 `--ink-3` 未改）；面板宽 `min(980px,100vw)`、两栏 `264px minmax(0,1fr)`；`.rw-head` 深松绿顶栏 + 琥珀图标；`.rw-side` 纸面底 + 时间轴（`.rw-item::before` 节点按状态着色、`.rw-item::after` 连接段、last-child 隐藏、selected 放大节点）；`.rw-info` 白底信息块、`.rw-info-meta` 逐项 `<span>` 用圆点分隔符；`.rw-tabs` 下划线式页签；`.rw-report` 白卡片 + 松绿左边框（`.is-error` 红）；`.rw-empty` 空态；`@media (max-width:720px)` 上下堆叠（`38% / minmax(0,1fr)`）并重排时间轴偏移（side padding-left 28、`::before -16/-17`、`::after -12`）。
  - 移动端全局修正：`@media (max-width:900px)` 下 `.sidebar` 的 `box-shadow` 由常驻改为仅在 `.app-shell.is-sidebar-open .sidebar` 生效，消除关闭态阴影渗入视口左侧的灰色渐变带（普通聊天页同样受益，不影响打开态）。
  - `web/assets/chat.js`：`renderRoleMain` 的 meta 改为 `metaParts` 数组 + 逐项 `<span>`（分隔圆点由 CSS 生成）；其余为前次已写入的 role 面板逻辑，无净改动。
  - `AGENTS.md`：补记本条。
- 验证：`node --check web/assets/{chat,app,pages,core}.js` 通过；`TMPDIR=/home/cc/ema/target/tmp cargo build --release` 退出 0；隔离实例（`target/tmp/verify_role_design`，端口 3188，mock LLM 3101）`role_verify.py` 26/26 PASS（无 console/page error、无 4xx/5xx）；对比度审计 `role_audit.py` / `role_audit2.py` 全状态 LOW 为 0（`#62736b` on `#f3f6f2` 4.61、on `#fff` 5.02）；溢出审计 `overflow/clipped` 全空，桌面 item h=82、side 263/263、main 716/716，移动 390/390；几何 probe 与预期一致（桌面 980×900/head64/side264/main716/info140/scroll696；移动 head59/side298/info135/scroll352）；时间轴混排（82/100/82/82）连接段连续、last-child 隐藏；截图见 `target/tmp/role_shots/`。
- 生产实例 `127.0.0.1:3000` 未由本 agent 重启或部署（前端 include_bytes! 内嵌于二进制），需用户运行 `bash deploy.sh` 后生效。

### 2026-12-19 子代理（role）面板前端样式补全
- 需求：`web/assets/chat.js` 的子代理面板逻辑已写入，但 `web/assets/app.css` 缺少所有 role 面板相关 class 样式，面板以裸 HTML 呈现。
- 实现（`web/assets/app.css`，未改 JS/后端）：
  - 扩充既有 `.role-card`（`min-width:0`、`.is-clickable` 悬停）、`.role-head`（图标主色、`min-width:0`）、`.role-status`（`inline-flex` + 状态色：`is-queued` 灰 / `is-running` 琥珀 + 琥珀 spinner / `is-settled` 绿 / `is-failed` 红 / `is-aborted` 灰），新增 `.role-open`（「查看」链接，卡片 hover 时提亮）。
  - 顶栏按钮：`.role-tb-btn` 相对定位、`.role-tb-count` 右上角圆点徽标（松绿底白字、外圈描边）。
  - Inspector：`.role-insp-card` 紧凑内边距、`.role-insp-row` 可点行（hover 底色）、`.role-insp-ico`（松绿浅底图标块）、`.role-insp-main/role/task`（单行省略）。
  - 面板骨架：`.role-overlay`（`z-index:80`）、`.role-window`（宽 `min(960px,100vw)`）、`.rw-head` / `.rw-head-title` / `.rw-head-count`、`.rw-body`（`250px minmax(0,1fr)` 两栏网格）。
  - 侧栏：`.rw-side`（浅底滚动）、`.rw-side-label`、`.rw-side-empty`、`.rw-item` / `.is-selected`（松绿浅底 + 边框）、`.rw-item-top/role/task/meta`（任务 2 行截断）。
  - 主区：`.rw-main`（canvas 底）、`.rw-info`（白底信息块 + `.rw-info-ico/role/task/meta`）、`.rw-tabs` / `.rw-tab` / `.is-active`（松绿浅底）、`.rw-scroll`（独立滚动，`padding:16px`）、`.rw-conv`（居中 `max-width:760px`）、`.rw-live` 缩进、`.rw-waiting`、`.rw-report`（白底卡片，`.is-error` 红底）、`.rw-empty` / `.rw-empty-ico`。
  - 响应式（`@media (max-width:720px)`）：`.rw-body` 改为上下两行（`38% / 1fr`），侧栏去右边框加下边框，信息区与滚动区收窄内边距，`.rw-live` 去缩进。
- 验证：`node --check web/assets/{chat,app,pages,core}.js` 通过；CSS 花括号配平 943/943；`TMPDIR=/home/cc/ema/target/tmp cargo build --release` 成功；隔离实例（`target/tmp/verify_role_panel`，端口 3188，mock LLM 3101）Playwright 21/21 通过：角色卡可点击/状态色（运行中琥珀、已完成绿）/查看链接、顶栏徽标、inspector 行、面板抽屉布局（宽 960、两栏 250px+主区）、信息块与 tab 高亮、侧栏选中项、运行中 live 指示、报告/对话 tab、多子代理列表与计数、点击切换与 `?role=` 深链、Esc/遮罩/关闭按钮与 hash 清理、空态、390px 移动端上下堆叠无横向溢出、无 JS/控制台错误与 4xx-5xx。验证实例与临时目录已清理。
- 生产实例 `127.0.0.1:3000`（PID 2643067）未由本 agent 重启或部署（前端内嵌于二进制），需用户运行 `bash deploy.sh` 后生效。

### 2026-12-19 输出截断（length）重试改为 max_tokens 逐次翻倍至 8x，3 次仍截断则退出
- 需求：会话 `b8ee5cbc...` 在上下文接近窗口（prompt 112091 / window 128000）时，模型把 `max_tokens` 全花在推理上反复 `finish_reason=length`；原逻辑 `boosted.min(remaining.max(base))` 把 2x/4x 都压回 remaining=15909，且 `.min(2)` 上限只有 4x，重试 3 次后 `RunEndReason::Error` 退出。要求改为每次截断 max_tokens×2，退避 3 次，仍截断则退出循环。
- 实现（`src/core/run.rs`）：
  - `max_tokens_boost.min(2)` → `.min(MAX_LENGTH_CONTINUATIONS)`，boost 1/2/3 分别对应 2x/4x/8x。
  - 去掉按 `remaining = context_window - last_prompt_tokens` 的压缩，改为 `boosted.min(context_window.max(base_max_tokens))`（只受上下文窗口上限约束且不低于 base）；注释说明原因。
  - 删除不再使用的 `last_prompt_tokens = 0` 赋值；`length_retries >= MAX_LENGTH_CONTINUATIONS` 仍以 `RunEndReason::Error`（"model output hit the max token limit 3 times in a row"）退出，非 length 响应时 `length_retries` 归零的语义不变。
  - 新增 wiremock 测试：`length_continuations_double_max_tokens_up_to_error`（4 次请求 max_tokens 8192/16384/32768/65536 后 Error）、`length_continuation_doubles_then_completes`（8192→16384 后 Done）。
- 验证：`cargo test --all-targets` 275 passed；`cargo build --release` 成功；`rustfmt --check src/core/run.rs` 通过；`cargo check --all-targets` 无 warning。
- 生产实例 `127.0.0.1:3000` 未由本 agent 重启或部署，需用户运行 `bash deploy.sh` 后生效。

### 2026-12-18 会话筛选新增「运行中」分类
- 需求：会话分类筛选（侧栏 `#side-filter` 与工作区会话页签）在「全部 / 置顶 / 已归档」之外新增「运行中」，只显示运行中且未归档的会话；仅改前端，无后端改动。
- 实现：
  - `web/assets/app.js`：`shellHtml` 的 `#side-filter` 在「已归档」后追加 `<option value="running">运行中</option>`；`renderSidebarSessions()` 抽出 `isSessRunning(s) = app.running.has(s.id) || E.app.isRunning(s.id)`，`filter === 'running'` 时保留 `!s.archived && isSessRunning(s)`，其它分支不变；空态文案 `还没有运行中的会话。`。
  - `web/assets/pages.js`（`mountWorkspace`）：会话筛选 seg-control 在「已归档」后追加 `data-filter="running"` 的「运行中」按钮；`filtered()` 在 `filter === 'running'` 时排除 `s.archived || !isRunning(s.id)`，其余分支不变；空态（query 为空）标题 `没有运行中的会话`；`mountWorkspace` 内用 `E.ws.onMessage(...)` 监听 `session_status` / `session_statuses`，仅当 `tab === 'sessions'`、`filter === 'running'` 且未 disposed 时重新渲染 `.ws-pane` 并调用 `updateTabUI()`，cleanup 中取消订阅（其它筛选下不重绘，避免打断搜索框输入）。
  - 未改 CSS 与后端。
- 验证：`node --check web/assets/app.js`、`web/assets/pages.js` 通过；`TMPDIR=/home/cc/ema/target/tmp cargo build --release` 成功；隔离实例（`target/tmp/verify_running_filter`，端口 3195，mock LLM 3196，新 release 二进制）Playwright 30/30 通过：侧栏下拉 4 项顺序为 全部/置顶/已归档/运行中；侧栏「运行中」只显示运行中且未归档会话（排除空闲/置顶/已归档/已归档但运行中），运行结束无需刷新即消失并显示空态「还没有运行中的会话。」；工作区会话页签有「运行中」按钮，筛选结果与空态「没有运行中的会话」正确，tab note 计数更新；工作区在「运行中」筛选下由 WS `session_status` 驱动自动出现/消失运行中会话（无需刷新），其它筛选下不重绘（搜索框 DOM 与输入保留）；全部/置顶/已归档分支行为不变；无 JS 错误、console error、4xx-5xx。验证实例、mock 与临时目录已停止并清理，根目录 `pid` 文件已恢复为生产 PID。
- 生产实例 `127.0.0.1:3000` 未由本 agent 重启或部署（前端资源内嵌于二进制），需用户运行 `bash deploy.sh` 后生效。

### 2026-12-18 AI 审批改为两态 + 人工审批 30 秒超时 + 开场提示词去除手动审批
- 需求：AI 审批模型裁决只保留 allow/deny，取消模型「交回用户」裁决；AI 拒绝时主代理可人工审批则回退人工确认，子代理/无人工/headless 直接拒绝；用户人工审批新增 30 秒超时（超时按拒绝处理，等待期间继续暂停墙钟预算）；审批提示词严格限定拒绝边界；开场提示词删除「用户要求手动审批/交回用户」表述；前端与 README 同步。
- 实现：
  - `src/model/config.rs`：`DEFAULT_AI_APPROVAL_PROMPT` 改为两态（默认 allow，仅明确危险/恶意/不可逆才 deny，输出 `{"decision":"allow"|"deny","reason":"<=15字"}`，不含 ask）；原三态默认保留为 `PREVIOUS_V66_DEFAULT_AI_APPROVAL_PROMPT`；`PolicyConfig` 文档同步。
  - `src/model/prompt.rs`：`DEFAULT_OPENING` 安全段改为「工具调用走 AI 审批，被拒不得换方式绕过。」（删除手动审批句）；原文本保留为 `PREVIOUS_V68_DEFAULT_OPENING`。
  - `src/core/ai_approval.rs`：`AiVerdict` 仅 `Allow/Deny(String)`，`parse_verdict` 只接受 allow/deny（ask 返回 None）；新增 `ReviewOutcome { Allow, Deny(String), Fallback(String), Timeout(String) }`；`review`/`review_with_timeout`/`record_and_parse` 返回 `ReviewOutcome`（超时 `Timeout(timeout_reason())`；解析失败/取消/服务不可用 `Fallback(fallback_reason(.., allow_human))`）；`prompt()` 删除 `allow_human` 参数与无人工后缀；测试改为两态断言。
  - `src/core/tool_exec.rs`：`ask_ai` 按 `ReviewOutcome` 分支：Allow 放行；Timeout 直接拒绝（即使主代理）；Deny 在 `allow_human` 时发 `PolicyDecision{decision:Ask, rule:"ai_approval:deny", reason:"AI 审批拒绝：…；已转人工审批…"}` 并进入 `ask_human`，无人工直接拒绝；Fallback 有人工发 `rule:"ai_approval:fallback"` 转人工、无人工直接拒绝。新增 `HUMAN_APPROVAL_TIMEOUT=30s`、`ask_human_with_timeout`（cancel / approve / sleep 三路 select，超时记 `human:deny` provenance、发 `decision:deny rule:human:deny` 事件，reason 固定「等待用户审批超时，本次调用已拒绝」）；新增 mock Approver 测试覆盖 AI 拒绝转人工允许、无人工直接拒绝、人工超时拒绝。
  - `src/core/run.rs`：`human_waiting` 注释更新（人工等待最多 30 秒，期间暂停墙钟预算）。
  - `src/store/migrate.rs`：`LATEST_VERSION` 70 → 71；新增 `migrate_two_state_approval_and_opening`（`current<71`）：把仍等于 `PREVIOUS_V66_DEFAULT_AI_APPROVAL_PROMPT` 的 `policy.approval_prompt` 行更新为两态默认（所有 scope），把仍等于 `PREVIOUS_V68_DEFAULT_OPENING` 的 `prompt_segments` 行更新为新开场（保留用户编辑行）；`<66` 迁移目标改为 `PREVIOUS_V66_DEFAULT_AI_APPROVAL_PROMPT`；新增 v70 升级测试。
  - `src/policy/mod.rs`、`src/prompt/assemble.rs`：文档与断言同步。
  - `web/assets/pages.js`：工作区 AI 审批模式说明、子代理说明、设置页 AI 审批面板说明更新（只允许/拒绝；拒绝时主代理转交用户确认，30 秒超时按拒绝；子代理直接拒绝）。
  - `web/assets/chat.js`：`policyText` 区分 `ai_approval:deny`+ask「AI 拒绝，等待你确认」、`ai_approval:fallback`+ask「AI 审批降级，等待你确认」、`ai_approval:allow`「审批模型已放行」；`respondApproval` 在 ack `applied===false` 时提示「审批已超时或失效」并清 pending、置 fail。
  - `README.md`：`ai_approval` 模式说明同步。
- 验证：`node --check web/assets/chat.js`、`pages.js` 通过；`TMPDIR=/home/cc/ema/target/tmp cargo test --all-targets` 273 passed；`cargo build --release` 成功；隔离实例（`target/tmp/verify_two_state`，端口 3194 迁移 + 3193/3192 端到端 Playwright 42/42）：v65 库升级到 71 后全局只剩新「开场」（不含手动审批/交回用户/ask）、默认审批提示词为两态；AI 拒绝→审批条显示「AI 审批拒绝：…；已转人工审批」与「AI 拒绝，等待你确认」，拒绝则 human:deny 且工具未执行，允许则 human:allow 且工具执行成功；子代理 AI 拒绝直接失败无审批条；无 JS/控制台错误与 4xx-5xx；验证实例与目录已清理。
- 已知点：交互式 AI 拒绝转人工时不会持久化 `ai_approval:deny` provenance 行（只记初始 ask 与最终 human:*）；刷新后工具卡显示初始 ask 文案，实时流显示正确文案。迟到批准在 `approve()` 中仍返回 applied=true（前端特性与超时不可区分）。生产实例 `127.0.0.1:3000` 未重启，需用户运行 `bash deploy.sh`。

### 2026-12-18 压缩摘要遇 length 截断自动去掉 max_tokens 重试一次
- 需求：会话 `26cf8568...` 因推理模型压缩请求 `max_tokens=8192` 全部耗在 `reasoning_content`、正文为空（`finish_reason=length`），摘要不可用导致 `RunEndReason::Overflow` 终止；采用方案 B：仅在压缩摘要调用遇到 `finish_reason=length` 且正文不可用时，不传 `max_tokens` 重试一次，主对话/审批/子代理行为不变。
- 实现：
  - `src/llm/openai.rs`：`ChatParams.max_tokens` 由 `u32` 改为 `Option<u32>`，`None` 时请求体省略 `max_tokens`；`request_body` 仅在 `Some` 时写入；测试补 `max_tokens` 存在与缺失断言。
  - `src/core/compact_summarize.rs`：抽出 `SummaryCtx::request(messages, max_tokens)` 与 `usable_summary()`；`summarize` 先按 `Some(cfg.model.max_output_tokens_for(model).max(1))` 请求，若不可用且 `finish_reason == Some("length")` 则用 `None` 重试一次并记录 `retrying without max_tokens` 警告，仍不可用则返回 `None`（与原先一致跳过压缩）；非 `length` 不重试。`CallLog.messages` 改用传入切片。新增/更新测试：`unusable_model_summary_is_skipped`（2 次请求、第一次含 `max_tokens:8192`、第二次缺失）、`length_truncation_retries_without_max_tokens_and_succeeds`（wiremock `body_partial_json` + `with_priority` 先 length 后成功）、`unusable_summary_without_length_is_not_retried`（仅 1 次请求）。
  - `src/core/run.rs`、`src/core/ai_approval.rs`：`ChatParams.max_tokens` 构造改为 `Some(...)`；审批测试改为 `Option` 断言（`unwrap()` / `Some(4096)`）。
- 验证：`TMPDIR=/home/cc/ema/target/tmp cargo test --lib compact_summarize` 4 passed；`cargo test --all-targets` 263 passed；`cargo build --release` 成功；`rustfmt --check` 对 `compact_summarize.rs`/`openai.rs` 通过（`ai_approval.rs`/`run.rs` 的 fmt 差异为此前已存在、非本次改动引入）。隔离实例（`target/tmp/verify_compact_retry`，端口 3195，mock LLM 3196，`context.window=1500`/`compact_at=0.5`）验证：mock 对带 `max_tokens` 的压缩请求返回空正文 + `finish_reason=length`，日志出现 `compaction summary hit the output limit; retrying without max_tokens max_tokens=8192`，重试请求体无 `max_tokens`，mock 返回摘要后收到 `compaction` 事件且运行 `run_end reason=done`，请求序列为 `max_tokens=8192` → 无 `max_tokens`；验证实例与目录已清理。
- 风险：不传 `max_tokens` 依赖上游（生产 `127.0.0.1:3002`）默认输出上限；若上游默认仍为 8192，问题可能复现。生产实例 `127.0.0.1:3000` 未由本 agent 重启或部署，需用户运行 `bash deploy.sh` 后生效。

### 2026-12-18 工具输出为完整图片 data URL 时直接渲染图片
- 需求：对话界面的工具调用输出区域，当 AI 通过工具输出获得完整图片 data URL 时直接渲染图片，不显示 base64 文本；实时流与刷新后的历史记录都生效。
- 实现：
  - `src/core/convert.rs`：`MAX_IMAGE_DATA_URL_BYTES`（8 MiB）从 `tool_exec.rs` 移入；`parse_image_data_url` 先 trim 首尾空白（兼容 bash 输出尾部换行），校验 `image/` mime 非空且字符合法、payload 为非空纯 base64 字符（`A-Za-z0-9+/=`，不允许多行），占位符如 `[image data: ...]` 返回 `None`；新增 `is_keepable_image_data_url`（完整 image data URL 且 trim 后 ≤8 MiB）。
  - `src/core/tool_exec.rs`：`record()` 改用 `is_keepable_image_data_url` 判断保留原样（修正注释中不存在的 `read` 工具）；`execute_call_result()` 发送 `EmaEvent::ToolEnd` 时，对可保留的完整 image data URL 使用完整输出而非 `truncate_tool_output` 的 64 KiB 截断，保证实时卡片与历史记录一致；普通输出仍按原逻辑截断。
  - `web/assets/chat.js`：新增 `parseImageDataUrl(text)`（trim 后要求整个输出是单个 `data:image/...;base64,...`，校验 mime 与 base64 字符，多行/前后文本/非图片 mime/占位符均返回 `null`）；`toolCardHtml()` 在截断前识别图片并渲染 `<div class="tool-image-wrap"><img class="tool-image" ...></div>`，不再输出 base64 文本，非图片输出保持原 `<pre class="tool-pre is-output">`；state 新增 `collapsedTools`，图片输出卡片默认展开（点击卡片头仍可折叠/展开），普通文本卡片保持默认折叠。
  - `web/assets/app.css`：新增 `.tool-image-wrap`（居中、浅底、边框、圆角、max-height 360px 可滚动）与 `.tool-image`（max-width 100%、max-height 340px、object-fit contain）。
  - `src/core/convert.rs` 测试：`data_urls_roundtrip` 改为真实 data URL，并覆盖首尾空白、占位符、非法 base64、多行 payload、`is_keepable_image_data_url`。
- 验证：
  - `node --check web/assets/*.js` 通过；`TMPDIR=/home/cc/ema/target/tmp cargo test --all-targets` 261 passed；`cargo build --release` 成功。
  - 隔离实例（`target/tmp/verify_tool_image`，端口 3195，mock LLM 3196，AI 审批 mock 返回 allow）Playwright 22 项全过：小图（带尾部换行）实时自动展开渲染 `<img>` 且无 base64 文本、可折叠/再展开；约 410KB base64（>64KiB）大图实时与刷新后均完整解码（320×320、srcLen 410642），数据库 `tool_result.output` 完整保留；约 2.5MB base64 图（800×800、srcLen 2564706）实时与历史均完整解码；非法 base64、`data:text/plain`、占位符、含 data URL 的混合文本均回退为文本；无尾部换行的 data URL 正常渲染；无 JS 错误/控制台错误/4xx-5xx。验证实例与目录已清理。
- 生产实例 `127.0.0.1:3000`（PID 2573552）未由本 agent 重启或部署，需用户运行 `bash deploy.sh` 后生效。

### 2026-12-18 全局内置提示词合并为单一「开场」片段
- 需求：删除全局内置 `definition` 与 `builtin_tools` 两个片段，新增标题 `开场`、标签 `definition`、内容为「EMA 指挥型主 Agent」全文（1173 字符 / 2493 字节）的单一内置片段；新建库与旧库升级后都只保留这一个内置全局片段，项目级内置副本删除，`builtin=0` 自定义行保留。
- 实现：
  - `src/model/prompt.rs`：删除 `DEFAULT_DEFINITION`、`DEFAULT_BUILTIN_TOOLS`、`LOCKED_TITLES`、`is_locked_title`；新增 `DEFAULT_OPENING`；各历史默认文本改名为 `PREVIOUS_V62_DEFAULT_DEFINITION`、`PREVIOUS_V61_DEFAULT_DEFINITION`、`PREVIOUS_DEFAULT_DEFINITION`、`LEGACY_DEFAULT_DEFINITION`、`PREVIOUS_V65_DEFAULT_BUILTIN_TOOLS`、`PREVIOUS_DEFAULT_BUILTIN_TOOLS`、`PREVIOUS_V64_DEFAULT_BUILTIN_TOOLS`、`LEGACY_DEFAULT_BUILTIN_TOOLS` 供迁移匹配。
  - `src/store/prompt_repo.rs`：`DEFAULT_SEGMENTS = [(10, "开场", "definition", DEFAULT_OPENING)]`；移除 `locked` 字段、锁定标题校验与重排时的 20/50 槽位预留；`tools`/`cwd` 可作为普通自定义标题。
  - `src/prompt/assemble.rs`：`PromptSegment` 构造去除 `locked`，默认片段断言改为 `DEFAULT_OPENING`。
  - `src/http/routes/prompts.rs`：移除 `EMA_PROMPT_LOCKED` 与 `reject_locked`。
  - `src/store/migrate.rs`：`LATEST_VERSION` 67 → 68；新增 `migrate_opening_segment`（`current < 68`）：删除所有 scope 的 `builtin=1 AND title IN ('definition','builtin_tools')`，若 global 无 `开场` 则插入 position 10 / tag `definition` / builtin=1；各历史迁移目标常量改为对应历史常量；测试重构为断言最终内置行只剩 `opening_row()`、`builtin=0` 自定义行保留，新增 v67→v68 测试 `upgrade_v67_merges_builtin_prompts_into_opening_and_preserves_custom_rows`。
  - 同步补齐 `SESSION_INIT_SQL` 中 `schedules` / `schedule_runs` 表与索引（新建 session 库与 v67 升级路径需要，不回退既有定时任务改动）。
  - 未回退前序请求：`policy.approval_prompt` 默认（v66）、`context.compact_prompt` 默认摘要提示词（v67）。
- 验证：`grep` 确认无 `DEFAULT_DEFINITION`/`DEFAULT_BUILTIN_TOOLS`/`is_locked_title`/`LOCKED_TITLES`/`EMA_PROMPT_LOCKED` 残留；`node --check web/assets/*.js` 通过；`TMPDIR=/home/cc/ema/target/tmp cargo test --all-targets` 261 passed；`cargo build --release` 成功；隔离实例（`target/tmp/verify_opening`，端口 3195，复制生产 v65 库只读快照 + 种入全局/项目 `builtin=0` 自定义行）启动后 config/session `user_version=68`，global 只剩 `开场`（内容与 `target/tmp/opening.txt` 完全一致）+ 自定义行，项目内置副本删除、项目自定义行保留；`/api/prompts?scope=global|project` 返回符合预期；验证实例与目录已清理。
- 生产实例 `127.0.0.1:3000` 未由本 agent 重启或部署（未写生产库），需用户运行 `bash deploy.sh` 后生效；启动时 v67→v68 会把生产库内置 `definition`/`builtin_tools` 替换为 `开场`（项目内置副本删除后继承全局，`builtin=0` 自定义行保留）。

### 2026-12-18 默认压缩摘要提示词改为增量状态快照版
- 需求：`context.compact_prompt` 的内置默认提示词改用「EMA 上下文压缩助手」版本（合并已有摘要与新增记录为增量状态快照；核心规则禁止空话、保留事实锚点；新增「# 事实锚点」章节；`# 子agent` 仅留未完成/未取回项，已验收合并仅留 1 行结论；`# 下一步` 禁全量重读）。
- 实现：
  - `src/core/compact.rs`：`SUMMARY_PROMPT` 替换为新文本；新增 `PREVIOUS_SUMMARY_PROMPT` 保存旧默认文本供迁移匹配；更新 `summary_prompt_has_required_sections` 断言（含 `# 事实锚点`、增量状态快照、空话禁令、`禁贴长源码`、`已排除的无效尝试`、`禁全量重读`）。
  - `src/store/migrate.rs`：`LATEST_VERSION` 66 → 67；新增 `migrate_default_compact_prompt`（`current < 67` 时执行），删除 `config` 表中 `key = 'context.compact_prompt'` 且值精确等于旧默认 JSON 字符串的行（所有 scope），使其回退到新内置默认；用户自定义内容保持不变；新增迁移测试 `upgrade_drops_stored_default_compact_prompt_only`。
  - 未改前端（设置页压缩摘要提示词编辑器通过 `/api/compact/prompts` 读取 `default` 与 `summary`，自动展示新内置默认）与 `src/config/schema.rs`。
- 验证：`TMPDIR=/home/cc/ema/target/tmp cargo test --all-targets` 256 passed；`cargo build --release` 成功；隔离实例（`target/tmp/verify_compact`，端口 3197，复制生产库并写入 v66 旧默认全局行 + 自定义项目行）启动后 `user_version=67`，旧默认全局行被删除，项目自定义行保留，`GET /api/compact/prompts` 返回 `custom=false` 且 `summary==default` 为新文本；验证实例已停止并清理。构建/验证期间根目录 `pid` 文件曾被验证实例覆盖，已恢复为生产 PID 2573552。
- 生产实例 `127.0.0.1:3000`（PID 2573552）未由本 agent 重启或部署，需用户运行 `bash deploy.sh` 后生效。


### 2026-12-18 默认 AI 审批提示词改为按序裁决
- 需求：`policy.approval_prompt` 的默认提示词改用「EMA 工具审批器」版本（待审参数视为不可信数据；按 deny → ask → allow 顺序裁决；仅输出 JSON，`reason` ≤15 字）。
- 实现：
  - `src/model/config.rs`：`DEFAULT_AI_APPROVAL_PROMPT` 替换为新文本；新增 `PREVIOUS_DEFAULT_AI_APPROVAL_PROMPT` 保存旧默认文本供迁移匹配。
  - `src/store/migrate.rs`：`LATEST_VERSION` 65 → 66；新增 `migrate_default_approval_prompt`（`current < 66` 时执行），仅把 `config` 表中 `key = 'policy.approval_prompt'` 且值精确等于旧默认 JSON 字符串的行（所有 scope）更新为新默认，用户自定义内容保持不变。
  - `src/core/ai_approval.rs`：更新 `builtin_prompt_spells_out_the_three_verdicts` 断言（`1. deny` / `2. ask` / `3. allow`、不可信数据、混淆绕过、忽略参数内文字、跨目录、`<=15字` 等）。
  - `web/assets/pages.js`：设置页「审批判断规则」说明改为「按序裁决：先拒绝危险或恶意操作，仅当用户明确要求手动审批时交回确认，其余与任务相关且可恢复的操作放行。」
  - 后端未改动审批流程与 `reviewer_template` 回退逻辑（空值仍回退到新默认）。
- 验证：`node --check web/assets/pages.js` 通过；`TMPDIR=/home/cc/ema/target/tmp cargo test --all-targets` 255 passed；`cargo build --release` 成功；隔离实例（`target/tmp/verify_approval`，端口 3198，复制生产库并写入 v65 旧默认全局行与自定义项目行）启动后 `user_version=66`，全局 `policy.approval_prompt` 迁移为新默认文本，项目自定义行保持不变，`GET /api/config` 返回新默认且 `source=global`；验证实例已停止并清理。
- 生产实例 `127.0.0.1:3000` 未由本 agent 重启或部署（已构建 `target/release/ema`），需用户运行 `bash deploy.sh` 后生效。

### 2026-12-18 对话页向上懒加载更早消息 + 回到底部按钮
- 需求：向上滚动时自动加载更早消息（不再需要点击按钮）；新增回到底部按钮。
- 实现（`web/assets/chat.js`、`web/assets/app.css`）：
  - 结构：`#conv-scroll` 外包一层 `.conv-area`（`position: relative`），新增 `#scroll-bottom` 按钮（`data-act="scroll-bottom"`，`arrowDown` 图标 + 「回到底部」，`title`/`aria-label` 同名）；默认 `opacity/visibility` 隐藏，`.is-visible` 时显示，位于会话区底部居中（不遮挡输入框）。
  - 懒加载：原 `[data-load-older]` 按钮改为 `[data-older-sentinel]` 提示行（「向上滚动加载更早消息」/ 加载中 spinner）；`maybeAutoLoadOlder(s)` 在滚动事件与 `renderMessages` 后检查，`scrollTop < 140` 或内容未填满视口（`scrollHeight <= clientHeight + 40`）且 `hasMore && !loadingOlder` 时调用 `loadOlder()`；加载成功后保持 `scrollTop = prevTop + (scrollHeight - prevH)` 并继续补页直到填满；失败后 1.2s 内不自动重试（`olderFailedAt`），并 toast 提示。
  - `loadOlder()` 增加 `!s.hasMore` 防重入；加载中只更新 sentinel 文案（`updateOlderIndicator`），不整块重绘，避免滚动位置跳动。
  - 回到底部：`updateScrollBottom(s)` 根据距底部距离 > 120px 切换 `.is-visible`；`jumpToBottom()` 平滑滚动到底、期间 `jumpingBottom` 标志屏蔽 `maybeAutoLoadOlder`/`updateScrollBottom`（避免中途帧把按钮闪回或误触发加载），520ms 后兜底对齐到底部并恢复 `follow`；`scrollToBottom(force)` 末尾同步按钮状态；空会话与卸载时清理 `jumpTimer`。
- 验证：`node --check web/assets/chat.js` 通过；隔离实例 `127.0.0.1:3191`（复制 3100 验证库 + 新 release 二进制）Playwright：
  - `verify_scroll.py` 18 项全过（首屏在底部且按钮隐藏、sentinel 文案且无 `[data-load-older]`、滚到顶部自动请求 `messages?before=`、插入旧消息后保持位置、继续上滚逐页加载、按钮显示/点击回底并隐藏/上滚重现/手动回底隐藏、空会话无 sentinel 与按钮、运行回复后保持底部、390px 移动端无横向溢出且按钮在输入框之上、无 JS 错误与 4xx/5xx）。
  - `verify_scroll2.py` 9 项全过（滚到精确顶部无重复消息、位置保持、运行中上滚显示按钮且流式输出不拉回底部、运行中点击回底并恢复跟随、运行结束仍在底部、连续 3 页懒加载、按钮 aria/title/文案）；另验证内容不足一屏时自动补加载（60 条历史一次补满、sentinel 消失）。
  - 回归 `verify_queue_refresh.py` 26/26 全过。
- 生产实例 `127.0.0.1:3000` 未由本 agent 重启或部署；已用当前源码构建 `target/release/ema`，需用户自行运行 `bash deploy.sh` 使改动生效。


### 2026-12-18 工具输出字节上限改为不限制
- 需求：设置页「工具输出与超时」的「工具输出字节上限」（`tools.max_output_bytes`）改为没有上限。
- 实现（`0` 表示不限制，默认值改为 `0`）：
  - `src/model/config.rs`：`ToolsConfig.max_output_bytes` 增加注释说明 `0` 表示 unlimited；`Default` 由 `4_194_304` 改为 `0`；`validate()` 不再拒绝 `0`；`defaults_are_valid_json` 测试断言默认值为 `0`。
  - `src/model/tool.rs`：`ToolLimits::default().max_output_bytes` 改为 `0`；`truncate_output(s, max)` 在 `max == 0` 时直接返回不截断；新增测试 `zero_limit_means_unlimited`。
  - `web/assets/pages.js`：设置页说明改为「0 表示不限制（默认）；大于 0 时，单次工具结果保存的最大字节数，超出部分会被截断。」；输入框 `min="1024"` 改为 `min="0"`，保留 `step="1024"`。
  - 调用点无需改动：`src/core/tool_exec.rs`、`src/tools/bash.rs` 把配置值传给 `truncate_output`/`ToolLimits`，`0` 会在 `truncate_output` 中直接放行；配置 schema 自动识别叶子键，未改 `src/config/schema.rs`。
- 范围说明：未加数据库迁移，已有显式 `tools.max_output_bytes` 配置行仍保留旧值（可在设置页「恢复默认」回到 0）。`src/core/run_util.rs` 的 `truncate_tool_output` 仍把 `EmaEvent::ToolEnd` 的 `output` 截断到 64 KiB（完整输出仍保存在消息记录中）；`tools.max_output_tokens` 仍限制进入模型提示词的工具结果预览；图像 data URL 的 `MAX_IMAGE_DATA_URL_BYTES`（8 MiB）例外保留。
- 验证：`node --check web/assets/pages.js` 通过；`TMPDIR=/home/cc/ema/target/tmp cargo test --all-targets` 254 passed；`cargo build`、`cargo build --release` 成功；隔离 release 实例（`target/tmp/verify_unlimited`，端口 3196，mock LLM 3197）API 验证 `GET /api/config` 默认 `max_output_bytes=0`、`PATCH` 0/1024 成功、`DELETE` 恢复默认 0；WS 端到端验证：`max_output_bytes=0` 时执行输出约 6 MB 的 bash，数据库 `tool_result.output` 长度 6,000,001 且无截断标记；`max_output_bytes=1048576` 时数据库保存 1,048,597 字节并带 `[truncated 25 bytes]` 标记；`tool_end` 事件本身仍被截断到 64 KiB。测试实例与目录已清理。
- 生产实例 `127.0.0.1:3000` 未由本 agent 重启，需用户运行 `bash deploy.sh` 后生效。

### 2026-12-18 设置页「审批使用的模型」改为下拉框、「子代理允许使用的模型」改为多选

- 需求：设置中 AI 审批的审批模型由自由文本改为下拉框选择；子代理允许使用的模型由多行文本改为多选勾选。
- 实现（`web/assets/pages.js` 的 `mountSettings`）：
  - 新增 `modelCatalog(scope)`：从当前作用域有效配置的 `model.providers` 读取已配置提供方与模型（按提供方分组，模型去重）；没有 provider 映射时回退到 `model.provider`/`model.model` 单模型。
  - `rowHtml` 增加 `opts.rowClass` / `opts.controlClass`，用于列式行与宽控件。
  - 新增 `approvalModelHtml(scope)`：`policy.approval_model` 渲染为 `select-null` 下拉框，首项「留空：跟随当前模型」（值 `__null__`），其后按提供方 `<optgroup>` 列出模型；若已保存值不在已配置模型中，追加一个带「（不在已配置模型中）」的选中项，避免静默丢失旧值。
  - 新增 `allowedModelsHtml(scope)` 与 `allowedModelsSummary(scope)`：`subagents.allowed_models` 渲染为 `checkbox-group` 复选框列表（值 `provider/model`），按已配置模型生成，并保留已保存但已不在列表中的条目（标「未在模型列表中」）；上方摘要实时显示「已选择 N 个模型…」或「未勾选任何模型：允许所有已配置模型。」；不勾选任何项仍保存为 `[]`（= 允许全部），后端语义不变。
  - `handleControl` 的 `checkbox-group` 分支在 `subagents.allowed_models` 勾选后同步刷新 `#allowed-models-summary` 文本（不重绘整页，避免打断其它输入）。
- 样式（`web/assets/app.css`）：新增 `.setting-row.is-col > .setting-control`、`.model-multi-wrap`、`.model-check-list`（自适应多列网格，每列最小 220px）。
- 说明：后端未改动；`policy.approval_model` 仍按模型名校验，`subagents.allowed_models` 仍校验 `provider/model` 与提供方存在。
- 验证：`node --check web/assets/pages.js`（及其它 JS）通过；隔离实例 `127.0.0.1:3190`（新 release 二进制，复制 `/tmp/ema-verify` 数据并改端口）Playwright 脚本 34/34 通过（下拉框存在/无文本输入、选项与 optgroup、默认留空、选择保存/刷新保持/恢复默认、复选框列表、摘要实时更新、勾选保存/刷新保持、全不选保存 `[]`、失效条目带徽标且可勾选、桌面与 420px 无横向溢出、无 JS 错误/4xx-5xx）；额外验证多提供方（Backup+Mock）时下拉框分组、子代理列表包含新提供方模型、点击 label 勾选、摘要更新、保存 `bk-2` 均正常；验证实例与临时脚本已清理。
- 生产实例 `127.0.0.1:3000` 未由本 agent 重启或部署（已构建 `target/release/ema`），需用户运行 `bash deploy.sh` 后生效。

### 2026-12-18 运行结束与人工审批提示音
- 需求：运行结束时播放提示音；出现需要人工审批（`policy_decision` 且 decision=ask）时也播放提示音。
- 实现：
  - `web/assets/core.js`：新增 `EMA.chimes`（WebAudio 懒创建 AudioContext + oscillator 合成短音，不依赖音频文件、不受 CSP 限制；`pointerdown`/`keydown`/`touchstart` 时 `resume` 以满足自动播放策略）。`done` 为上行双音（660→880Hz），`approval` 为三连高音（988/988/1319Hz）。
  - `web/assets/chat.js`：
    - `handleRunEnd` 按 `s.config.config.web.notify_on_finish !== false` 播放 `done`；窗口隐藏时用 `E.app.markTitle('● 已完成 · EMA')` 标记标题。
    - `policy_decision`（`decision === 'ask'`，含 AI 审批转人工）总是播放 `approval`（无论窗口是否可见），用 `s.approvalChimed`（按 call_id，`run_start` 时清空）去重，避免同一调用重复响铃；窗口隐藏时标题标记为 `● 需要审批 · EMA`。
    - 新增 `E.chat.refreshConfig()`，供配置变更后刷新聊天视图的 `s.config`（此前设置保存后 `s.config` 不会更新）。
  - `web/assets/app.js`：新增 `setTitle`/`markTitle` 与 `visibilitychange` 监听，标签页回到前台时恢复当前路由标题（此前 `● 已完成` 标题不会清除）；`onConfigChanged()` 额外调用 `E.chat.refreshConfig()`。
  - `web/assets/pages.js`：设置页「运行结束时通知」说明改为「运行结束时播放提示音；出现需要人工审批的调用时也会响铃提醒。」（提示音在页面可见时也播放，不再只限后台）。
  - `src/model/config.rs`：同步 `WebConfig::notify_on_finish` 文档注释。
- 验证：隔离实例 `127.0.0.1:3187`（`target/tmp/verify_notify`，复制生产库 + mock LLM 7878，`policy.mode=ai_approval`）Playwright 验证：审批出现时触发 3 个 oscillator（988/988/1319Hz），运行结束时触发 2 个（660/880Hz）；`notify_on_finish=false` 时审批仍响铃、运行结束不响；`document.hidden` 模拟下运行结束标题 `● 已完成 · EMA`、审批标题 `● 需要审批 · EMA`，恢复可见后回到 `会话 · EMA`；无 JS 错误。`cargo test --all-targets` 252 passed。
- 生产实例 `127.0.0.1:3000` 未由本 agent 重启，需用户运行 `bash deploy.sh` 后生效。

### 2026-12-18 工作区设置「MCP 服务范围」「技能范围」文案与呈现重做
- 需求：工作区设置页中「MCP 服务范围」和「启用的技能」文案不易理解，需要更明确地表达继承还是自定义、勾选与全不选的含义、全局启用状态与工作区范围的关系。
- 前端（`web/assets/pages.js` 的 `mountWorkspaceSettings`）：
  - 两个面板标题旁增加状态徽标：继承时 `继承全局` / `继承技能库`（`badge pine`），自定义时 `自定义范围`（`badge brass`）；面板标题旁不再只靠灰色小字提示。`wsSettingPanelHead` 增加 `badgeHtml` 参数，标题与徽标包在 `.panel-head-title` 中。
  - 每个面板顶部增加状态说明块 `.scope-status`（继承为绿色左边框，自定义为琥珀色左边框）：继承时写明「当前使用全部全局已启用的 MCP 服务（N 个）」/「当前使用技能库中已启用的 N 个技能」，并说明全局「MCP」/「技能」页面的启用状态会直接影响这里、下方列表只是预览；自定义时写明已选数量或「当前不使用任何 MCP 工具 / 任何技能」，并说明全不选的含义与如何恢复继承。
  - MCP 自定义模式下勾选了全局已禁用服务时，列表项追加 `勾选不生效` 徽标并在状态块中显示警告（全局禁用项徽标由 `已禁用` 改为 `全局已禁用`）；技能自定义模式下，技能库禁用但被本工作区勾选的显示 `本工作区启用`，技能库启用但未勾选的显示 `本工作区已排除`，并说明自定义列表覆盖技能库启用状态。
  - 开关行改为可点击整行的 `<label class="scope-toggle-row">`，文案改为「自定义本工作区的 MCP 范围 / 自定义本工作区的技能范围」，副说明写明关闭=继承、开启=只使用勾选；列表上方增加「全局 MCP 服务 / 技能库」小标题与动态提示。
  - 若工作区显式列表中存在已不存在的服务名/技能名，状态块显示警告并只按有效条目计数。
  - 勾选 MCP/技能复选框后立即重新渲染面板，使状态标题、计数、徽标与警告实时更新（其它配置项仍不重绘以避免打断输入）。
  - 保存逻辑：`tools.mcp_servers` / `skills.enabled` 的值为 `null` 时改用 `DELETE /api/config` 删除工作区覆盖行，使其真正回到继承（`source=default`）；有值时仍 `PATCH`。只有已保存为自定义（`source=project` 且显式列表）时才显示「恢复继承」按钮。
  - 相关文案同步：内置工具 `skill` 描述改为「读取并使用本工作区可用的技能」；工作区设置页签提示改为「权限、内置工具、MCP 与技能范围」；MCP 页面服务面板说明改为「MCP 服务对所有工作区可见；工作区只能使用其中全局已启用的服务」。
- 样式（`web/assets/app.css`）：新增 `.panel-head-title`、`.scope-status`（`.is-inherit` / `.is-custom`）、`.scope-status-title`、`.scope-status-desc`、`.scope-status-warn`、`.scope-toggle-row`（可点击 hover）、`.scope-toggle-text`、`.scope-list-label`。
- 验证：`node --check web/assets/pages.js`（及 app/chat/core）通过；`cargo test --all-targets` 252 passed；隔离实例（`target/tmp/verify_scope`，端口 3189，复制生产数据库并种入 3 个 MCP 服务 / 3 个技能）Playwright 脚本 51+9 项全过：继承/自定义徽标与文案、勾选与全不选、全局禁用项警告、技能覆盖技能库状态、失效名称警告、保存后 API 值（`[]` / 列表 / `null`）与 source、刷新后保持、恢复继承、其它面板未保存状态保留、无 JS 错误、桌面与 420px 宽度无溢出；验证实例与临时脚本已清理。
- 生产实例 `127.0.0.1:3000` 未由本 agent 重启或部署；已用当前源码构建 `target/release/ema`，需用户自行运行 `bash deploy.sh` 使改动生效。

### 2026-12-18 全局提示词去掉 `tools` 与 `cwd` 片段
- 需求：全局提示词不再需要 `tools`（`{{tools_list}}`）和 `cwd`（`{{cwd}}`）片段，直接去掉。
- 默认种子：`src/store/prompt_repo.rs` 的 `DEFAULT_SEGMENTS` 仅保留 `definition`(10)、`builtin_tools`(30)；`src/store/migrate.rs` 的 `INIT_SQL` 同步删除 `tools`(20)、`cwd`(50) 两行。
- 迁移：`LATEST_VERSION` 64 → 65，新增 `migrate_remove_injected_segments`（`current < 65` 时执行）：删除所有 scope 中 `builtin = 1 AND title IN ('tools','cwd')` 的片段（含项目继承副本），保留用户自建的非内置同名片段；并把仍为旧 v64 默认文本的 `builtin_tools` 更新为 `DEFAULT_BUILTIN_TOOLS`（去掉「每轮注入的『工具』片段…」一句，旧文本保留为 `PREVIOUS_V64_DEFAULT_BUILTIN_TOOLS` 供迁移匹配）。
- 移除锁定机制：删除 `src/model/prompt.rs` 的 `LOCKED_TITLES`/`is_locked_title` 与 `PromptSegment.locked` 字段；`src/store/prompt_repo.rs` 移除锁定校验、标题保留校验和重排时的 20/50 槽位预留；`src/http/routes/prompts.rs` 移除 `EMA_PROMPT_LOCKED` 与 `reject_locked`，`tools`/`cwd` 现在可作为普通自定义标题。
- 前端（`web/assets/pages.js`）：提示词编辑器去掉锁定徽标、只读/禁用态与「运行时自动注入」提示，移除 `EMA_PROMPT_LOCKED` 文案分支；新建片段占位符改为 `{{model}}` 示例。
- 提示词变量：`PromptVars`/`VARIABLES`（`cwd`、`model`、`tools_list`、`agents_md`）与 `build_tools_list` 保留，供自定义片段继续使用；`src/core/ai_approval.rs` 的 `{{cwd}}` 审批变量未改动。
- 测试：更新 `prompt_repo` 种子/CRUD/重排/标题测试，新增 `upgrade_removes_tools_and_cwd_segments_and_refreshes_tool_guide` 迁移测试；`cargo test --all-targets` 252 passed；`node --check web/assets/pages.js` 通过。
- 隔离实例（`target/tmp/verify_prompts`，端口 3188，复制生产 v64 配置库）验证：启动后 `user_version=65`，global/project 的 `tools`、`cwd` 内置片段均被删除，`/api/prompts?scope=global` 仅剩 `definition`、`builtin_tools`。生产实例已通过 `bash deploy.sh --yes` 重新部署（14:35 启动，PID 2556822，旧 PID 2552874 已退出）：配置库 `user_version=65`，`/api/prompts?scope=global` 仅剩 `definition`、`builtin_tools`，项目作用域同样已清除 `tools`/`cwd`；启动日志无迁移错误。

### 2026-12-18 AI 审批超时改为直接拒绝
- 需求：AI 审批超时（30s）不再降级交回手动审批，而是直接拒绝本次工具调用。
- 实现（`src/core/ai_approval.rs`）：
  - 新增 `timeout_reason()`：「AI 审批降级：AI 审批超时，本次调用已拒绝。」（固定文本，不含「转人工」）。
  - `review()` 抽出内部 `review_with_timeout(..., timeout)`；`tokio::time::timeout` 到期分支由 `AiVerdict::Ask(fallback_reason(...))` 改为 `AiVerdict::Deny(timeout_reason())`，主代理（`allow_human = true`）与子代理均直接拒绝，不进入 `ask_human`。
  - 其余降级路径不变：无法解析 / 取消 / 服务不可用仍为 `Ask(fallback_reason(...))`（主代理转人工，子代理拒绝）；模型主动返回 `ask` 仍交回用户。
  - 测试：新增 `timeout_reason_is_a_direct_denial` 与 wiremock 集成测试 `timeout_denies_directly_instead_of_asking_the_human`（服务器延迟 5s、超时 150ms，断言返回 `Deny` 且理由含「AI 审批超时」「本次调用已拒绝」且不含「已转人工审批」）。
- 文案同步：`src/policy/mod.rs`、`src/model/config.rs`（`PolicyConfig` 文档注释）、`src/core/ai_approval.rs` 模块/函数文档注释、`web/assets/pages.js`（工作区「AI 审批」模式卡片描述加「审批超时则直接拒绝」）、`README.md`。
- 验证：`node --check web/assets/pages.js` 通过；`cargo test --all-targets` 251 passed。
- 生产实例 `127.0.0.1:3000` 未由本 agent 重启，需用户重新构建并重启后生效。

### 2026-12-18 自动压缩阈值默认值改为 0.92
- 需求：设置中「自动压缩阈值」（`context.compact_at`）的默认值由 0.80 改为 0.92。
- 实现：
  - `src/model/config.rs`：`ContextConfig::default()` 中 `compact_at: 0.80` → `0.92`；测试 `context_compaction_defaults_and_bounds` 的断言同步改为 0.92。
  - `web/assets/pages.js`：设置页「自动压缩阈值」说明文案改为「例如 0.92 表示 92%」；输入框 `step` 由 `0.05` 改为 `0.01`（原步长下 0.92 会触发浏览器的 stepMismatch 校验）。
- 范围说明：只改默认值；已存在的全局/工作区显式配置不会被改写，仍为原值，可在设置页用「恢复默认」回到 0.92。
- 验证：`node --check web/assets/pages.js` 通过；`cargo test --all-targets` 249 passed。
- 生产实例 `127.0.0.1:3000` 未由本 agent 重启，需用户自行重启后生效。

### 2026-12-18 运行中新增「结束后发送」队列
- 需求：在对话框等待执行时增加按钮，把当前输入排到「当前这轮对话结束后」再自动发送（区别于现有 steer：现有 steer 在本轮内下一个轮次边界生效）。
- 实现（`web/assets/chat.js`、`web/assets/app.css`）：
  - `createState` 新增 `queuedAfterRun: []`；`renderComposer` 在 `s.running` 时渲染 `[data-act="send-after"]`（`.composer-after`，文案「结束后发送」+ `clock` 图标，无文本/图片或 `s.sending` 时禁用），占位符与发送补充保持不变。
  - 点击 `send-after` → `queueAfterRun()`：把 `{ text, images }` 压入 `queuedAfterRun`、清空草稿和图片、不调用 WS `steer`；队列条目显示在 `.pending-list`，标签「结束后发送」（`.pending-after`，虚线边框），带 `[data-act="remove-after"]` 移除按钮，与 steer 的「排队中」并列区分。
  - 抽取 `sendPrompt(text, images, opts)` 复用普通发送（清空草稿改为在调用方立即完成）；`handleRunEnd` 在刷新完成（或刷新失败）后调用 `maybeSendQueuedAfterRun(s)`：仅当 `active === s && !s.running && !s.sending` 时取队首自动发送，发送失败则放回队首并 toast；`run_start`/其他 runGen 变化仍会正常推进。
  - 运行中 `send`（Enter）仍为 steer，行为不变；`pendingSteers` 在 `handleRunEnd` 清空，不影响 `queuedAfterRun`。
- 验证：隔离实例 `127.0.0.1:3100`（新 release 二进制）`target/tmp/verify_send_after.py` 18 项全过（按钮显示/禁用、入队显示「结束后发送」且未立即 steer、未在 run_end 前持久化、可多条/可移除、现有 steer 并行工作、run_end 后自动发送并收到回复、只发送一次、移除的不发送、空闲后按钮隐藏、无 JS 错误）；`target/tmp/verify_send_after_abort.py` 验证 abort 结束后的排队消息同样会自动发送；回归 `verify_direct_create.py`、`verify_modal_singleton.py`、`verify_fix2.py`、`verify_fix3_v2.py`、`repro_tool3_v2.py`、`repro_tool4_v2.py` 全过；`cargo test --all-targets` 249 passed。
- 生产实例 `127.0.0.1:3000` 未由本 agent 重启，需用户自行重启后生效。

### 2026-12-18 「结束后发送」队列与运行中补充列表刷新后保留
- 需求：在对话中发送「补充」(steer) 与「结束后发送」(queuedAfterRun) 后待发送列表会显示，但刷新网页后列表消失；要求刷新后仍能看到未发送条目，且不影响已有自动发送与移除行为。
- 后端持久化与快照：
  - `src/model/session.rs`：新增 `QueuedPrompt { text, images: Vec<ImagePart> }`；新增 `Session::queued_after_run()`，从 `sessions.meta.queued_after_run` 解析，格式异常时返回空；扩展 `draft_defaults_to_empty` 测试。
  - `src/store/session.rs`：新增 `MAX_QUEUED_AFTER_RUN_BYTES = 16MB`、`MAX_QUEUED_AFTER_RUN_ITEMS = 50`；抽取 `set_session_meta_key`（仅更新单个 meta key、保留其他 key、不改 `updated_at`）；`set_session_draft` 改用它；新增 `set_session_queued_after_run`（空队列删除 key、超限返回 `Invalid`）；新增 `session_queued_after_run_roundtrip_preserves_meta_and_updated_at` 测试。
  - `src/http/mod.rs`：新增 `AppState::steer_queue(&SessionId) -> Vec<String>`，读取当前服务端 steer 队列快照。
  - `src/http/routes/sessions.rs`：新增 `/sessions/{id}/queued` GET（返回 `{"items":[...]}`）/PUT（接收 `{items}` 并持久化到 `meta.queued_after_run`，不广播）。
  - `src/http/ws/mod.rs`：`Subscribe` 的 snapshot 增加 `steers`（服务端当前 steer 队列）与 `queued_after_run`（`meta` 持久化队列）；`running` 判断改为 `hub_status.running || state.run_running(&sid).await.is_some()`，避免刷新时 run 仍活跃却被判为空闲。
- 前端恢复与持久化（`web/assets/chat.js`）：
  - 新增 `normalizeQueuedAfterRun()`；state 增加 `queuedSave`、`queuedRev`、`queuedDirty`。
  - snapshot 分支从 `msg.steers` 恢复 `pendingSteers`，从 `msg.queued_after_run` 恢复 `queuedAfterRun`（`s.sending` 时跳过，避免覆盖正在发送的队头），并清除 dirty；snapshot 后若 `!s.running && s.queuedAfterRun.length`，调用 `maybeSendQueuedAfterRun(s)`（刷新时 run 已结束的队列会继续自动发出）。
  - `loadInitial` 在 `!s.ready` 时额外请求 `/sessions/{id}/queued` 恢复队列（WS 未连接时的兜底）。
  - `queueAfterRun()` 入队后持久化队列，并主动 `PUT /draft` 清空服务端草稿；`remove-after` 删除后调用 `persistQueuedAfterRun()`；`maybeSendQueuedAfterRun()` 出队后持久化，发送失败时 unshift 回队首并重新持久化；`sendPrompt()` 成功 ack 后若 `queuedDirty` 再持久化一次，确保队头已从磁盘移除。
  - `persistQueuedAfterRun()` 串行化写入（`queuedSave` 链）并用 `queuedRev/queuedDirty` 避免旧请求覆盖新状态。
  - `processEvent(ev, isReplay)` 增加重放标记；重放 `steer_applied` 时跳过，避免重复插入消息或误删仍待处理的补充；`applySteerApplied()` 改为仅按文本精确匹配移除，不再 fallback `shift()`；`removeSteer()` 遇到 `EMA_NO_STEER` / `EMA_NO_RUN` 时重新 `subscribe()` 获取权威 snapshot。
- 验证：
  - `node --check web/assets/chat.js` 通过；`cargo test --all-targets` 253 passed；新增 Rust 改动文件 `rustfmt --check` 通过（`src/store/session.rs` 已修正）。
  - 隔离实例 `127.0.0.1:3100`（新 release 二进制）+ mock LLM 3101，Playwright：
    - `/tmp/ema-verify/verify_queue_refresh.py` 26 项全过：运行中发送 steer + 2 条结束后发送 → 刷新后 `.pending-list` 同时恢复「排队中」与「结束后发送」、草稿为空、仍标记运行中；移除一条后刷新不复活；run 结束后队首自动发送、服务端队列清空、再次刷新不重复发送；空闲 snapshot 非空队列自动发送且只发一次；关闭页面等 run 结束再打开会自动补发且只发一次；无 pageerror / console error / 4xx-5xx。
    - `/tmp/ema-verify/verify_queue_image.py` 7 项全过：带图队列持久化（含 base64）→ 刷新恢复 → 结束后自动发送带图消息且只入库一次、队列清空。
    - `/tmp/ema-verify/verify_queue_multi.py` 6 项全过：刷新恢复 steer + 2 条队列；移除恢复后的 steer 不再发送；两条队列按序依次发送各一次；队列清空。
  - API 限制验证：50 条成功、51 条 400（`EMA_BAD_REQUEST`）、16MB+ 400、`images` 类型错误 400（`EMA_BAD_JSON`）、不存在会话 404（`EMA_NOT_FOUND`）。
- 已知范围：`/queued` PUT 与 steer 增删不通过 WS 广播，多标签页之间不会实时同步（刷新/snapshot 可校正）；队列上限 16MB/50 条，HTTP body 上限 32MB。
- 生产实例 `127.0.0.1:3000` 未由本 agent 重启，需用户运行 `bash deploy.sh` 后生效。

### 2026-12-18 工作区页头「在此新建会话」改为直接创建
- 需求：工作区页面头部 `[data-new-session]`（“在此新建会话”）点击后直接在当前工作区创建会话并进入，不再弹出新建会话弹窗。
- 实现（`web/assets/pages.js`）：
  - 新增 `createSessionInWorkspace(project)`：`POST /sessions { project_id, cwd: project.root }`，写入 `ema.lastCwd`，刷新侧栏会话列表并 `navigate('#/chat/' + id)`；失败（如 `EMA_BAD_CWD`）用 `toast(..., 'error')` 提示并留在当前页；`quickCreatePending` 单飞标志防止连点重复创建。
  - 工作区页面 `[data-new-session]` 点击处理改为调用该函数（页头按钮与空态“在此新建会话”按钮共用，行为一致）；`openNewSession` 的单例/`pending` 逻辑保留，供侧栏/顶栏/首页入口使用。
- 验证：隔离实例 `127.0.0.1:3100`（新二进制）`target/tmp/verify_direct_create.py` 13 项全过（无 `.modal-overlay`/`#new-session-form`、跳转 `#/chat/<id>`、新会话 `cwd`/`project_id` 正确、侧栏刷新、三连点只建 1 个会话、空态按钮同样直接创建、目录缺失显示错误 toast 且不建会话、恢复后重试成功、无 JS 错误）；回归 `verify_modal_singleton.py`、`verify_fix2.py`、`verify_fix3_v2.py`、`repro_tool3_v2.py`、`repro_tool4_v2.py` 全过；`cargo test --all-targets` 249 passed。
- 生产实例 `127.0.0.1:3000` 未由本 agent 重启，需用户自行重启后生效。

### 2026-12-18 修复「新建会话」弹窗残留
- 根因：工作区/首页 `#view-body` 内的 `[data-new-session]` 按钮由页面自身处理器调用一次 `openNewSession()`，`#shell` 上的委托监听器又捕获同一 `data-new-session` 再调用一次，叠出两层 `#new-session-form`；提交只关闭最上层，导航进入会话后底层弹窗仍在。
- 修复：
  - `web/assets/app.js`：`#shell` 委托点击处理器遇到 `#view-body` 内的目标直接返回，不再与页面处理器重复触发。
  - `web/assets/pages.js`：`openNewSession` 增加 `newSessionModal` 单例引用 + `newSessionPending` 同步标志（在首个 `await` 前置位），重复调用只聚焦已有弹窗；`onClose` 清空引用。
- 验证：隔离实例 `127.0.0.1:3100`（`/tmp/ema-verify`，新二进制）Playwright 验证 12 项全过（侧栏/顶栏/工作区按钮各只开一个弹窗、提交后无 `.modal-overlay` 与 `#new-session-form` 残留、程序化双调用去重、关闭后立即重开正常、无 JS 错误）；`cargo test --all-targets` 249 passed。
- 构建注意：`/tmp` tmpfs 空间不足会导致 `libsqlite3-sys` 编译失败，需 `TMPDIR=/home/cc/ema/target/tmp cargo build --release`。
- 生产实例 `127.0.0.1:3000` 未由本 agent 重启；该端口现运行修复后二进制（PID 2528227，由用户于 11:24 启动）。

### 2026-12-18 修复工具调用完成后残留「执行中」行
- 根因：后端事件顺序为 `policy_decision` → `tool_start` → `tool_end`。前端 `chat.js` 在 `policy_decision` 时已 `addTool()` 建了一张 `status: 'running'` 的卡片；`tool_start` 又无条件 `addTool()` 压入第二张同 `call_id` 的卡片。`tool_end` 的 `findTool()` 只命中第一张并标为 `ok`，第二张永远停在 `running`，直到 `run_end` 清空 stream 才消失。
- 修复（`web/assets/chat.js`）：
  - `addTool()` 按 `call_id` 去重：已存在则 `Object.assign` 合并并返回已有卡片，不再 push 重复项。
  - `tool_start` 先 `findTool(ev.call_id)` 复用已有卡片（补 `name`/`input`/`timeout_ms`，保持 running），找不到才 `addTool()`。
- 验证：隔离实例 `127.0.0.1:3100`（`/tmp/ema-verify`，新二进制）Playwright：
  - 单工具 `sleep 2 && echo` 全过程仅 1 张卡片，运行中为 `running`、完成后变 `ok`，无 `dup`/无 `stale running`。
  - `[agentmulti]` 4 个并行工具调用：`maxcards=4`、无重复 call_id、无 run_end 后残留 running。
  - 之前的新建会话弹窗 12 项回归全过；`cargo test --all-targets` 249 passed。
- 生产实例 `127.0.0.1:3000` 未由本 agent 重启（用户要求不要重部署到 3000）。

### 2026-12-18 新增重新部署脚本 `deploy.sh`
- 需求：用户自行运行即可用当前源码重新构建并重启 3000 端口的 EMA 服务。
- 实现：仓库根新增 `deploy.sh`（`bash deploy.sh` 交互确认，`bash deploy.sh --yes` 跳过确认，`--help` 查看用法）。
  - 从 `target/release/ema-config.db`（只读）读取 `web.host`/`web.port`（默认 `127.0.0.1:3000`），健康检查走 `GET /api/health`。
  - 先 `TMPDIR=<root>/target/tmp cargo build --release`（日志写 `target/tmp/deploy-build.log`），构建失败直接退出、不动旧服务。
  - 旧进程定位：`pid` 文件校验（进程存活、非僵尸、cmdline/exe 含 `ema` 且 cwd 为项目根或指向本项目 release 二进制、确实监听目标端口）；pid 文件失效时按 `ss -ltnp` 找监听端口的本项目 ema 进程；端口被非本项目进程占用则中止。只操作本项目/目标端口的进程，不影响 3100 等其它实例。
  - 停服：`kill -TERM` 最多等 10s，必要时 `KILL`，确认端口释放后 `nohup ./target/release/ema >> ema.log 2>&1 &` 并写 `pid`（日志改为追加，不截断旧日志）。
  - 启动后轮询 `/api/health` 最多 30s，校验监听 pid 与 `pid` 文件一致；失败时打印日志末尾。不执行任何 git 命令，不删除/覆盖 `target/release/ema.db`、`ema-config.db`。
- 验证：在 `target/tmp/deploytest`（复制二进制+改 `web.port=3199`，PATH 放伪 `cargo`）测试首次启动、重复部署（旧 pid 2541733 → 新 2541840）、构建失败（旧服务保持运行）三条路径均符合预期，测试实例与目录已清理；未触碰生产 3000（pid 2528227）与 3100（pid 2535925）。
### 2026-12-19 移除子代理 max_tokens/max_wall_clock_ms 预算参数
- 需求：`agent` 工具 `op=spawn` 去掉 `max_tokens` 与 `max_wall_clock_ms` 两个参数，子代理不再有 token 预算与墙钟预算（均不限制），与主运行一致。
- 实现：
  - `src/tools/args.rs`：`AgentArgs::Spawn` 删除 `max_tokens`、`max_wall_clock_ms` 字段及 doc 注释（`deny_unknown_fields` 使旧参数被拒绝）。
  - `src/tools/mod.rs`：删除 `RoleBudget` 结构体；`RoleFacade::spawn` 去掉 `budget` 参数。
  - `src/tools/agent.rs`：`Spawn` 分支去掉两字段解构与 `RoleBudget` 构造，直接调用 `facade.spawn(&task, wait.unwrap_or(false), ctx.cancel.clone(), spec)`；`description()` 删除 `max_tokens and max_wall_clock_ms`，`prompt_snippet()` 改为「provider/model/reasoning_effort/max_output_tokens/temperature」；`FakeFacade::spawn` 去掉 `_budget`。
  - `src/core/role.rs`：`spawn_inner` 去掉 `budget` 参数与 `opts.max_tokens/max_wall_clock_ms/limit_reason` 设置；`impl RoleFacade for RoleManager` 去掉 `budget`；测试 3 处 `RoleBudget::default()` 删除、import 去掉 `RoleBudget`；`BudgetExceeded`/`TimeLimit` 的 `RoleStatus` 映射与错误文案保留（历史数据库兼容）。
  - `src/core/run.rs`：`RunOptions` 删除 `max_tokens`/`max_wall_clock_ms`/`limit_reason`；删除墙钟 watcher（`parent_cancel`/`run_cancel`/`limit_hit`/`watcher`，保留 `opts.cancel` 原值）与 `over_tokens` 检查及 "sub-agent/run token budget exceeded" 分支；删除收尾的墙钟超限改写与 `watcher.abort()`；删除 `RunDeps.human_waiting` 字段、`run_agent` 的 `mut` 与相关初始化；更新墙钟预算/budget exhaustion 注释。
  - `src/core/tool_exec.rs`：删除 `HumanWaitGuard`、`let _waiting = ...`、测试 `Harness.human_waiting` 字段/初始化/断言及不再使用的 `AtomicUsize`/`Ordering` import。
  - `src/core/run_util.rs`：`RunOptions::new()` 删除三个字段初始化。
  - `src/http/mod.rs`：删除 `human_waiting` 初始化；更新 583 行注释为「主运行与子代理均不设墙钟上限」。
  - 未改模型单次调用 `max_tokens`（`src/llm/openai.rs`、`ChatParams`、`max_output_tokens`、`length` 重试逻辑）；未改 `src/config/resolve.rs`/`src/config/schema.rs` 中历史遗留键 `roles.max_wall_clock_ms`/`roles.max_tokens_per_run`。
- 验证：`grep -rn "max_wall_clock_ms\|RoleBudget\|human_waiting\|limit_reason\|over_tokens\|run_cancel\|limit_hit" src/` 仅剩 config 历史键与注释；`TMPDIR=/home/cc/ema/target/tmp cargo test --all-targets` 288 passed；`TMPDIR=/home/cc/ema/target/tmp cargo build --release` 成功；`cargo check --all-targets` 无 warning。
- 生产实例 `127.0.0.1:3000` 未由本 agent 重启或部署，需用户运行 `bash deploy.sh` 后生效。
