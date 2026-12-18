# 10 回归测试与代码质量

## 1. 现有单元测试回归

- 命令：`cargo test --quiet`
- 结果：**246 passed / 0 failed / 0 ignored**（三个 test target 合计；`evidence/unit_test_run.log`）。
- 说明：测试在未修改产品代码的原始工作区运行，作为基线回归；覆盖存储、迁移、策略、MCP、子代理、skill 导入、HTTP 等模块。
- 注意：现有单元测试 `parent_cancel_stops_child_bash_and_clears_active_map`（`src/core/role.rs:742`）与 `parent_cancel_stops_detached_running_child`（`role.rs:859`）验证“父取消时停止 detached 子代理”，未覆盖“父正常 Done 时 detached 应继续”，因此 BUG-001 未被现有测试捕获；修复时需同步调整/新增测试。

## 2. 产品代码回归状态

- 本次为纯测试任务，**未修改产品代码/配置/生产库**；BUG-001、BUG-002 及 R-01–R-04 均未修复。
- 因此 Bug 字段“是否已回归验证”均为“否”；未获得修复授权，未执行修复后回归。
- 已执行的是基线功能回归：全部 246 单元测试通过；所有功能/集成套件（187 项）在隔离实例重新执行；未发现既有功能回归。
- 生产实例 127.0.0.1:3000（PID 2510100，398 MB DB）全程未触碰、未重启、未写入。

## 3. 静态代码质量指标

| 指标 | 结果 |
|---|---|
| unsafe 代码 | `#![forbid(unsafe_code)]`（`src/main.rs:3`、`src/lib.rs:6`），无 unsafe 块 |
| `cargo clippy --all-targets` | 7 条 lib 告警 + 9 条测试告警，均为风格/复杂度，无 deny 级错误 |
| `.unwrap()/.expect(` 出现次数 | 602（grep 统计，含测试代码；主要集中在 `migrate.rs` 122、`prompt_repo.rs` 57、`role_repo.rs` 42、`tool_audit_tests.rs` 34、`message.rs` 31 等） |
| `let _ =` 忽略返回值 | 82 处（含 `main.rs:163` 保留清理、`main.rs:187-192` 退出备份、`store/mod.rs:625/634` chmod、`mcp/mod.rs` 等） |
| `Command::new` 调用点 | `platform.rs:72/406`、`core/exec.rs:277`、`http/routes/files.rs:336`（git）、`mcp/mod.rs`、`tools/bash.rs` |
| 前端依赖 | 无 `package.json`/`node_modules`；手写 JS，`highlight.min.js` 本地嵌入 |
| 路由定义 | 63 个 `.route(` 定义（跨 14 个路由文件/模块），统一在 `router()` 挂中间件 |
| 数据库迁移 | schema_version 64；WAL、外键、15 个显式索引；双库分离 |
| 事务/一致性 | 项目删除配置库单事务；主库 sessions 清理为第二步（R-02 风险）；备份双库分两次（R-02） |
| 前端安全 | `esc()` 先转义、Markdown 链接限 `https?://`、无 `eval`/`new Function`/`document.write`；事件监听器有 `removeEventListener`/`cleanup` 路径 |

### Clippy 告警清单（基线）

- lib：`core/ai_approval.rs:123` too many arguments（8/7）；`http/ws/mod.rs:566` struct update has no effect；`model/event.rs:223` impl can be derived；`store/migrate.rs:1242` too many arguments（11/7）；`migrate.rs:1408/1484` needless borrow；`tools/skill_import.rs:884` collapsible if；`store/mod.rs:459` items after test module。
- test：`tools/agent.rs:345` MutexGuard held across await（`#[tokio::test]`）；其余为测试代码风格告警。
- 评估：无内存安全/并发正确性阻断；建议在常规维护中清理，`store/mod.rs:459` 可顺手调整模块顺序。

## 4. 代码/架构审计观察

- 优点：`forbid(unsafe_code)`；错误码统一（`EMA_*`）；路径与 SSRF 防护集中；SQLite 索引覆盖常用查询；WS 协议有 seq 回放/限流/大小限制；前端资源内嵌单二进制部署简单。
- 风险/债务：
  1. 双库分离带来跨库一致性窗口（R-02），且无跨库事务/恢复校验。
  2. 多处 `let _ =` 忽略错误，尤其退出备份与权限设置（R-03），建议至少记录日志/诊断。
  3. 602 处 unwrap/expect 需区分测试与生产路径；本次未发现因 unwrap 导致的运行时崩溃，但 panic=abort 下生产路径 unwrap 风险更高，建议审计生产代码路径。
  4. 策略模块明确不是安全沙箱；文档/部署需提示 unrestricted/审批模式的边界。
  5. 依赖 `libsqlite3-sys 0.35.0` 有安全公告（R-01），需升级验证。
  6. 未提供前端构建/依赖清单（无 package.json），不利于前端依赖审计与自动化测试；当前无第三方 JS 依赖（除本地 highlight.min.js），风险较低。
  7. 测试覆盖缺口：真实外部 LLM、HTTP MCP、生产库规模、移动端/无障碍（见 11）。
