# EMA v1.1.0 最终测试报告

- 报告日期：2026-12-18（UTC）
- 被测版本：EMA 1.1.0（`/home/cc/ema`，无 `.git`）
- 详细分报告：`00-project-analysis.md` … `11-coverage-report.md`；原始证据：`evidence/`

---

## 1. 项目整体测试总结

### 1.1 项目架构概况

EMA 是 Rust 单二进制编码 Agent 平台：后端 axum 0.8.9 + Tokio，SQLite 双库（`ema.db` 业务数据、`ema-config.db` 配置数据，WAL、外键、15 个显式索引、schema_version 64），reqwest（rustls、禁重定向），rusqlite 0.37（bundled/backup/limits），`#![forbid(unsafe_code)]`、release `panic=abort` + LTO。前端为手写 DOM JS SPA（10 个页面），静态资源嵌入二进制，无 `package.json`/第三方构建链。进程模型为单进程多线程 + bash/MCP stdio 子进程；具备工具策略 allow/ask/deny/unrestricted、审批、SSRF/路径/上传防护、备份/退出备份、WS 协议（事件回放、限流、大小限制）。

### 1.2 测试范围

- 基础：启动/就绪/退出、认证、登录限流/黑名单、安全头、同源、静态资源/404。
- 配置/模型/LLM：配置读写/项目覆盖、Provider、模型发现、SSRF、压缩提示词、mock LLM 流式/工具/错误。
- 核心业务：会话/消息/草稿/统计/分叉/导出/审计/LLM 调用/角色、WS 协议、bash/toolbox/策略审批、abort/steer/错误恢复、子代理同步/异步/并发上限、上下文压缩、MCP stdio 管理/调用/取消。
- 扩展：文件/项目/工作区、路径穿越/符号链接、上传/下载、提示词/Skill、代理/网络、备份/恢复。
- 深度：并发、性能、内存/DOM/FD/线程/子进程泄漏、143.2 s 混合稳定性、依赖漏洞、静态代码审计。

### 1.3 测试环境

- 隔离实例：`/tmp/ema-verify/ema`，`http://127.0.0.1:3100`，全新初始化 DB，每次套件前重置；工作区 `/tmp/ema-verify/ws`。
- Mock LLM：`http://127.0.0.1:3101/v1`（流式、工具 CALL、`[mcpchain]`/`[mcpdirect]`/`[agentmulti]`/`[http500]`/`[slow]`/`[empty]`/`[think]`/`[length]`/`[vision]`、DENYME/ASKME、压缩摘要）。
- Mock MCP：`python3 /tmp/ema-test/mcp_server.py`（stdio，单线程顺序处理，工具 `echo`、`slow`）。
- 恢复实例：`/tmp/ema-restore`（3102，备份恢复副本）。
- 生产实例 `127.0.0.1:3000`（398 MB DB，PID 2510100）全程未触碰、未重启、未写入。
- 系统限制：`/tmp` 1.7 GB tmpfs（测试期可用约 500 MB），未复制生产库；根文件系统约 26 GB 可用。

### 1.4 使用的测试工具

Python 3（requests、websockets 13.1、playwright headless Chromium、psutil）、CDP（`Memory.getDOMCounters`、`HeapProfiler.collectGarbage`、`Performance.getMetrics`）、sqlite3、`cargo test`、`cargo clippy --all-targets`、OSV REST API（无 `cargo audit`）。

### 1.5 实际测试时间

2026-12-18（UTC），主要执行集中在约 09:00–10:05；包含 4 轮资源泄漏、143.2 s 混合稳定性、备份恢复、多次实例重置与浏览器 E2E。

### 1.6 测试完成情况

- 计划功能/集成/专项用例 195 项，执行 187 项（95.9%）：PASS 185、FAIL 2、BLOCKED 0、NOT TESTED 8（4 个功能点 + 4 个次要 API 路由）。
- 功能点 40：已测试 36（34 PASS / 2 FAIL），未测试 4（90.0%）。
- 另：`cargo test` 246/246 PASS；静态审计 20 项 = 16 PASS / 4 NEEDS REVIEW；依赖扫描 254 包命中 1 条公告。
- 未修改任何产品代码/配置/生产数据库。

### 1.7 整体质量评价

核心功能、安全边界、持久化、备份恢复、性能与长时间资源稳定性整体良好，无 P0/P1；发现 2 个 P2 功能缺陷（异步子代理生命周期、MCP 取消后队头阻塞）及 4 项待复核风险（依赖公告、双库非原子、静默忽略错误、Cookie 缺 Secure）。真实外部 LLM/HTTP MCP/生产库规模/移动端未实测，结论附带条件。

---

## 2. 测试统计

| 指标 | 数量 |
|---|---:|
| 功能点总数 | 40 |
| 已测试功能点 | 36 |
| 未测试功能点 | 4 |
| 测试用例总数 | 195 |
| PASS | 185 |
| FAIL | 2 |
| BLOCKED | 0 |
| NOT TESTED | 8 |
| 发现 Bug | 2 |
| P0 | 0 |
| P1 | 0 |
| P2 | 2 |
| P3 | 0 |

补充：已执行用例通过率 185/187 = 98.9%；功能点覆盖率 36/40 = 90.0%；Rust 单元测试 246 PASS / 0 FAIL；静态审计 16 PASS / 4 NEEDS REVIEW（不计入 Bug 数）。

---

## 3. 模块测试结果

| 模块 | 测试范围 | 计划/执行 | PASS | FAIL | BLOCKED | NOT TESTED | 发现的问题 | 尚未验证 |
|---|---|---:|---:|---:|---:|---:|---|---|
| A 基础/认证/安全 | 启动、认证、登录限流、鉴权、安全头、同源、静态资源/404 | 28 / 26 | 26 | 0 | 0 | 2 | Cookie 无 Secure（R-04） | DELETE 密码、清空黑名单路由（NT-05/06） |
| B 配置/模型/LLM | 配置读写/校验/覆盖、Provider、模型发现、SSRF、压缩提示词 | 16 / 15 | 15 | 0 | 0 | 1 | 无 | 真实外部 LLM 联调（NT-01） |
| C 会话/消息/审计 | 会话 CRUD/草稿/统计/分叉/导出/审计/LLM 调用/角色 | 23 / 21 | 21 | 0 | 0 | 2 | 无 | DELETE 会话、工具审计单条详情（NT-07/08） |
| D Agent/工具/WS/子代理 | WS、流式、工具链、审批、abort/steer、同步/异步子代理、并发上限 | 28 / 28 | 27 | 1 | 0 | 0 | **BUG-001** 异步子代理被立即取消（P2） | — |
| E 文件/工作区/项目 | 项目 CRUD/清空、文件浏览/读写/上传/下载/重命名/删除/diff、穿越与符号链接 | 27 / 27 | 27 | 0 | 0 | 0 | 无 | — |
| F 提示词/Skill | 提示词 CRUD/校验/预览/排序、项目继承/清除/重置、Skill CRUD/重名 | 19 / 19 | 19 | 0 | 0 | 0 | 无 | — |
| G MCP | stdio 管理、工具发现/调用、effect、取消/超时/恢复 | 13 / 12 | 11 | 1 | 0 | 1 | **BUG-002** 取消后队头阻塞（P2） | HTTP/SSE MCP 实连（NT-02） |
| H 代理/网络 | 代理 CRUD/脱敏/测试、SSRF、网络客户端限制 | 6 / 6 | 6 | 0 | 0 | 0 | 无 | — |
| I 数据库/备份/稳定性 | 迁移/quick_check、备份/下载/删除/恢复/SIGINT、保留策略、泄漏、长稳 | 9 / 8 | 8 | 0 | 0 | 1 | 双库非原子（R-02）、静默错误（R-03） | 398 MB 生产库升级/规模性能（NT-03） |
| J 前端 UI | 登录/路由/聊天/流式/Markdown/Inspector/文件抽屉/模态/重连/泄漏/大历史 | 26 / 25 | 25 | 0 | 0 | 1 | 无 | 移动端/触摸/无障碍/多浏览器（NT-04） |
| **合计** | | **195 / 187** | **185** | **2** | **0** | **8** | 2 个 P2 | 4 功能点 + 4 次要路由 |

---

## 4. 安全审计报告

| 审计域 | 结论与关键证据 |
|---|---|
| 认证安全 | PBKDF2-SHA256、HMAC 会话 token、登出撤销、失败限流/IP 黑名单；A02–A10/A13–A18 通过；无默认密码。**R-04**：Cookie 未设 `Secure`（`src/http/auth.rs:171-178`）。 |
| 权限安全 | API 统一鉴权；项目级配置键限制（CF05）；角色归属校验；工具 allow/ask/deny；未发现越权/鉴权绕过。 |
| Shell 执行安全 | 策略 allow/deny/ask 动态验证（WS07/09/10/11）；进程组终止/无孤儿；策略模块自述“guard against mistakes, not a security boundary”，unrestricted 非沙箱。 |
| 路径安全 | 归一化/禁父组件/符号链接防逃逸；FI05 4 变体、FI08、FI12、S03、BK03 全部 403/阻止；内部符号链接与删除不删目标通过。 |
| MCP 安全 | `env_clear()`、`kill_on_drop(true)`、effect 标注、策略审批；WS16/17/MC01–06/EX09–11 通过；**BUG-002** 取消后队头阻塞；HTTP MCP 实连未测。 |
| Skill 安全 | CRUD/重名拒绝（SK01–06）与导入校验单元测试通过；未发现直接命令执行；提示注入属模型输入风险。 |
| SSRF 防护 | CF12/CF13（169.254.169.254、整数 IP）、PX05 拦截；禁重定向、30 s 连接超时、模型列表 5 s/2 MiB；DNS rebinding/IPv6 映射未专项测试。 |
| 文件系统安全 | 上传 64 MiB/文件、256 MiB/总、8 文件；文件名净化；git 10 s 超时；数据目录 0700/DB 0600（chmod 失败被忽略，R-03）。 |
| WebSocket 安全 | 握手 Origin/Host + `Sec-Fetch-Site` 校验；未认证 4401；文本 1 MiB/二进制 8 MiB/20 ops/s；未知会话 `EMA_NOT_FOUND`；WS01–28、B15/B16 通过。 |
| 敏感信息保护 | 配置/代理 API 掩码 api_key/password_hash/密码；诊断需鉴权；CSP/esc/Markdown 链接白名单、无 eval；B20 无预期 console/page 错误。 |
| 依赖漏洞 | 254 包 OSV 查询：1 条 `libsqlite3-sys 0.35.0` → RUSTSEC-2026-0459 / CVE-2026-119375（需本地 WAL 条件，未证明可利用；修复 0.39.0）→ **R-01**。 |

静态审计 20 项：16 PASS / 4 NEEDS REVIEW（R-01–R-04）/ 0 FAIL。安全类别覆盖 10/10。

---

## 5. 性能和资源报告

- **前端**：B01–B20 全部通过；大历史会话（120 DB 消息）渲染 50 条 `.msg` 1205.4 ms、3581 节点/81 监听器；模态/抽屉/Inspector 各 20 次开关节点 2562→2563、监听器 63 不变；快速切换会话瞬时 pending ≤20，20 s 后 DOM/监听器回落，JS 堆增量约 0.46 MB（<8 MB）。
- **API**：顺序 200 请求 0 错误，p50 2.45 ms / p95 3.58 / p99 3.88 / max 3.94 ms；8 并发 320 请求 0 错误，622.6 rps，p50 11.43 / p95 25.53 / p99 35.35 / max 46.98 ms。
- **文件/DB**：5 MB 上传 22.01 ms、下载 69.18 ms；1000 条目目录 32.32 ms；60 条历史拉取 6.94 ms；带 60 条历史 prompt p50 19.91 ms；双库备份 31,825,920 B + 98,304 B，`quick_check ok`。
- **Agent**：WS 20 顺序 prompt p50 2.49 ms、首 delta p50 1.86 ms；200 KB 工具结果 57.75 ms；MCP 5 调用 p50 43.4 ms；同步子代理 3 次 p50 4.04 ms；`[agentmulti]` 第 4 个被限流拒绝、3 个 settled（3.32 s）；5 并发 WS 会话 0 错误。
- **CPU**：稳定性采样 0–25.4% 单核百分比波动，无持续满载；结束回落。
- **内存**：基线 RSS 15.05 MiB；泄漏 4 轮 21.59→22.36 MB（+0.73 MiB）；143 s 稳定性 38.68→39.53 MiB（+0.85 MiB），DB 同期增长约 16 MB。
- **FD/线程/子进程**：泄漏 4 轮 FD 20、线程 7、子进程 1 恒定；稳定性线程 7、FD 20–22（MCP 期 22，结束 20）、子进程 1；`orphan_roles 0`。
- **长时间稳定性**：143.2 s，351 API + 351 prompt + 7 MCP + 4 abort + 3 reconnect，**0 错误**；`ema.db`/`ema-config.db` `quick_check ok`；`bad_messages 0`、`orphan_roles 0`、schema_version 64、sessions 87。

---

## 6. Bug 汇总

### P0（0）
无。

### P1（0）
无。

### P2（2）

#### BUG-001 异步子代理（wait:false）在父运行结束时被立即取消

1. **Bug ID**：BUG-001
2. **所属模块**：Agent / 子代理
3. **问题标题**：`agent` 工具 `wait:false` 异步子代理在父运行 `run_end(done)` 时被立即取消
4. **严重等级**：P2
5. **问题类型**：功能缺陷 / 生命周期管理
6. **影响范围**：所有 `wait:false` 异步子代理；返回 dispatched 后立即 aborted、report 空、tokens 0；异步模式不可用；同步 `wait:true` 不受影响
7. **前置条件**：可用模型（mock-model）、策略允许 agent 工具、`subagents.max_per_session ≥ 1`、WS 已订阅
8. **复现步骤**：新会话发送触发 `agent op=spawn task="[slow]" wait=false` 的 prompt → 观察 `role_start`/`run_end`/`role_end` → 0.25/1.25/4.25 s 调 `agent op=result run_id=<id>` → 查 `role_runs`
9. **预期结果**：父 `run_end(done)` 后子代理继续后台执行；`op=result` 运行中返回 running，完成后 settled 且 report 非空；仅显式 abort 或父取消/失败才中止
10. **实际结果**：父 0.06 s `run_end done`；同轮 `role_end aborted`；`op=result` 均返回 `{"error":null,"model":"mock-model","report":"","run_id":"f5aeaa80861bfe4d8c94ba38415566ad","status":"aborted","task":"[slow]","tokens":0,"turns":1}`；DB `aborted, tokens=0, turns=1, report=''`（`evidence/async_subagent_run.log`）
11. **复现成功率**：100%
12. **根因分析**：`run_agent` 结束时无条件 `roles.cancel_all().await`（`run.rs:903-907`），`spawn_inner` 为子代理创建 `parent_cancel.child_token()` 并登记 active map（`role.rs:157-160`），`cancel_all` 取消所有活动角色（`role.rs:546` 起），故父 Done 也中止 detached 子代理；现有单元测试只覆盖父取消停止 detached，未覆盖父 Done 继续
13. **涉及文件**：`src/core/run.rs`、`src/core/role.rs`、`src/tools/agent.rs`
14. **涉及代码行**：`src/core/run.rs:329-331`、`src/core/run.rs:898-908`；`src/core/role.rs:107, 157-160, 263-266, 302-306, 454-462, 546`；测试 `role.rs:742, 859`
15. **修复建议**：仅非 Done/显式取消时 `cancel_all`；异步子代理使用独立于父 run token 的生命周期（仅父取消/失败传播）；明确 run_end/role_end 顺序；异步 spawn 计入 `max_per_session`；补父 Done 后 detached 继续与父 abort 后取消测试
16. **是否已回归验证**：否（未修改产品代码，未修复）

#### BUG-002 MCP 取消慢工具调用后同一 stdio 连接后续调用队头阻塞约 25–30 秒

1. **Bug ID**：BUG-002
2. **所属模块**：MCP
3. **问题标题**：取消 MCP stdio 慢工具调用后，同一服务器后续调用被队头阻塞
4. **严重等级**：P2
5. **问题类型**：功能缺陷 / 取消、超时与连接复用
6. **影响范围**：共享同一 stdio MCP 服务器的所有会话/调用；abort 慢工具后快速调用挂起至慢调用完成/30 s 超时；无线程/FD/子进程增长，慢调用完成后恢复
7. **前置条件**：stdio MCP 服务器（`mcp_test`：`slow` 睡眠、`echo`；测试 server 单线程顺序处理）、策略允许、WS 订阅
8. **复现步骤**：会话 A 触发 `CALL mcp__mcp_test__slow {"seconds":30}` → 0.04 s 发 `abort`，观察 `tool_end ok=false`/`run_end canceled` → 立即会话 B 调 `echo`，等待 ≤8 s → 等 25 s 后再调 `echo`
9. **预期结果**：取消应中止/隔离在途慢调用；后续 `echo` 1 s 内返回 `ECHO:...` 并 `run_end(done)`；至少立即返回明确错误/超时
10. **实际结果**：abort 0.08 s 生效；随后 `echo` 0.04 s 出现 `tool_start`，8.15 s 无 `tool_end/run_end`（`end:null`）；等 25 s 后同一 `echo` 0.04 s 成功；abort 后/恢复后线程 7、FD 20、子进程 1（PID 2517094）、RSS 22,441,984 B 不变（`evidence/mcp_abort_run.log`）
11. **复现成功率**：100%
12. **根因分析**：`request_cancel` stdio 分支取消时直接返回 `Canceled`（`src/mcp/mod.rs:258/262`），`PendingGuard` 仅移除本地 waiter，未发送 MCP `notifications/cancelled`；共享单条 stdio 连接 + 单 reader，测试 server 单线程睡眠时不读 stdin，导致后续 `echo` 排队至慢调用完成；客户端仅在 L263 等 30 s 超时
13. **涉及文件**：`src/mcp/mod.rs`、`src/tools/mcp.rs`
14. **涉及代码行**：`src/mcp/mod.rs:215-270`（取消 L258/262、超时 L263）、`170-200`（reader）、`288-300`（call_tool 透传 cancel）
15. **修复建议**：取消时发送 `notifications/cancelled` 并丢弃迟到响应；取消后在途调用占用连接时明确 busy/重建连接/子进程以恢复；补“abort 慢调用后下一次调用快速返回”的集成测试
16. **是否已回归验证**：否（未修改产品代码，未修复）

### P3（0）
无。

### 静态审计/依赖待复核项（NEEDS REVIEW，不计入 Bug 数）

| ID | 内容 | 位置/证据 | 建议 |
|---|---|---|---|
| R-01 | `libsqlite3-sys 0.35.0` RUSTSEC-2026-0459 / CVE-2026-119375（SQLite <3.54.0 页缓存未初始化读；需本地 WAL 条件，未证明可利用；修复 0.39.0） | `Cargo.lock`、`evidence/osv_results.json` | 升级 rusqlite/libsqlite3-sys 并回归 |
| R-02 | 双库备份/项目删除跨库非原子（备份分别两次；项目删除先配置库事务后主库 update sessions） | `src/http/routes/system.rs:347-368`、`src/store/project_repo.rs:104-139` | 一致快照/启动校验/文档化窗口 |
| R-03 | 静默忽略错误（退出备份、保留清理、chmod 0700/0600 等 `let _ =`，全仓 82 处） | `src/main.rs:163, 187-192`、`src/store/mod.rs:625/634` | 记录日志/诊断告警，审计 `let _ =` |
| R-04 | Cookie 未设置 `Secure` | `src/http/auth.rs:171-178` | HTTPS/反代场景条件加 `Secure` 并文档说明 |

---

## 7. 未完成测试

### 7.1 未测试功能

- B4 真实外部 LLM 提供商端到端联调（限流/重试/兼容性/真实流式/工具调用）。
- G3 HTTP/SSE MCP 传输实连（认证头、流式响应、TLS、取消）。
- I4 398 MB 生产数据库升级/迁移耗时/大数据量查询与备份性能。
- J5 移动端/触摸/小屏响应式、无障碍（键盘/读屏/对比度）、真实多浏览器（Firefox/Safari/Edge）。

### 7.2 无法测试/缺少环境

- 无真实外部 LLM API 密钥/服务；无法验证外部模型兼容性、真实网络延迟、上游限流/重试。
- 无真实 HTTP MCP 服务；HTTP/SSE 分支仅静态审读与单元测试。
- 不复制/触碰 398 MB 生产库，无法验证生产数据迁移/规模性能与旧版本升级路径。
- 无移动设备/触摸/读屏环境；仅 headless Chromium 桌面视口。

### 7.3 缺少的测试工具

- `cargo audit` 未安装，依赖漏洞改用 OSV REST API 查询（已记录方法/结果）。
- 无前端自动化构建/依赖审计链（项目无 `package.json`）；无覆盖率工具（llvm-cov/istanbul）生成行级覆盖率；当前覆盖率为功能/路由/页面/流程口径。

### 7.4 需要人工参与

- 移动端/触摸/无障碍可用性评估、视觉设计/交互体验评审、真实用户对审批提示/错误提示的可理解性评估。
- 安全渗透/红队（SSRF DNS rebinding、IPv6 映射、真实恶意 MCP/Skill、长时 fuzz）需人工/专用工具。

### 7.5 需要真实 LLM 或 MCP 服务才能验证

- 真实 LLM 多提供商/多模型工具调用、视觉输入、上下文窗口压缩、流式断线重试、token 计费/usage。
- 真实 HTTP/SSE MCP 服务器（认证头、SSE 多事件、取消通知、网络异常/超时）。
- 外部代理/真实网络目标的代理连通与 SSRF 边界。

### 7.6 未直接动态覆盖的次要 API 路由（4 项）

`DELETE /api/auth/password`、`DELETE /api/auth/blacklist`、`DELETE /api/sessions/{id}`（删除逻辑经项目清空间接覆盖）、`GET /api/sessions/{id}/tool-audit/call/{call_id}`；均静态审读，动态标记 NOT TESTED。

---

## 8. 修复优先级建议

| 优先级 | 项 | 理由 | 建议动作 |
|---:|---|---|---|
| 1 | BUG-001 异步子代理 | 功能确定性失效，根因集中、修复成本低，影响所有 `wait:false` 用户 | 修改 `run.rs`/`role.rs` 生命周期，补单测/集成测试后回归 |
| 2 | BUG-002 MCP 取消队头阻塞 | 影响所有 stdio MCP 用户的取消体验/可用性；根因明确但需设计取消/连接隔离 | 发送 `notifications/cancelled` + busy/重连策略 + 集成测试 |
| 3 | R-03 / R-04 安全加固 | 低修复成本、安全卫生；退出备份/chmod 静默失败与 Cookie Secure | 记录/告警错误；HTTPS 场景加 Secure；回归备份/权限/登录 |
| 4 | R-01 依赖升级 | 安全公告需本地条件，未证明可利用；升级可能带来兼容回归 | 升级 `rusqlite`/`libsqlite3-sys` 至修复版，跑 246 单测 + 备份/恢复/长稳回归 |
| 5 | R-02 双库一致性 | 架构级，影响窗口小但备份/删除跨库 | 设计一致快照/启动校验/双库事务边界，补故障注入测试 |
| 6 | 未测项补测 | 真实 LLM/HTTP MCP/生产库/移动端影响发布信心 | 在预发布环境用真实服务/生产库副本/移动设备补测 |

依赖关系：BUG-001 与 BUG-002 独立，可并行；R-01 升级后需回归 BUG-002 相关 MCP 与备份测试；R-02 设计应结合 R-03 错误处理一起做。

---

## 9. 最终测试结论

**有条件通过**

理由：核心功能、认证/权限/路径/SSRF/WS 安全、持久化、备份恢复、性能与 143 s 资源稳定性整体通过，未发现 P0/P1 或已确认严重安全风险；但存在 2 个 P2 功能缺陷（BUG-001 异步子代理、BUG-002 MCP 取消后队头阻塞）及 4 项待复核风险（R-01 依赖公告、R-02 双库非原子、R-03 静默忽略错误、R-04 Cookie 缺 Secure），且真实外部 LLM、HTTP MCP、398 MB 生产库规模、移动端/无障碍 4 个功能点未实测。

通过条件：
1. 修复 BUG-001、BUG-002 并完成回归测试（含异步子代理继续执行、MCP 取消后快速恢复）。
2. 处理 R-01（升级依赖并回归）与 R-03/R-04（错误告警、Cookie Secure）；评估 R-02 双库一致性方案。
3. 在预发布环境补测真实外部 LLM、真实 HTTP/SSE MCP、生产库副本升级/规模性能与移动端/无障碍兼容性。
