# 02 测试计划

## 1. 目标与原则

- 按 `ceshi.md` 阶段推进：摸底 → 基础 → 核心业务 → 扩展模块 → 深度测试 → 最终验证。
- 真实运行：API、DB、WebSocket、浏览器、进程/资源全部对隔离实例实测；静态审计与动态测试分开记录。
- BLOCKED / NOT TESTED 不算 PASS；不以“未发现 Bug”推断无 Bug；不设任意性能通过阈值，先取基线再比较。
- 不修改产品代码/配置/生产库；测试只使用 `/tmp/ema-verify` 隔离实例与 mock 服务。

## 2. 环境与隔离

- 全新初始化 `/tmp/ema-verify`，端口 3100；密码 `testpass123`；每次套件前 `reset.sh` 重置 DB 并重建工作区。
- Mock LLM 3101；Mock MCP stdio 子进程；生产实例 3000 与生产库 398 MB 不触碰。
- `/tmp` tmpfs 空间有限，不复制生产库；备份/恢复测试恢复副本到 `/tmp/ema-restore`（3102）。

## 3. 测试阶段与内容

| 阶段 | 内容 | 主要产物/证据 |
|---|---|---|
| 1 摸底 | 代码/架构/路由/DB schema/安全设计/依赖/基线 `cargo test`、`clippy` | 00、06、10；`unit_test_run.log` |
| 2 基础 | 启动/认证/配置/项目/文件/会话/静态资源/安全头/备份 API | API 套件 113 项 + 补充 14 项 |
| 3 核心业务 | WS 协议、流式、bash/工具/审批、abort/steer、子代理同步/异步/并发、MCP、压缩、会话持久化 | WS 28 项、subagent/agentmulti/async、perf |
| 4 扩展模块 | 提示词、Skill、代理、MCP 管理、文件、审计、备份恢复 | API/WS/backup_restore |
| 5 深度 | 跨模块组合、权限/路径/SSRF/WS 安全、并发、性能、DOM/内存/资源泄漏、143 s 稳定性 | perf/leak/stability/browser_extra |
| 6 最终 | Bug 汇总、覆盖率、回归状态、最终报告 | 03–11、FINAL-REPORT.md |

## 4. 测试套件与判定

| 套件 | 脚本 | 用例数 | 判定方式 |
|---|---|---:|---|
| API 功能/安全 | `/tmp/ema-verify/api_test.py` | 113 | HTTP 状态码 + JSON/DB 断言 |
| API 补充 | `/tmp/ema-verify/api_extra.py` | 14 | 同上（项目清理/提示词项目级/MCP 删除/LLM 调用详情） |
| WebSocket 集成 | `/tmp/ema-verify/ws_integration.py` | 28 | WS 事件序列 + DB 断言 |
| 浏览器 E2E | `/tmp/ema-verify/browser_test.py` | 21 | Playwright 可见文本/选择器/WS/CDP |
| 浏览器泄漏补充 | `/tmp/ema-verify/browser_extra_leak.py` | 4 | CDP DOM/监听器/堆 + 大历史渲染 |
| 性能 | `/tmp/ema-verify/perf_resource_test.py` | 1（多指标场景） | 基线对比、零错误、延迟分位 |
| 资源泄漏 | `/tmp/ema-verify/resource_leak_test.py` | 1（4 轮） | RSS/FD/线程/子进程/DB 行数趋势 |
| 长时间稳定性 | `/tmp/ema-verify/stability_test3.py` | 1（143 s 混合负载） | 零错误、quick_check、资源漂移、孤儿角色 |
| 备份/恢复 | `/tmp/ema-verify/backup_restore_test.py` | 1（端到端） | 备份内容/行数/恢复后 API/SIGINT 备份 |
| 子代理并发上限 | `/tmp/ema-verify/agentmulti_test.py` | 1 | 第 4 个 spawn 被拒、3 个 settled |
| 子代理异步 | `/tmp/ema-verify/async_subagent_test.py` | 1 | 期望后台完成；实际 aborted → FAIL |
| MCP 取消恢复 | `/tmp/ema-verify/mcp_abort_test.py` | 1 | 期望取消后立即可用；实际队头阻塞 → FAIL |
| 单元测试 | `cargo test` | 246 | 全部通过（单独列示，不混入功能用例） |

> 功能/集成/专项计划 195 项 = 已执行 187 + 未执行 8（4 个功能点 + 4 个次要 API 路由）。

## 5. 未执行/限制计划

- 真实外部 LLM 服务、真实 HTTP/SSE MCP 服务、398 MB 生产库升级/规模性能、移动端/触摸/无障碍/多浏览器：环境或时间限制，标记 NOT TESTED，不编造结果。
- 4 个次要 API 方法未直接动态调用，静态审计已读代码，动态结果标记 NOT TESTED。

## 6. 风险与应对

- 生产实例 3000 在运行：全部测试用 3100/3102 隔离端口；未发送任何请求到 3000。
- WS 20 ops/s 限流：压测/稳定性脚本按 ~0.08 s 间隔发送，避免误触发 1008 关闭；限流本身作为静态+行为观察记录。
- 浏览器 DOM 瞬时增长：用 CDP 计数 + 22 s 等待区分“20 s 超时 pending 持有”与真实泄漏；B18 验证回落。
- 稳定性脚本前两次失败为测试脚本自身问题（`sub()` 参数、abort 共享主会话），已修正为独立 `absid`/`aw` 连接；run3 为有效结果，run1/run2 日志保留说明。
