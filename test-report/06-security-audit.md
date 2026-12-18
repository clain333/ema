# 06 安全审计报告

> 范围：动态安全用例（API/WS/浏览器）+ 源码静态审计 + 依赖漏洞查询。
> 说明：静态审计不计入功能用例 PASS；本报告区分“动态验证结果”“静态核查结论”“待复核风险”。

## 1. 认证安全

- **机制**：密码使用 `pbkdf2-sha256$<iterations>$<salt>$<hash>` 存储；会话 token 为 `v1.<exp>.<pwd_ver>.<nonce>.<hmac>`，HMAC-SHA256 密钥每进程启动随机生成；登出撤销 token；登录失败内存计数 + `login_failures`/`login_blacklist` 持久化限流与 IP 黑名单。
- **动态验证**：A02–A10、A13–A18 全部通过：空密码 400；错误密码 401；正确登录下发 HttpOnly Cookie；登出后旧 token 401；连续错误触发黑名单；按 IP 解锁后恢复登录；诊断端点未认证 401。
- **静态核查**：`src/http/auth.rs` 中间件对所有 `/api`（除 health/auth session/login）统一鉴权；密码比较使用哈希校验；token 含过期与密码版本；无硬编码默认密码。
- **待复核 R-04**：Cookie 属性为 `HttpOnly; SameSite=Lax; Path=/; Max-Age=...`，**未设置 `Secure`**（`src/http/auth.rs:171-178`）。本地 HTTP 默认可用，但 HTTPS 反代部署建议增加 `Secure`。

## 2. 权限安全

- **机制**：API 统一鉴权中间件；项目级配置键仅允许 project scope（CF05 拒绝 global 设置 project-only key）；角色/子代理按 `parent_session_id` 校验归属；工具策略 `allow/ask/deny/unrestricted`；MCP 工具 effect 标注（read/write/exec）。
- **动态验证**：A06/A07/A10/A12、CF05、WS09–WS11（策略 deny/ask 拒绝/允许）、WS17（MCP 工具）、WS18–WS19（子代理）均通过；未发现越权读取其他项目/会话或绕过鉴权。
- **静态核查**：`require_auth` 覆盖 `/api` 嵌套路由；`same_origin` 对非 GET/HEAD/OPTIONS 检查 `Sec-Fetch-Site: cross-site` 与 Origin/Host；项目清空/删除先取项目并校验存在；`RoleFacade::result` 校验 run 所属父会话。
- **结论**：未发现权限绕过；无 P0/P1。

## 3. Shell 执行安全

- **机制**：`src/policy/mod.rs` 定义模式排序与命令元字符/平台元字符检测；bash 执行器使用 `Command::new("kill")`/进程组终止；工具策略可 deny/ask/allow；审批经 WS `approve` 或 AI reviewer。
- **动态验证**：WS07（bash 工具链）、WS09（AI deny）、WS10（ask 用户拒绝）、WS11（ask 用户允许）通过；`[http500]`/abort 场景未留下孤儿进程；稳定性/泄漏测试 `orphan_roles 0`、子进程数稳定（MCP 1 个）。
- **静态核查**：策略模块注释明确“guard against mistakes, not a security boundary”；`unrestricted` 模式下可执行任意命令，属于产品设计能力，不是沙箱；无容器/用户隔离。未发现命令注入绕过策略审批的路径，但不应将策略描述为强安全边界。

## 4. 路径安全

- **机制**：`src/model/file.rs`/`src/http/routes/files.rs`/`fs.rs`：`normalize_rel`、`safe_join`、`safe_join_nofollow`；`PathError::Denied/EscapesCwd/ParentComponent` → `403 EMA_FORBIDDEN`；`valid_dir_name` 拒绝空/`.`/`..`/`/ \ NUL`；默认浏览根为 home 目录；符号链接防逃逸。
- **动态验证**：FI05 四个变体（`../outside/secret.txt`、`/etc/passwd`、`link_outside`、`..%2foutside%2fsecret.txt`）全部 403；FI08 写入穿越拒绝；FI06 内部符号链接可读；FI12 删除符号链接不删除目标；FI14 上传文件名净化；S03 静态路径穿越阻止；BK03 备份文件名穿越拒绝。
- **结论**：路径穿越/符号链接逃逸防护有效。

## 5. MCP 安全

- **机制**：stdio 启动 `env_clear()`，仅注入基础环境/代理/显式配置 env，避免继承 `EMA_*`/API key；子进程 `kill_on_drop(true)`；JSON-RPC 错误码统一；HTTP 分支支持自定义 headers；MCP 工具调用经策略审批与 effect 标注。
- **动态验证**：MC01–MC06、EX09–EX11、WS16–WS17 通过；MCP 工具链/直接调用/审批正常。
- **发现**：BUG-002（取消慢调用后队头阻塞）已列 P2；取消时未发送 `notifications/cancelled`。取消后子进程仍存活（共享连接设计），慢调用结束后恢复；未观察到 FD/线程/子进程泄漏。
- **未验证**：G3 HTTP/SSE MCP 实连（认证头、流式响应、TLS）仅静态审读，标 NOT TESTED。

## 6. Skill 安全

- **机制**：Skill CRUD 名称/描述/内容校验；重名拒绝；`src/tools/skill_import.rs` 解析/校验导入内容；Skill 作为提示词/工具输入受策略约束。
- **动态验证**：SK01–SK06 通过（创建/列表/详情/修改/重名 400/删除）；`cargo test` 246 项包含 skill 导入/校验单元测试且全部通过。
- **静态核查**：未发现 Skill 内容直接作为 shell 命令执行；Skill 提示注入仍属模型输入风险，需用户自行审查不可信 Skill。

## 7. SSRF 防护

- **机制**：`src/http/routes/models.rs` 的 `same_origin()` 校验复用已存密钥时的同源性；`blocked_ip()` 拦截回环/私网/链路本地/未指定/整数 IP 等；`src/net/mod.rs` 禁用重定向（`Policy::none()`）、连接超时 30 s、代理凭据 percent-encode；模型列表 5 s / 2 MiB 上限。
- **动态验证**：CF12（`169.254.169.254` 拒绝）、CF13（整数 IP `2852039166` 拒绝）、PX05（代理测试 SSRF 拒绝）全部通过；PX04 本地 mock 代理测试正常。
- **残留风险**：DNS rebinding、IPv6 映射地址/非常规编码未做专门模糊测试；未测试真实外网目标。

## 8. 文件系统安全

- **机制**：上传限制 `MAX_UPLOAD_FILE_BYTES=64 MiB`、`MAX_UPLOAD_TOTAL_BYTES=256 MiB`、`MAX_UPLOAD_FILES=8`、`MULTIPART_OVERHEAD_BYTES=1 MiB`；git 命令 `GIT_TIMEOUT=10 s`；数据目录权限 0700、DB 文件 0600（`set_permissions` 结果被 `let _ =` 忽略，见 R-03）；备份文件名校验（仅 `ema-backup-<digits>.db` 及 `-config.db`）。
- **动态验证**：FI01–FI15、F01–F02、BK01–BK04 通过；5 MB 上传/下载正常；1000 条目目录列表 32 ms；删除项目不删除磁盘文件（设计如此）。
- **待复核 R-03**：`set_permissions` 失败被静默忽略；若文件系统不支持权限位，DB 可能以默认 umask 权限创建，建议失败时告警。

## 9. WebSocket 安全

- **机制**：握手阶段检查 `Sec-Fetch-Site: cross-site` 与 Origin/Host 不一致 → 403 `EMA_CROSS_ORIGIN`；未认证升级后 close 4401；`MAX_SUBS=8`、`MAX_TEXT=1 MiB`、`MAX_BINARY=8 MiB`、`MAX_OPS_PER_SEC=20`（超限 close 1008）；未知会话返回 `EMA_NOT_FOUND`；事件按 seq 回放并限制订阅。
- **动态验证**：WS01 未认证 4401；WS02–WS04 握手/心跳/订阅；WS23 未知会话错误；WS22 after_seq 回放；A12 跨源 POST 403；压测/稳定性按 0.08 s 配速避免限流误触发；浏览器 B15/B16 重连无泄漏。
- **静态核查**：WS 不依赖前端权限，所有操作在服务端按 session/run 校验；错误/事件不包含内部路径或密钥。
- **结论**：未发现 WS 鉴权绕过或跨源劫持；限流与消息大小限制存在。

## 10. 敏感信息保护

- **机制**：`src/config/resolve.rs` 对 `api_key`/`password_hash` 掩码；`proxies.rs` 使用 `ProxyView` 隐藏密码；`schema.rs` 剔除不可写 `has_key`；诊断端点需认证；CSP 限制脚本源；前端 `esc()` 与 `renderMarkdown` 先转义后渲染，链接仅允许 `https?://`；无 `eval`/`new Function`/`document.write`。
- **动态验证**：A03/A19 诊断鉴权；PX01/PX02 代理密码不回显；CF10 Provider 保存后配置读取掩码；B20 无预期 console/page 错误；XSS 相关渲染通过 B08（Markdown/代码块）与静态审查。
- **待复核**：R-01 依赖公告（见下）；R-04 Cookie Secure；日志中未发现密钥回显，但未做全量日志扫描。

## 依赖漏洞检查

- 方法：解析 `Cargo.lock` 共 254 个 crates.io 包，调用 OSV `querybatch`（环境无 `cargo audit`）。
- 结果：1 条命中 —— `libsqlite3-sys 0.35.0` → `RUSTSEC-2026-0459` / `CVE-2026-119375`（SQLite < 3.54.0 打开不同页大小同目录 `-wal` 时可能读取未初始化页缓存内存；修复 0.39.0）。`Cargo.toml` 使用 `rusqlite = { version = "0.37", features = ["bundled","backup","limits"] }`。
- 评估：需要本地文件系统写入/同目录 WAL 条件；未证明可远程利用。按原则不凭扫描结果认定“可利用漏洞”，列为 **R-01 NEEDS REVIEW**，建议升级并回归。
- 证据：`evidence/crates_list.json`、`evidence/osv_results.json`。

## 静态审计 20 项汇总

| # | 核查项 | 结果 | 备注 |
|---:|---|---|---|
| 1 | `#![forbid(unsafe_code)]`（main/lib） | PASS | 无 unsafe |
| 2 | 密码 PBKDF2-SHA256 哈希 | PASS | `src/http/auth.rs` |
| 3 | 会话 token HMAC/过期/登出撤销 | PASS | A13/A14 动态验证 |
| 4 | 登录失败限流与黑名单 | PASS | A16–A18 |
| 5 | Cookie 属性 | NEEDS REVIEW | R-04 缺 `Secure` |
| 6 | API 统一鉴权中间件 | PASS | A03/A06/A07/A10 |
| 7 | 同源/CORS 与 WS Origin 检查 | PASS | A12、WS 握手代码 |
| 8 | CSP/X-Content-Type-Options/Referrer-Policy | PASS | A11 |
| 9 | 路径归一化/穿越/符号链接防护 | PASS | FI05/FI08/FI12/S03/BK03 |
| 10 | 上传大小/文件数限制与文件名净化 | PASS | FI13/FI14、静态常量 |
| 11 | Shell 策略与进程终止 | PASS | WS07/09/10/11；非强沙箱 |
| 12 | SSRF 拦截/禁重定向/超时 | PASS | CF12/CF13/PX05；DNS rebinding 未测 |
| 13 | 代理凭据脱敏与编码 | PASS | PX01/PX02、`src/net/mod.rs` |
| 14 | 配置/诊断/密钥掩码 | PASS | A03/A19、CF10、`resolve.rs` |
| 15 | MCP 子进程环境清理与权限/effect | PASS | `env_clear`、MC05；取消缺陷见 BUG-002 |
| 16 | Skill 校验/导入路径 | PASS | SK01–SK06、单元测试 |
| 17 | SQLite WAL/外键/文件权限 | NEEDS REVIEW | 权限设置失败被忽略（R-03） |
| 18 | 备份文件名校验/双库一致性 | NEEDS REVIEW | 校验 PASS；双库非原子（R-02） |
| 19 | 依赖漏洞公告 | NEEDS REVIEW | R-01 `libsqlite3-sys 0.35.0` |
| 20 | 错误响应/前端 XSS/敏感信息回显 | PASS | esc/renderMarkdown、无 eval、B20 |

**合计**：16 PASS / 4 NEEDS REVIEW / 0 FAIL（静态项不计入功能用例统计）。
