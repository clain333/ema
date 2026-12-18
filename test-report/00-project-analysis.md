# 00 项目分析（EMA v1.1.0）

- 项目路径：`/home/cc/ema`
- 测试日期：2026-12-18（UTC）
- 版本：EMA 1.1.0（`Cargo.toml`）
- 说明：仓库无 `.git`，无法给出 commit；本报告基于工作区源码与 `target/release/ema` 实测。

## 1. 架构概况

| 层次 | 技术/实现 |
|---|---|
| 后端语言/运行时 | Rust 2021，`rust-version = 1.83`，Tokio 异步运行时，`panic = "abort"`，LTO release |
| Web 框架 | axum 0.8.9（ws、multipart、macros），tower-http |
| 数据库 | SQLite（rusqlite 0.37 + tokio-rusqlite，`bundled`、`backup`、`limits`），WAL 模式 |
| 网络客户端 | reqwest 0.12.28（rustls，无 OpenSSL 依赖），`redirect::Policy::none()` |
| 前端 | 手写 DOM JS（无 React/Vue，无 package.json/node_modules），静态资源 `include_str!`/`include_bytes!` 嵌入二进制 |
| 单二进制 | `ema`；运行时读取同目录/数据目录的 `ema.db`、`ema-config.db`，以及 `web.port` 等配置 |
| 进程模型 | 单进程多线程 Tokio；工具子进程（bash/agent/MCP stdio）由子进程管理；panic abort |

### 1.1 后端模块

- `src/main.rs`：启动、单实例/端口检查、配置加载、每日保留策略 ticker、SIGINT/SIGTERM 优雅退出与退出备份。
- `src/http/`：路由、认证、同源中间件、安全头、错误映射、WebSocket 会话循环。
- `src/core/`：Agent 运行循环（`run.rs`）、角色/子代理（`role.rs`）、提示词组装、压缩、审批策略、执行器。
- `src/tools/`：bash、agent、toolbox、skill、MCP 工具适配。
- `src/mcp/`：stdio 与 Streamable HTTP MCP 客户端、JSON-RPC pending 表、协议版本协商。
- `src/policy/`：工具策略（allow/ask/deny/unrestricted）、命令元字符检测。
- `src/store/`：SQLite 访问层、迁移、会话/消息/LLM 调用/审计/角色/配置/项目/提示词/Skill/MCP/代理仓储、备份。
- `src/model/`：ID、消息、事件、配置、会话、WS 协议等数据模型。
- `src/net/`：HTTP 客户端构造、代理与 SSRF 辅助。

### 1.2 数据库设计

- 双库：`ema.db`（sessions、messages、llm_calls、provenance、role_runs）与 `ema-config.db`（config、proxies、projects、prompt_segments、skills、login_failures、login_blacklist、mcp_servers、mcp_tools）。
- 迁移：`src/store/migrate.rs`，schema_version 实测 64；WAL；外键（`messages.session_id ON DELETE CASCADE`、`sessions.parent_session_id ON DELETE SET NULL` 等）。
- 索引：`idx_messages_session`、`idx_messages_parent`、`idx_messages_kind`、`idx_llm_calls_session`、`idx_llm_calls_run`、`idx_llm_calls_cache`、`idx_prompt_segments`、`idx_role_parent`、`idx_prov_session`、`idx_login_blacklist_created`、`idx_sessions_archived_order`、`idx_sessions_pinned_order`、`idx_messages_session_kind_created`、`idx_llm_calls_session_run_turn`、`idx_provenance_session_call`。
- 保留策略：`storage.retention_days`（0 表示保留全部），每日 ticker 调 `prune_llm_calls`。
- 备份：手动 `POST /api/db/backup`（同时备份主库与配置库），下载/删除；退出时可选 `storage.shutdown_backup` 生成 `ema.db.bak`、`ema-config.db.bak`。

### 1.3 HTTP/WS 接口与前端

- 已注册路由定义 63 个（`src/http/routes/*.rs` + `src/http/mod.rs`），覆盖认证/配置/项目/会话/文件/模型/提示词/Skill/代理/MCP/备份/诊断/WS。
- WS 协议：`hello` → `hello(protocol:1)`，`ping`/`pong`，`subscribe`/`snapshot`，`prompt`/`ack(run_id)`，事件 `run_start/turn_start/text_delta/turn_end/tool_start/tool_end/policy_decision/steer_applied/role_start/role_end/compaction/run_end`，`abort`，`steer`，`approve`，事件 `after_seq` 回放；未认证 close 4401；`MAX_OPS_PER_SEC = 20` 超限 close 1008；文本 1 MiB / 二进制 8 MiB。
- 前端页面（hash 路由）：登录、工作区（`#/`）、会话聊天（`#/chat/:sid`）、工作区详情（`#/workspace/:pid`）、提示词、模型、技能、MCP、代理、设置，共 10 个页面；另有文件抽屉、Inspector、模态框等组件。

### 1.4 安全设计要点（详见 06-security-audit.md）

- 认证：PBKDF2-SHA256 密码哈希；`v1.<exp>.<pwd_ver>.<nonce>.<hmac>` 启动期 HMAC 会话令牌；Cookie `HttpOnly; SameSite=Lax; Path=/`（未设置 `Secure`）；登出撤销；登录失败限流与 IP 黑名单。
- 传输/浏览器：CSP、`X-Content-Type-Options`、`Referrer-Policy`；同源中间件（`Sec-Fetch-Site: cross-site` 或 Origin/Host 不一致拒绝非 GET/HEAD/OPTIONS）；WS 握手同样检查同源。
- 权限：API 中间件统一鉴权；项目级配置键限制；工具策略 allow/ask/deny/unrestricted；MCP 工具 effect 标注。
- 文件：路径归一化 + 禁止父组件/越界 + 符号链接防逃逸；上传限制 64 MiB/文件、256 MiB/总、8 文件；git 命令 10 s 超时。
- 网络：SSRF 阻断回环/私网/链路本地/整数 IP 等；禁用重定向；连接超时 30 s；模型列表 5 s / 2 MiB 限制。
- 代码安全：`#![forbid(unsafe_code)]`（`src/main.rs`、`src/lib.rs`）。

## 2. 测试环境

| 项 | 值 |
|---|---|
| 被测实例 | `/tmp/ema-verify/ema`，`http://127.0.0.1:3100`，独立数据目录 `/tmp/ema-verify` |
| 数据 | 全新初始化的 `ema.db` / `ema-config.db`；每个套件前用 `reset.sh` 重置（除回归/恢复专项） |
| 工作区 | `/tmp/ema-verify/ws`（及临时 `ws2`/`ws3`） |
| Mock LLM | `http://127.0.0.1:3101/v1`，`/tmp/ema-verify/mock_llm.py`；支持流式、工具指令 `CALL{...}`、`[mcpchain]`、`[mcpdirect]`、`[agentmulti]`、`[http500]`、`[slow]`、`[empty]`、`[think]`、`[length]`、`[vision]`、`DENYME`/`ASKME`、压缩摘要 |
| Mock MCP | `python3 /tmp/ema-test/mcp_server.py`（stdio，单线程顺序处理；工具 `echo`、`slow`） |
| 恢复实例 | `/tmp/ema-restore`，端口 3102，由备份恢复 |
| 生产实例 | `127.0.0.1:3000`（398 MB DB）未改动、未干扰 |
| 系统限制 | `/tmp` 为 1.7 GB tmpfs（测试期间可用约 500 MB），未复制生产库；根文件系统约 26 GB 可用 |

## 3. 测试工具

- Python 3 + `requests`、`websockets` 13.1、`playwright`（headless Chromium）、`psutil`。
- CDP：`Memory.getDOMCounters`、`HeapProfiler.collectGarbage`、`Performance.getMetrics`。
- SQLite CLI/Python `sqlite3`（只读检查、`quick_check`、行数统计）。
- `cargo test`、`cargo clippy --all-targets`。
- OSV REST API（`https://api.osv.dev/v1/querybatch`）做依赖漏洞查询（环境无 `cargo audit`）。
- 未使用 npm 前端构建（无 `package.json`）。

## 4. 测试范围与边界

- 覆盖：启动/配置/认证/API/WS/前端浏览器/文件/项目/会话/提示词/Skill/代理/MCP/备份恢复/子代理/工具策略/压缩/性能/资源泄漏/143 s 长时间稳定性/依赖漏洞/静态代码审计。
- 边界：真实外部 LLM 提供商、真实 HTTP/SSE MCP 服务、398 MB 生产库升级与大数据量性能、移动端/触摸/无障碍/多浏览器兼容未实测（见 11-coverage-report.md）。
- 未修改任何产品代码、生产数据库或生产配置；测试脚本与隔离实例均在 `/tmp/ema-verify`，证据在 `test-report/evidence/`。

## 5. 关键结论摘要

- 187 个已执行功能/集成/专项用例：185 PASS / 2 FAIL；另有 8 个未执行（NOT TESTED），无 BLOCKED。
- 发现 2 个 P2 功能缺陷（异步子代理被父运行结束立即取消；MCP 取消慢调用后同连接后续调用队头阻塞）；无 P0/P1。
- 246 个 Rust 单元测试全部通过；静态审计 20 项中 16 PASS / 4 NEEDS REVIEW；依赖扫描发现 1 条 `libsqlite3-sys 0.35.0` 安全公告（需复核，未证明可利用）。
- 结论：**有条件通过**（详见 FINAL-REPORT.md）。
