# 05 Bug 报告

## 汇总

| 等级 | 数量 | Bug |
|---|---:|---|
| P0 | 0 | — |
| P1 | 0 | — |
| P2 | 2 | BUG-001、BUG-002 |
| P3 | 0 | — |
| 合计 | 2 | 另有 4 项静态/依赖待复核风险（NEEDS REVIEW，不计入 Bug 数，见文末） |

---

## BUG-001 异步子代理（wait:false）在父运行结束时被立即取消

1. **Bug ID**：BUG-001
2. **所属模块**：Agent / 子代理（`src/core/run.rs`、`src/core/role.rs`）
3. **问题标题**：`agent` 工具 `wait:false` 派发的异步子代理在父运行 `run_end(done)` 时被立即取消，无法后台完成
4. **严重等级**：P2
5. **问题类型**：功能缺陷 / 生命周期管理
6. **影响范围**：所有使用 `agent` 工具异步模式（`wait:false`）的会话；子代理返回 `dispatched` 后立即变为 `aborted`，`report` 为空、`tokens=0`；异步模式实际不可用；`max_per_session` 对异步运行的约束/统计也失去意义。同步 `wait:true` 子代理不受影响。
7. **前置条件**：已配置可用模型（mock-model）与 `policy.mode=ai_approval`（或允许 agent 工具）；`subagents.max_per_session ≥ 1`；会话已订阅 WS。
8. **复现步骤**：
   1. 登录并创建新会话，WS `subscribe`。
   2. 发送触发 `agent` 工具 `op=spawn, task="[slow]", wait=false` 的 prompt（mock LLM 按 `CALL{"name":"agent","arguments":{"op":"spawn","task":"[slow]","wait":false}}` 返回）。
   3. 观察 WS 事件：`role_start`、父 `run_end`、`role_end`；随后在 0.25 s / 1.25 s / 4.25 s 调用 `agent op=result run_id=<run_id>`。
   4. 查询 DB `role_runs` 行状态。
9. **预期结果**：父运行 `run_end(done)` 后，`wait:false` 子代理继续在后台执行；`op=result` 在运行中返回 `running`/非终态，完成后返回 `settled`/`done` 且 `report` 非空、`tokens>0`；只有显式 `op=abort` 或父运行被取消（cancel/error）才应中止子代理。
10. **实际结果**：父运行 0.06 s 内 `run_end reason=done`；同一轮 `role_start` 后立刻 `role_end status=aborted`；0.25/1.25/4.25 s 的 `op=result` 均返回：
    `{"error":null,"model":"mock-model","report":"","run_id":"f5aeaa80861bfe4d8c94ba38415566ad","status":"aborted","task":"[slow]","tokens":0,"turns":1}`
    DB `role_runs` 行为 `aborted, tokens=0, turns=1, report=''`。证据：`evidence/async_subagent_run.log`、`evidence/async_subagent_results.json`。
11. **复现成功率**：100%（专项脚本单次稳定复现；代码路径确定性触发）。
12. **根因分析**：`run_agent` 在结束时无条件执行 `roles.cancel_all().await`（`src/core/run.rs:903-907`：仅在非 Done 时 `opts.cancel.cancel()`，但 `cancel_all` 对 Done 也执行）；`RoleFacade::spawn_inner` 为每个子代理创建 `parent_cancel.child_token()` 并登记到 active map（`src/core/role.rs:157-160`），`cancel_all` 按会话祖先范围取消所有活动角色（`role.rs:546` 起）。因此父运行正常 `Done` 也被当作取消源，所有 detached 子代理被终止。现有单元测试 `parent_cancel_stops_child_bash_and_clears_active_map`（`role.rs:742`）与 `parent_cancel_stops_detached_running_child`（`role.rs:859`）固化了“父取消时停止 detached 子代理”的语义，但没有覆盖“父正常 Done 时 detached 应继续”。
13. **涉及文件**：`src/core/run.rs`、`src/core/role.rs`、`src/tools/agent.rs`
14. **涉及代码行**：
    - `src/core/run.rs:329-331`（`parent_cancel` / `run_cancel` 子 token）
    - `src/core/run.rs:898-908`（非 Done 才 cancel，但无条件 `roles.cancel_all().await`）
    - `src/core/role.rs:107, 157-160, 263-266, 302-306, 454-462, 546`
    - 单元测试：`src/core/role.rs:742`、`src/core/role.rs:859`
15. **修复建议**：
    - `run.rs` 仅在 `outcome.reason != Done` 或显式取消/错误时调用 `roles.cancel_all()`；正常 `Done` 不取消 detached 子代理。
    - 为 `wait:false` 子代理使用独立于父 `run_cancel` 的生命周期 token（或仅当父被用户取消/失败时传播取消），同时保留 `op=abort` 单独取消能力。
    - 明确 `run_end` 与 `role_end` 顺序契约：父 `run_end(done)` 不应等待 detached 子代理结束，但应保证后续 `role_end` 仍能推送/持久化。
    - 异步 spawn 也要计入 `max_per_session` 并补测试：父 Done 后 detached 仍 running→settled；父 abort 后 detached canceled。
16. **是否已回归验证**：否（仅记录，未修改产品代码，未修复）。

---

## BUG-002 MCP 取消慢工具调用后，同一 stdio 连接后续调用队头阻塞约 25–30 秒

1. **Bug ID**：BUG-002
2. **所属模块**：MCP（`src/mcp/mod.rs`）
3. **问题标题**：取消正在执行的 MCP stdio 慢工具调用后，同一 MCP 服务器上的后续调用被队头阻塞，挂起至慢调用完成/超时
4. **严重等级**：P2
5. **问题类型**：功能缺陷 / 取消、超时与连接复用
6. **影响范围**：共享同一 stdio MCP 服务器的所有会话/工具调用；用户 abort 慢工具后，紧接着的 `echo` 等快速调用在 8 s 内无响应（实际需等慢调用约 25–30 s 完成）；表现为前端工具一直“运行中”或 30 s 超时；不伴随线程/FD/子进程增长或崩溃，慢调用完成后自动恢复。
7. **前置条件**：已配置 stdio MCP 服务器（`mcp_test`，工具 `slow(seconds)` 与 `echo(text)`；测试 server 为单线程顺序处理）；工具策略允许 MCP 工具；WS 已订阅会话。
8. **复现步骤**：
   1. 会话 A 发送 prompt 触发 `CALL{"name":"mcp__mcp_test__slow","arguments":{"seconds":30}}`（或 `[mcpdirect]` 场景）。
   2. 收到 `tool_start mcp__mcp_test__slow` 后（约 0.04 s）发送 WS `abort`；观察 `tool_end ok=false` 与 `run_end reason=canceled`（0.08 s）。
   3. 立即在会话 B（新会话/新 WS）发送 `CALL{"name":"mcp__mcp_test__echo","arguments":{"text":"hi"}}`，等待 `tool_end`/`run_end` 最多 8 s。
   4. 等待 25 s 后在同一服务器再次执行 `echo`。
9. **预期结果**：取消应中止/隔离在途慢调用（发送 MCP 取消通知，或重建/隔离传输），后续 `echo` 在 1 s 内返回 `ECHO:...` 并完成 `run_end(done)`；至少应立即返回明确错误/超时，而不是无提示挂起。
10. **实际结果**：
    - 步骤 2：`tool_end ok=false`，`run_end reason=canceled`，耗时 0.08 s；之后线程 7、FD 20、子进程仍为 1 个（PID 2517094），RSS 22,441,984 不变。
    - 步骤 3：会话 B 在 0.04 s 出现 `policy_decision allow` 与 `tool_start mcp__mcp_test__echo`，但 8.15 s 内无 `tool_end`/`run_end`（`end: null`）。
    - 步骤 4：等待 25 s 后同一 `echo` 0.04 s 成功并 `run_end reason=done`。
    - 证据：`evidence/mcp_abort_run.log`、`evidence/mcp_abort_results.json`。
11. **复现成功率**：100%（专项脚本 1/1 确定性复现；`slow` 30 s 期间后续调用必阻塞）。
12. **根因分析**：
    - `McpClient::request_cancel` 在 stdio 分支通过 `tokio::select!` 等待 `wait_cancel(cancel)`；取消时直接 `return Err(McpError::Canceled)`，`PendingGuard` 仅从本地 `pending` map 移除 waiter，**未向 MCP 服务器发送 JSON-RPC `notifications/cancelled`**（`src/mcp/mod.rs:215-270`，取消分支 L258/L262）。
    - 每个 MCP 服务器复用单条 stdio 连接与单个 reader 任务；测试 MCP server 为单线程顺序循环，执行 `slow` 的 `time.sleep(30)` 时不读取 stdin，因此 EMA 随后写入的 `echo` 请求虽已发出，只能排在慢调用之后；客户端仅对 `rx` 等 30 s 超时（L263）。
    - 该问题不是资源泄漏（线程/FD/子进程不变），而是取消语义与共享传输隔离缺失导致的队头阻塞。
13. **涉及文件**：`src/mcp/mod.rs`（以及 `src/tools/mcp.rs` 工具取消路径）
14. **涉及代码行**：`src/mcp/mod.rs:215-270`（`request_cancel` 的 cancel/timeout 分支 L258、L262、L263）；`src/mcp/mod.rs:170-200`（单 reader/stdout 行读取）；`src/mcp/mod.rs:288-300`（`call_tool` 透传 cancel）
15. **修复建议**：
    - 取消时向服务器发送 MCP 标准 `notifications/cancelled`（携带被取消请求 id 与 reason），并保留短时间丢弃迟到响应。
    - 对 stdio 传输在取消后若存在未完成调用，提供隔离策略：按调用串行化并在 busy 时明确报错，或取消后重建连接/子进程以恢复服务；避免后续请求静默排队。
    - 增加集成测试：慢调用被 abort 后，同一服务器下一次调用应在短时间返回（或明确 `busy`/`canceled`），并验证迟到响应不会污染新请求。
16. **是否已回归验证**：否（仅记录，未修改产品代码，未修复）。

---

## 静态审计 / 依赖待复核项（NEEDS REVIEW，不计入 Bug 数）

| ID | 项目 | 证据/位置 | 说明与建议 |
|---|---|---|---|
| R-01 | 依赖漏洞公告 `libsqlite3-sys 0.35.0` | OSV：`RUSTSEC-2026-0459` / `CVE-2026-119375`；`Cargo.lock`；`evidence/osv_results.json`、`evidence/crates_list.json` | SQLite < 3.54.0 在打开具有不同页大小的同目录 `-wal` 文件时可能读取未初始化页缓存内存；修复版本 0.39.0。需要本地文件系统写入条件，未证明可远程利用；建议升级 `rusqlite`/`libsqlite3-sys` 并回归。 |
| R-02 | 双库备份/项目删除跨库非原子 | `src/http/routes/system.rs:347-368`；`src/store/project_repo.rs:104-139` | 备份对 `ema.db` 与 `ema-config.db` 分别执行 backup；项目删除先在配置库事务删 project/config/prompt，再在主库 `UPDATE sessions` 清引用。进程在两步间崩溃可能留下不一致；建议使用双库一致快照/启动修复校验或明确文档化窗口。 |
| R-03 | 静默忽略错误 | `src/main.rs:163`（保留清理）、`src/main.rs:187-192`（退出备份）、`src/store/mod.rs:625/634`（chmod 0700/0600） | `let _ =` 忽略失败；退出备份/权限设置失败无告警，可能让运维误以为备份成功或权限已收紧。建议记录错误日志并返回非零/诊断告警；全仓 `let _ =` 共 82 处，需逐项评估。 |
| R-04 | 会话 Cookie 未设置 `Secure` | `src/http/auth.rs:171-178` | 当前 `HttpOnly; SameSite=Lax; Path=/; Max-Age=...`；默认本地 HTTP 部署可工作，但在 HTTPS 反代场景下缺少 `Secure` 会允许同主机 HTTP 明文携带 Cookie。建议按 HTTPS/`X-Forwarded-Proto` 条件添加 `Secure`，并在文档说明。 |
