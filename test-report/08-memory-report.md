# 08 内存与资源泄漏报告

> 证据：`evidence/resource_leak_run.log`、`evidence/leak_results.json`、`evidence/browser_extra_leak_run.log`、`evidence/browser_extra_results.json`、`evidence/stability_run3.log`、`evidence/stability3_results.json`。

## 1. 服务端资源泄漏（4 轮）

| 轮次 | RSS | 线程 | FD | 子进程 | orphan_roles | DB 行数（sessions/messages/llm_calls/provenance/role_runs） |
|---|---:|---:|---:|---:|---:|---|
| 起始 | 21,594,112 B | 7 | 20 | 1 | 0 | 24 / 281 / 149 / 39 / 4 |
| 结束 | 22,355,968 B | 7 | 20 | 1 | 0 | 48 / 441 / 229 / 55 / 4 |

- RSS 净增 +761,856 B（约 +0.73 MiB），与 DB 数据增长及缓存相符，无持续线性泄漏。
- 线程 7 恒定；FD 20 恒定（file 9 / anon 4 / socket 5 / pipe 2）；TCP established 1；子进程 1（MCP `python3 /tmp/ema-test/mcp_server.py`，PID 2517094，睡眠中）；每轮 `orphan_roles=0`。
- role_runs 恒为 4 条 `settled`，无未终结角色累积。

## 2. 长时间稳定性内存趋势（143.2 s）

- RSS 40,558,592 → 41,451,520 B（+892,928 B ≈ +0.85 MiB）；期间 351 prompt + 351 API + 7 MCP + 4 abort + 3 reconnect，0 错误。
- 线程全程 7；FD 20–22（MCP 连接期 22，结束 20）；子进程 1；RSS 采样最大 41,451,520 B，无尖峰/回落异常。
- 结束 `quick_check`：`ema.db ok`、`ema-config.db ok`；`orphan_roles 0`、`bad_messages 0`。

## 3. 浏览器 DOM/监听器/定时器/堆

| 场景 | 结果 |
|---|---|
| 快速切换会话 10 轮 | 瞬时 pending ≤20；DOM 节点随当前会话历史瞬时增长，20 s 超时后回落；B18 通过（settled 节点差 <150、pending=0） |
| JS 堆 | B18b 增量约 0.46 MB（断言 <8 MB），无持续增长 |
| 模态框 20 次开关 | 节点 2562→2563；监听器 63 不变；`modal-root` 残留 0 |
| 文件抽屉 20 次开关 | `.drawer-overlay` 残留 0；节点/监听器稳定 |
| Inspector 20 次开关 | 节点/监听器稳定 |
| 大历史会话（120 DB 消息） | 渲染 50 条 `.msg`，1205.4 ms，3581 节点，81 监听器；无崩溃 |
| 离开聊天 + 关闭 WS | 定时器 intervals=1、timeouts=0（B19） |

### 3.1 B17 观察说明

B17 首次失败为测试期望问题：快速切换会话会为每个 chat mount 留下 2 个 WS `pending` 请求，其 20 s `setTimeout` 持有 DOM 引用；这是设计内瞬时行为，不是泄漏。基线（等待 22 s 后）471 节点/39 监听器 → 10 次切换 4721/219、pending 20 → 22 s 后回到 471/39、pending 0；`WeakRef(.chat-view)` 可回收，堆快照仅 25 个 detached 节点来自 DevTools console。B17 断言已改为“pending ≤20 且监听器增量有界”，并由 B18 验证回落。

## 4. 子进程/角色/数据库完整性

- 资源泄漏 4 轮与稳定性 143 s 中，MCP 子进程数恒 1；abort 慢 MCP 调用后子进程仍存活（共享连接设计，见 BUG-002 行为说明），无僵尸进程。
- 稳定性结束 `orphan_roles 0`；`bad_messages 0`；DB `quick_check` 双库 ok。
- 备份/恢复测试生成 `.bak` 并校验 `quick_check ok`。

## 5. 结论

- 服务端：未发现内存、线程、FD、子进程或 SQLite 完整性泄漏；RSS 增长有界（+0.73～0.85 MiB）且与数据量相符。
- 前端：未发现 DOM/监听器/定时器/堆持续泄漏；瞬时 pending 与 20 s 超时行为已量化并验证回落。
- 异常项：MCP 取消后的队头阻塞属功能/并发缺陷（BUG-002），不是资源泄漏。
