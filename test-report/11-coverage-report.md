# 11 覆盖率报告

## 1. 功能点覆盖率

- 总数 40；已实际测试 36；NOT TESTED 4；BLOCKED 0。
- **36 / 40 = 90.0%**
- 未测试：B4 真实外部 LLM、G3 HTTP/SSE MCP 实连、I4 398 MB 生产库升级/规模性能、J5 移动端/触摸/无障碍/多浏览器。
- 说明：静态审计与单元测试不替代功能点实测；未测试项未计入通过。

## 2. 测试用例执行覆盖率

- 计划 195 = 已执行 187 + NOT TESTED 8（4 功能点 + 4 次要 API 路由）；BLOCKED 0。
- **187 / 195 = 95.9%**
- 已执行通过率：185 / 187 = 98.9%；失败率 2 / 187 = 1.1%。
- 8 项未执行：NT-01–NT-08（见 03-test-cases.md）。

## 3. 页面覆盖率

- 前端页面（hash 路由）共 10 个：登录、工作区（`#/`）、聊天（`#/chat/:sid`）、工作区详情（`#/workspace/:pid`）、提示词、模型、技能、MCP、代理、设置。
- 动态覆盖 10 / 10 = **100%**（桌面 headless Chromium；登录页 B01–B03，主要页面 B04，聊天 B05–B08，工作区 B14，文件抽屉/模态/Inspector 见 B09–B13）。
- 移动端/触摸/小屏/无障碍/其他浏览器：NOT TESTED（J5）。

## 4. API 覆盖率

- 已注册路由定义 63 个；直接动态调用覆盖 59 个，**59 / 63 = 93.7%**。
- 未直接覆盖 4 个方法级路由（均静态审读代码，动态标记 NOT TESTED）：
  1. `DELETE /api/auth/password`（清除密码）
  2. `DELETE /api/auth/blacklist`（清空全部黑名单）
  3. `DELETE /api/sessions/{id}`（删除单会话；会话删除逻辑经 `DELETE /api/projects/{id}/sessions` 间接覆盖）
  4. `GET /api/sessions/{id}/tool-audit/call/{call_id}`（工具审计单条详情）
- API 套件合计 127 项（主 113 + 补充 14）全部 PASS；未覆盖路由不计 PASS。

## 5. 核心业务流程覆盖率

12 条核心流程全部实际执行（执行覆盖 12/12 = **100%**），其中 10 条通过、2 条失败：

| # | 核心流程 | 结果 |
|---:|---|---|
| 1 | 登录 → 会话 → prompt → 流式 → 消息持久化 | PASS |
| 2 | bash/toolbox 工具链与策略审批（allow/deny/ask） | PASS |
| 3 | abort/steer/上游 500 错误处理与恢复 | PASS |
| 4 | 子代理同步 spawn/list/result 与并发上限 3 | PASS |
| 5 | 子代理异步 `wait:false` 后台生命周期 | **FAIL（BUG-001）** |
| 6 | MCP 发现/工具调用/审批/effect | PASS |
| 7 | MCP 取消慢调用后连接恢复 | **FAIL（BUG-002）** |
| 8 | 文件上传/下载/读写/重命名/删除/穿越与符号链接防护 | PASS |
| 9 | 提示词项目继承/清除/重置与 Skill CRUD | PASS |
| 10 | 双库备份/下载/删除/恢复/SIGINT 备份 | PASS |
| 11 | 浏览器交互/自动重连/DOM 与堆泄漏 | PASS |
| 12 | 长稳 143 s + 资源泄漏 + DB 完整性 | PASS |

通过率：10 / 12 = 83.3%（按执行覆盖计 12 / 12 = 100%）。

## 6. 安全测试覆盖率

- 安全类别覆盖 10 / 10 = **100%**：认证、权限、Shell 执行、路径、MCP、Skill、SSRF、文件系统、WebSocket、敏感信息保护（动态 + 静态审计，见 06）。
- 静态审计 20 项：16 PASS / 4 NEEDS REVIEW（R-01–R-04）/ 0 FAIL。
- 动态安全相关用例（认证/权限/路径/SSRF/WS/密钥脱敏/上传/备份文件名）全部通过；MCP 取消恢复功能缺陷见 BUG-002。
- 依赖检查：254 个 crates.io 包，1 条 OSV 公告（`libsqlite3-sys 0.35.0`，RUSTSEC-2026-0459 / CVE-2026-119375），列为待复核 R-01。

## 7. 汇总表

| 覆盖率指标 | 结果 |
|---|---:|
| 功能点覆盖率 | 36/40 = 90.0% |
| 测试用例执行覆盖率 | 187/195 = 95.9% |
| 页面覆盖率（桌面） | 10/10 = 100% |
| API 路由覆盖率 | 59/63 = 93.7% |
| 核心业务流程执行覆盖率 | 12/12 = 100%（通过 10/12 = 83.3%） |
| 安全类别覆盖率 | 10/10 = 100% |
| 单元测试 | 246/246 = 100% |
| 静态审计核查项 | 16 PASS / 4 NEEDS REVIEW（20 项） |

## 8. 证据文件清单

`test-report/evidence/`：

- 功能/API：`api_test_run.log`、`api_results.json`、`api_extra_run.log`、`api_extra_results.json`
- WebSocket：`ws_test_run.log`、`ws_results.json`
- 浏览器：`browser_test_run.log`、`browser_results.json`、`browser_extra_leak_run.log`、`browser_extra_results.json`
- 性能/资源/稳定性：`perf_test_run.log`、`perf_results.json`、`resource_leak_run.log`、`leak_results.json`、`stability_run3.log`、`stability3_results.json`、`stability_results.json`（run3 副本）、`stability_run.log`/`stability_run2.log`（脚本问题历史记录）
- 专项：`mcp_abort_run.log`、`mcp_abort_results.json`、`subagent_run.log`、`subagent_results.json`、`async_subagent_run.log`、`async_subagent_results.json`、`agentmulti_run.log`、`agentmulti_results.json`、`backup_restore_run.log`、`backup_restore_results.json`
- 单元/依赖：`unit_test_run.log`、`crates_list.json`、`osv_results.json`
