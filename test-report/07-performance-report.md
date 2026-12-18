# 07 性能与资源报告

> 原则：先取基线，再对比；不设任意绝对通过阈值；所有数据来自隔离实例 3100 + mock LLM 3101。
> 证据：`evidence/perf_test_run.log`、`evidence/perf_results.json`、`evidence/resource_leak_run.log`、`evidence/leak_results.json`、`evidence/stability_run3.log`、`evidence/stability3_results.json`、`evidence/browser_extra_leak_run.log`。

## 1. 前端页面加载与渲染表现

- 桌面 headless Chromium 登录/路由/主要页面渲染：B01–B20 全部通过；页面加载/导航等待约 0.6–0.8 s 内可交互（脚本 wait 设定，不是硬性阈值）。
- 大历史会话：DB 120 条消息，渲染 50 条 `.msg` 用时 **1205.4 ms**，DOM 3581 节点、81 监听器；可正常滚动/渲染，无崩溃。
- 快速切换会话 10 轮：瞬时 pending WS 请求 20、DOM 节点短暂增加（基线 3802 → 14252，含大历史会话内容）；等待 20 s 后 pending 归零、DOM/监听器回落（B18 PASS）；B18b JS 堆增量 < 8 MB 上限（实测约 0.46 MB），无真实泄漏。
- 模态框/文件抽屉/Inspector 各 20 次开关：节点 2562→2563，监听器 63 不变，overlay 残留 0。

## 2. API 响应表现

| 场景 | 请求数 | 结果 | p50 | p95 | p99 | max |
|---|---:|---|---:|---:|---:|---:|
| 顺序 API（本地） | 200 | 0 错误 | 2.45 ms | 3.58 ms | 3.88 ms | 3.94 ms |
| 并发 API（8 workers） | 320 | 0 错误，622.6 rps | 11.43 ms | 25.53 ms | 35.35 ms | 46.98 ms |

- 5 MB 文件上传：200，22.01 ms；下载：200，69.18 ms，内容长度/校验一致。
- 1000 条目目录列表：32.32 ms。
- 备份：主库 31,825,920 B + 配置库 98,304 B，下载/恢复校验通过（未单独计时）。

## 3. 数据库性能

- 60 条消息历史拉取：6.94 ms；携带 60 条历史的 prompt 响应 p50 ≈ 19.91 ms。
- 143 s 稳定性期间 DB 总大小 46.8 → 63.0 MB（sessions 87、messages/llm_calls 线性增长）；双库 `quick_check ok`，`schema_version 64`，`orphan_roles 0`，`bad_messages 0`。
- 索引/外键/事务静态核查通过（见 00/06）；未测试 398 MB 生产库规模性能（NT-03）。

## 4. Agent 执行性能

- WS 20 次顺序 prompt：p50 **2.49 ms**，首个 `text_delta` p50 **1.86 ms**（mock LLM 本地回环）。
- 大工具结果：`cat large.txt`（约 200 KB → 输出 65,561 字符）完成 **57.75 ms**，`tool_end ok=true`。
- abort 慢运行 + 上游 `[http500]`：均正确进入 `run_end`（canceled/error），无挂起；错误信息回传。
- MCP 5 次调用：0 错误，p50 43.4 ms（慢调用取消异常见 BUG-002）。
- 子代理 3 次同步 spawn：0 错误，p50 4.04 ms；`[agentmulti]` 4 次 spawn 中第 4 次被限流拒绝（`session sub-agent limit reached (3)`），3 个 settled，总耗时 3.32 s。
- 5 个并发 WS 会话同时运行：0 错误，总 wall 0.05 s。

## 5. 并发性能

- API 8 并发 320 请求：622.6 rps，0 错误，p99 35.35 ms。
- 5 并发 WS 会话：0 错误；WS 服务端限流 `MAX_OPS_PER_SEC=20`，测试按 0.08 s 间隔发送，未触发 1008。
- 长稳期间 3 次 WS 重连 + 4 次 abort + 351 prompt + 351 API 并发混合：0 错误。

## 6. CPU 使用情况

- 资源泄漏 4 轮与 143 s 稳定性采样：进程 CPU 随测试节奏波动（稳定性采样 0–25.4% 单核百分比），无持续满载/失控；空闲/结束阶段回落。无 CPU 泄漏迹象。

## 7. 内存使用情况

- 基线 RSS（全新实例）15,777,792 B（约 15.05 MiB）；经过多套件后约 21.59 MiB。
- 资源泄漏 4 轮：RSS 21,594,112 → 22,355,968 B（**+761,856 B ≈ +0.73 MiB**），期间 DB 行数线性增长（sessions 24→48、messages 281→441、llm_calls 149→229、provenance 39→55、role_runs 恒定 4 settled），RSS 增长有界。
- 143 s 稳定性：RSS 40,558,592 → 41,451,520 B（38.68 → 39.53 MiB，**+0.85 MiB**），同期 DB 增长约 16 MB；无 OOM/崩溃。
- 浏览器：B18b JS 堆增量约 0.46 MB（< 8 MB 断言上限）；CDP 无持续 detached DOM 增长。

## 8. 文件描述符

- 基线 21 FD（file 9 / anon 4 / socket 5 / pipe 2 等）；资源泄漏 4 轮恒定 **20 FD**；143 s 稳定性 20–22（MCP 连接期 22，结束回落到 20）；无 FD 泄漏。
- 1 个 MCP 子进程（PID 2517094，stdio）全程稳定；无僵尸/孤儿进程。

## 9. 线程与子进程

- 线程数：资源泄漏/稳定性均为 **7 恒定**（稳定性 run3 全程 7；run2 曾因重连瞬时 7–11，回落后稳定）；无线程泄漏。
- 子进程：1 个 MCP stdio 子进程恒定；`orphan_roles 0` 每次采样；bash/子代理进程结束清理正常；abort 后无残留子进程。

## 10. 长时间运行稳定性

| 指标 | 值 |
|---|---|
| 时长 | 143.2 s（脚本目标 120 s，含 abort 等待） |
| API 调用 | 351（0 错误） |
| prompt | 351（0 错误） |
| MCP 调用 | 7（0 错误） |
| abort | 4（均正确 canceled） |
| WS 连接/重连 | 1 初始 + 3 重连（0 错误） |
| RSS | 38.68 → 39.53 MiB（+0.85 MiB） |
| 线程 / FD / 子进程 | 7 / 20–22 / 1 |
| DB 大小 | 46.8 → 63.0 MB |
| `quick_check` | `ema.db: ok`，`ema-config.db: ok` |
| 诊断 | `orphan_roles 0`、`bad_messages 0`、`schema_version 64`、sessions 87 |

结论：在本测试负载下未发现内存、FD、线程、子进程或数据库完整性退化；性能基线合理，满足“有条件通过”的性能/资源条件。未测试生产库规模与真实外部服务延迟（见 11）。
