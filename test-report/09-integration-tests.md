# 09 集成与跨模块测试

## 1. WebSocket 集成套件（28/28 PASS）

覆盖：未认证 4401、hello/ping/subscribe、prompt ack(run_id)/流式/持久化、bash 工具链、toolbox、AI deny、ask 拒绝/允许、abort、abort 后继续、上游 500、steer、MCP toolbox/direct、子代理同步 spawn/list、压缩、分叉、after_seq 回放、未知会话错误、会话统计/审计/工具审计/LLM 调用记录。
证据：`evidence/ws_test_run.log`、`evidence/ws_results.json`。

关键断言：
- WS05/WS06：`ack.run_id` 存在，事件流 `run_start→turn_start→text_delta→turn_end→run_end(done)` 完整，DB 消息落库。
- WS09/WS10/WS11：策略 `deny` 不执行；`ask` 拒绝不执行、允许后执行；`policy_decision` 事件与工具结果一致。
- WS12/WS13：abort 后 `run_end reason=canceled`，新 prompt 在同一会话可正常完成。
- WS14：上游 500 产生错误 `run_end`，无挂起/进程泄漏。
- WS16/WS17：MCP `toolbox op=describe/call` 与直接 MCP 工具调用均成功，结果回传模型。
- WS20：达到压缩阈值触发压缩事件并继续完成。
- WS21：在用户消息处 fork 生成新会话，父/子消息边界正确。
- WS22：`after_seq` 回放不重复/不丢失已订阅事件。
- WS23：未知会话返回 `{type:error, code:'EMA_NOT_FOUND'}`。
- WS24–WS28：消息/统计/审计/工具审计/LLM 调用均可通过 API 查询并与 WS 运行对应。

## 2. 子代理跨模块场景

### 2.1 同步子代理与并发上限（PASS）
- 场景：`[agentmulti]` 单轮 4 次 `agent op=spawn wait=true`，模型 mock-model。
- 结果：3.32 s 完成；4 个 `tool_end` 中第 1 个 `ok=false output="session sub-agent limit reached (3)"`，其余 3 个 `ok=true`；3 个 `role_start` 对应 3 个 `role_end status=settled`；DB 3 条 `role_runs` settled、tokens 2616/个。
- 证据：`evidence/agentmulti_run.log`、`evidence/agentmulti_results.json`。
- 说明：`op=result` 早期“not found: role run”经复核为测试脚本空 run_id（正则未提取到）导致；使用真实 run_id 后 `op=result` 正常返回状态 JSON，非产品 Bug。

### 2.2 异步 detached 子代理（FAIL → BUG-001）
- 场景：`op=spawn task="[slow]" wait=false`；父 `run_end(done)` 0.06 s；同轮 `role_start→role_end(aborted)`；0.25/1.25/4.25 s `op=result` 均返回 `status:"aborted", report:"", tokens:0, turns:1`；DB role_runs `aborted, tokens 0`。
- 证据：`evidence/async_subagent_run.log`、`evidence/async_subagent_results.json`。
- 影响：异步子代理无法后台完成；详见 BUG-001。

## 3. MCP 取消/恢复跨模块场景（FAIL → BUG-002）

- 场景：会话 A 调 `mcp__mcp_test__slow`（30 s），0.04 s abort → 0.08 s `run_end canceled`；随后会话 B 调 `echo`，8.15 s 仍无 `tool_end/run_end`；等待 25 s 后同一 `echo` 0.04 s 成功。
- 资源：abort 后与恢复后线程 7、FD 20、子进程仍 1（PID 2517094）、RSS 22,441,984 B 不变。
- 证据：`evidence/mcp_abort_run.log`、`evidence/mcp_abort_results.json`。
- 结论：功能/并发缺陷（共享 stdio 队头阻塞），非资源泄漏；详见 BUG-002。

## 4. 备份/恢复端到端（PASS）

- `POST /api/db/backup` 返回 `ema-backup-<ts>.db` 与 `ema-backup-<ts>-config.db`；下载 200，大小 31,825,920 B + 98,304 B。
- 备份内行数 == 在线库：sessions 73、messages 1420、llm_calls 733、role_runs 13、provenance 94；`quick_check ok`；配置表 config 10 / mcp_servers 1 / prompt_segments 4 / skills 0 / proxies 0 / projects 1。
- 恢复至 `/tmp/ema-restore`（3102，改 `web.port`），启动就绪，登录 200，`/api/sessions` 5 条，`/api/sessions/{sid}/messages` 返回 50 条 list。
- SIGINT：退出码 0；生成 `ema.db.bak`（31,825,920 B）与 `ema-config.db.bak`（98,304 B），`quick_check ok`。
- `DELETE /api/db/backup/{name}` 200 `{"filename":...,"ok":true}`，无 `ema-backup-*` 残留。
- 证据：`evidence/backup_restore_run.log`、`evidence/backup_restore_results.json`。

## 5. 浏览器跨模块集成（PASS）

- 登录→WS 连接→聊天流式→Markdown/代码高亮→文件抽屉预览→Inspector→新建会话模态→工作区切换→WS 重连→泄漏检测全链路通过（B01–B20，21 项）。
- 浏览器泄漏补充（4 项）：模态/抽屉/Inspector 20 次循环、大历史会话渲染均通过。
- 证据：`evidence/browser_test_run.log`、`evidence/browser_results.json`、`evidence/browser_extra_leak_run.log`、`evidence/browser_extra_results.json`。

## 6. 并发/混合稳定性集成（PASS）

- 143.2 s 混合：351 API + 351 prompt + 7 MCP + 4 abort + 3 reconnect，0 错误；`quick_check` 双库 ok；`orphan_roles 0`、`bad_messages 0`。
- 证据：`evidence/stability_run3.log`、`evidence/stability3_results.json`。
- 历史 run1/run2 失败均为测试脚本问题（`sub()` 缺参、abort 共享主会话），已修正；不作为产品失败记录。
