# 01 功能清单与测试状态

> 共 40 个功能点：已测试 36（PASS 34 / FAIL 2），未测试 4（NOT TESTED）。BLOCKED 0。
> 状态只按实际执行结果标记；静态审计、代码阅读不单独算作功能 PASS（另见 06/11）。

## A. 基础/认证/安全（4 个功能点）

| ID | 功能点 | 状态 | 对应测试/证据 |
|---|---|---|---|
| A1 | 启动、就绪、端口冲突/忙碌检测、优雅退出 | PASS | A01、稳定性运行 SIGINT/退出；`evidence/api_results.json`、`evidence/stability_run3.log` |
| A2 | 首次设置密码、登录、登出、令牌撤销、空密码拒绝 | PASS | A02–A10、A13–A15、A18 |
| A3 | 登录失败记录、IP 黑名单、解锁 | PASS | A16–A18 |
| A4 | API 鉴权、同源/CORS/CSP 安全头、静态资源/SPA/404/路径穿越 | PASS | A03/A06/A11/A12、S01–S04；静态核查见 06 |

## B. 配置/模型/LLM（4 个功能点）

| ID | 功能点 | 状态 | 对应测试/证据 |
|---|---|---|---|
| B1 | 配置读写、已知/未知键校验、项目覆盖与删除、压缩提示词 | PASS | CF01–CF09、EX12 |
| B2 | Provider 保存、模型发现、密钥脱敏 | PASS | CF10–CF11、PX01–PX02 |
| B3 | SSRF/内网/整数 IP 拦截、禁重定向、代理测试 | PASS | CF12–CF13、PX04–PX05；静态见 `src/net/mod.rs`、`src/http/routes/models.rs` |
| B4 | 真实外部 LLM 提供商端到端联调（限流/重试/兼容性） | NOT TESTED | 仅使用 mock LLM；未配置真实外部服务（见 11/未完成测试） |

## C. 会话/消息/审计（4 个功能点）

| ID | 功能点 | 状态 | 对应测试/证据 |
|---|---|---|---|
| C1 | 会话 CRUD、草稿、统计、项目内清空 | PASS | SE01–SE09、EX02–EX04、EX13；DELETE `/api/sessions/{id}` 路由未直接调用（通过项目清空覆盖删除逻辑） |
| C2 | 分叉、导出 HTML/JSONL、非法格式/404 | PASS | SE10、SE14–SE17、WS21 |
| C3 | 消息、审计、工具审计、LLM 调用列表/详情/清理 | PASS | SE11–SE13、EX12–EX13、WS24–WS28；工具审计单条详情路由未直接调用 |
| C4 | 角色记录/子代理状态查询 | PASS | SE18–SE19、WS18–WS19、subagent/async/agentmulti 证据 |

## D. Agent/工具/WebSocket/子代理（6 个功能点）

| ID | 功能点 | 状态 | 对应测试/证据 |
|---|---|---|---|
| D1 | WS 鉴权、hello、ping/pong、subscribe/snapshot、after_seq 回放、限流 | PASS | WS01–WS04、WS22；限流静态+压测配速观察（`MAX_OPS_PER_SEC=20`） |
| D2 | prompt 流式、事件、消息持久化、未知会话错误 | PASS | WS05–WS06、WS23–WS25、B07 |
| D3 | bash/工具链、toolbox、策略 allow/deny/ask、审批 | PASS | WS07–WS11、WS16、TO01、B07–B08 |
| D4 | abort、steer、上游 500 错误处理、取消后恢复 | PASS | WS12–WS15、perf abort/http500 场景 |
| D5 | 子代理同步 spawn/list/result、并发上限 3 | PASS | WS18–WS19、`evidence/agentmulti_run.log`（第 4 个被拒，3 个 settled） |
| D6 | 子代理异步 `wait:false` 生命周期（后台完成/结果读取） | FAIL | `evidence/async_subagent_run.log`，BUG-001 |

## E. 文件/工作区/项目（5 个功能点）

| ID | 功能点 | 状态 | 对应测试/证据 |
|---|---|---|---|
| E1 | 项目创建/非法根路径/列表/清空会话/删除项目 | PASS | P01–P03、EX01、EX03–EX04、EX14 |
| E2 | 文件列表/读取/stat/下载/写入/上传/上传文件名净化 | PASS | FI01–FI04、FI07、FI13–FI14 |
| E3 | 路径穿越/绝对路径/符号链接逃逸防护 | PASS | FI05（4 种变体）、FI08、FI12、S03、BK03 |
| E4 | mkdir/rename/delete/内部符号链接/diff（非 git） | PASS | FI06、FI09–FI12、FI15 |
| E5 | 工作区切换、文件抽屉、预览、关闭 | PASS | B09–B11、B14、browser_extra |

## F. 提示词/Skill（3 个功能点）

| ID | 功能点 | 状态 | 对应测试/证据 |
|---|---|---|---|
| F1 | 提示词段 CRUD、锁定标题/未知变量校验、预览、排序 | PASS | PR01–PR09 |
| F2 | 项目提示词创建、继承替换、清除、重置默认 | PASS | EX05–EX08 |
| F3 | Skill CRUD、重名拒绝、导入/校验（含单元测试） | PASS | SK01–SK06；`cargo test` 246 项含 skill 导入相关测试 |

## G. MCP（3 个功能点）

| ID | 功能点 | 状态 | 对应测试/证据 |
|---|---|---|---|
| G1 | stdio MCP 配置、刷新、工具发现、工具 effect 标注、删除 | PASS | MC01–MC06、EX09–EX11 |
| G2 | MCP 工具调用（toolbox/direct）、策略、取消/超时与恢复 | FAIL | WS16–WS17 PASS；取消慢调用后队头阻塞 FAIL（`evidence/mcp_abort_run.log`，BUG-002） |
| G3 | HTTP/SSE MCP 传输实连、认证头与流式响应 | NOT TESTED | 仅静态审读 HTTP 分支与 SSE 解析；未接真实 HTTP MCP 服务 |

## H. 代理/网络（2 个功能点）

| ID | 功能点 | 状态 | 对应测试/证据 |
|---|---|---|---|
| H1 | 代理 CRUD、密码脱敏、删除 | PASS | PX01–PX03、PX06 |
| H2 | 代理连通测试、SSRF 拦截、网络客户端超时/禁重定向/代理认证 | PASS | PX04–PX05；静态+单元测试见 06 |

## I. 数据库/备份/稳定性（4 个功能点）

| ID | 功能点 | 状态 | 对应测试/证据 |
|---|---|---|---|
| I1 | 双库初始化/迁移、索引/外键/事务、quick_check | PASS | 启动迁移、`quick_check ok`（稳定性与备份证据） |
| I2 | 手动备份/下载/删除、恢复、SIGINT 退出备份 | PASS | BK01–BK04、`evidence/backup_restore_run.log` |
| I3 | 保留策略、资源泄漏（RSS/FD/线程/子进程）、长时间稳定性 | PASS | `evidence/resource_leak_run.log`、`evidence/stability_run3.log`、perf 证据 |
| I4 | 398 MB 生产数据库升级/大数据量性能与迁移耗时 | NOT TESTED | 未复制/触碰生产库；仅全新库+143 s 增长验证（见 11/未完成测试） |

## J. 前端 UI（5 个功能点）

| ID | 功能点 | 状态 | 对应测试/证据 |
|---|---|---|---|
| J1 | 登录页/错误提示、主要页面路由渲染 | PASS | B01–B04 |
| J2 | 聊天加载、流式回复、Markdown/代码高亮、Inspector | PASS | B05–B08、B12 |
| J3 | 文件抽屉/预览/关闭、新建会话模态、WS 自动重连 | PASS | B09–B11、B13、B15–B16 |
| J4 | DOM/监听器/定时器/堆泄漏、控制台错误、大历史渲染 | PASS | B17–B19、B18b、B20、`evidence/browser_extra_leak_run.log` |
| J5 | 移动端/触摸/响应式小屏、无障碍、真实多浏览器兼容 | NOT TESTED | 仅 headless Chromium 桌面视口；见 11/未完成测试 |

## 汇总

- 功能点总数：40；已实际测试：36（34 PASS + 2 FAIL）；NOT TESTED：4；BLOCKED：0；功能点覆盖率 90.0%。
- 未测试 4 项：B4 真实外部 LLM、G3 HTTP MCP、I4 生产库升级/大数据量、J5 移动端/无障碍/多浏览器。
- 未直接动态覆盖的次要 API 路由（4 个，静态审计已读代码，未计入 PASS）：`DELETE /api/auth/password`、`DELETE /api/auth/blacklist`、`DELETE /api/sessions/{id}`、`GET /api/sessions/{id}/tool-audit/call/{call_id}`；对应在 03/11 中按 NOT TESTED 计。
