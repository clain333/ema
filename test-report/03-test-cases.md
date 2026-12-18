# 03 测试用例清单

> 计划 195 项 = 已执行 187 项（PASS 185 / FAIL 2）+ NOT TESTED 8 项；BLOCKED 0。
> 说明：逐条原始结果（含 status/detail）见 `evidence/api_results.json`、`ws_results.json`、`browser_results.json`、`browser_extra_results.json`、`perf_results.json`、`leak_results.json`、`mcp_abort_results.json`、`async_subagent_results.json`、`agentmulti_results.json`、`backup_restore_results.json`、`stability3_results.json`。

## 1. API 功能/安全套件（113 项，PASS 113）

| 编号段 | 数量 | 覆盖内容 |
|---|---:|---|
| A01–A19 | 19 | health、认证会话、设置/校验密码、鉴权、登录错误/成功、安全头、跨源拦截、登出令牌撤销、失败黑名单/解锁、诊断鉴权 |
| S01–S04 | 7 | index、JS/CSS/favicon 静态资源、静态路径穿越、API 404 |
| P01–P03 | 3 | 项目创建、非法根路径、项目列表 |
| F01–F02 | 2 | fs dirs、mkdir |
| SE01–SE19 | 19 | 会话创建/越界拒绝/列表/详情/修改/草稿/消息/统计/分叉校验/审计/工具审计/LLM 调用/导出/404/角色 |
| FI01–FI15（含 FI05 4 个变体） | 18 | 文件列表/读取/stat/下载、4 种穿越/符号链接拒绝、内部符号链接、写入/越界拒绝/mkdir/rename/delete/删除符号链接不删目标/上传/文件名净化/diff |
| TO01 | 1 | 工具目录 |
| CF01–CF13 | 13 | 配置读写/未知键/非法值/项目覆盖/项目键全局拒绝/删除覆盖、压缩提示词、Provider 保存、模型发现、SSRF 拦截 |
| PR01–PR09 | 9 | 提示词列表/变量/创建/锁定标题拒绝/未知变量拒绝/修改/预览/排序/删除 |
| SK01–SK06 | 6 | Skill 创建/列表/详情/修改/重名拒绝/删除 |
| PX01–PX06 | 6 | 代理创建/列表脱敏/修改/本地测试/SSRF 拒绝/删除 |
| MC01–MC06 | 6 | MCP 创建/列表/刷新发现工具/工具列表/effect 修改/服务器修改 |
| BK01–BK04 | 4 | 备份创建/下载/路径穿越拒绝/删除 |

## 2. API 补充套件（14 项，PASS 14）

EX01 创建临时项目；EX02 项目内创建会话；EX03 清空项目会话（deleted=1）；EX04 会话已删除 404；EX05 项目级提示词创建；EX06 继承全局 replace；EX07 清空项目提示词；EX08 重置默认提示词；EX09 创建临时 MCP 服务器；EX10 删除 MCP 服务器；EX11 删除后列表不存在；EX12 LLM 调用详情；EX13 清空会话 LLM 调用；EX14 删除临时项目。

## 3. WebSocket 集成套件（28 项，PASS 28）

WS01 未认证拒绝（4401）；WS02 hello；WS03 ping/pong；WS04 subscribe snapshot；WS05 prompt 流式完成；WS06 ack run_id；WS07 bash 工具链；WS08 工具结果回传；WS09 AI 策略拒绝 bash；WS10 ask 审批拒绝；WS11 ask 审批允许；WS12 abort 慢运行；WS13 abort 后可继续；WS14 上游 500 处理；WS15 steer 生效并完成；WS16 MCP toolbox 链；WS17 MCP direct 工具；WS18 子代理同步 spawn；WS19 子代理 list；WS20 压缩会话；WS21 在用户消息处分叉；WS22 after_seq 回放；WS23 未知会话错误；WS24 消息持久化；WS25 会话统计；WS26 会话审计；WS27 工具审计；WS28 LLM 调用记录。

## 4. 浏览器 E2E 套件（21 项，PASS 21）

B01 登录页渲染；B02 错误密码提示；B03 登录成功并连接 WS；B04 主要页面渲染（prompts/models/skills/mcp/proxies/settings/home）；B05 聊天会话加载；B06 桌面 Inspector 可见；B07 发送消息流式回复；B08 Markdown 与代码块渲染；B09 文件抽屉列出工作区；B10 文件预览内容；B11 文件抽屉关闭；B12 Inspector 切换；B13 新建会话模态开关；B14 工作区页并返回聊天；B15 WS 自动重连；B16 WS 关闭/连接循环无泄漏；B17 快速切换会话仅保留有界瞬时 pending（≤20）；B18 20 s 后瞬时 DOM 回落；B18b JS 堆有界；B19 离开聊天并关闭 WS 后定时器清理；B20 无预期 console/page 错误。

## 5. 浏览器泄漏补充（4 项，PASS 4）

- 模态框打开/关闭 20 次：DOM 节点 2562→2563，监听器 63 不变，`modal-root` 0 残留。
- 文件抽屉打开/关闭 20 次：`.drawer-overlay` 0 残留。
- Inspector 打开/关闭 20 次：节点/监听器稳定。
- 大历史会话（120 条 DB 消息）渲染 50 条 `.msg`：1205.4 ms，3581 节点，81 监听器，通过。

## 6. 性能/资源/稳定性/专项（7 项：5 PASS / 2 FAIL）

| 用例 | 结果 | 关键数据/证据 |
|---|---|---|
| 性能基线套件 | PASS | `evidence/perf_test_run.log`（API/并发/上传下载/目录/WS/大工具结果/abort/500/MCP/子代理/多会话/历史） |
| 资源泄漏 4 轮 | PASS | `evidence/resource_leak_run.log`（RSS +0.76 MB，线程 7、FD 20 恒定，子进程 1，孤儿角色 0） |
| 长时间稳定性 143 s | PASS | `evidence/stability_run3.log`（351 API + 351 prompt + 7 MCP + 4 abort + 3 reconnect，0 错误，quick_check ok） |
| 备份/恢复端到端 | PASS | `evidence/backup_restore_run.log`（双库备份、行数一致、3102 恢复登录/查询、SIGINT .bak、删除） |
| 子代理并发上限 | PASS | `evidence/agentmulti_run.log`（4 个 spawn：1 个 `session sub-agent limit reached (3)`，3 个 settled） |
| 异步子代理 `wait:false` | FAIL | `evidence/async_subagent_run.log` → BUG-001 |
| MCP 取消慢调用后恢复 | FAIL | `evidence/mcp_abort_run.log` → BUG-002 |

## 7. NOT TESTED（8 项）

| 编号 | 内容 | 原因 |
|---|---|---|
| NT-01 | 真实外部 LLM 提供商端到端联调（B4） | 无真实 API 密钥/外部服务；仅 mock LLM |
| NT-02 | HTTP/SSE MCP 传输实连（G3） | 未接真实 HTTP MCP 服务；仅静态审读与单元覆盖 |
| NT-03 | 398 MB 生产库升级/大数据量性能（I4） | 不复制/触碰生产库；仅全新库与 143 s 增长验证 |
| NT-04 | 移动端/触摸/响应式小屏/无障碍/多浏览器（J5） | 仅 headless Chromium 桌面视口 |
| NT-05 | `DELETE /api/auth/password` | 次要路由，未直接动态调用；静态已读 |
| NT-06 | `DELETE /api/auth/blacklist`（清空全部） | 同上；仅测了按 IP 解锁 |
| NT-07 | `DELETE /api/sessions/{id}` | 会话删除逻辑经项目清空覆盖；路由本身未直接调用 |
| NT-08 | `GET /api/sessions/{id}/tool-audit/call/{call_id}` | 次要详情路由，未直接动态调用 |

## 8. 单元测试与静态审计（单独统计，不计入 195）

- `cargo test`：246 passed / 0 failed / 0 ignored（`evidence/unit_test_run.log`）。
- 静态审计核查 20 项：16 PASS / 4 NEEDS REVIEW（见 06-security-audit.md）。
- `cargo clippy --all-targets`：7 条 lib 告警 + 9 条测试告警（均为风格/复杂度，无 deny 级错误；详见 06/10）。
