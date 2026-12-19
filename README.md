<div align="center">

# EMA

**本地优先的单二进制 AI 编码代理工作台**

在浏览器里与模型对话、调用工具、派生子代理、管理提示词与 MCP 服务 —— 所有数据都留在你自己的机器上。

[![Version](https://img.shields.io/badge/version-1.1.0-0f766e?style=flat-square)](https://github.com/clain333/ema)
[![Rust](https://img.shields.io/badge/Rust-1.89%2B-orange?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/license-MIT-blue?style=flat-square)](Cargo.toml)
[![Single Binary](https://img.shields.io/badge/deploy-single%20binary-1f2937?style=flat-square)](https://github.com/clain333/ema/releases)
[![SQLite](https://img.shields.io/badge/storage-SQLite%20WAL-003b57?style=flat-square&logo=sqlite&logoColor=white)](https://www.sqlite.org/)

[功能特性](#功能特性) · [界面预览](#界面预览) · [快速开始](#快速开始) · [配置与数据](#配置与数据) · [开发与测试](#开发与测试)

</div>

---

## 界面预览

![EMA 对话界面](docs/screenshots/chat.png)

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/home.png" alt="工作区列表" /></td>
    <td width="50%"><img src="docs/screenshots/workspace.png" alt="工作区详情" /></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/models.png" alt="模型配置" /></td>
    <td width="50%"><img src="docs/screenshots/prompts.png" alt="提示词管理" /></td>
  </tr>
</table>

## 功能特性

### 对话与 Agent

- **流式对话**：基于 WebSocket 的实时流式输出，支持 Markdown 渲染、代码高亮、消息回放与断线重连。
- **工具调用**：内置 `bash`、`agent`、`toolbox`、`skill` 等工具，支持工具调用审批与审计。
- **对话体验**：运行中可补充指令（steer），也可加入「结束后发送」队列（刷新后保留，当前这轮结束后自动发送）；向上滚动自动加载更早消息，并提供「回到底部」按钮；工具输出为完整图片 data URL 时直接渲染图片；运行结束与需要人工审批时播放提示音。
- **子代理编排**：支持同步与后台异步子代理（默认异步，`wait=true` 同步等待），同轮多个 `spawn` 并发执行；子代理无 token 与墙钟预算限制；子代理面板提供时间轴式运行记录侧栏、对话 / 报告页签与 `?role=` 深链，取消原因会写入运行的 `error` 字段。
- **会话管理**：置顶、归档、分叉、草稿、搜索、导出 HTML / JSONL、上下文占用统计与自动压缩；会话筛选支持「运行中」。
- **运行控制**：随时中断运行、注入补充指令、查看工具调用与令牌用量。

### 定时任务与外部事件

- **Cron 定时任务**：5 字段 cron（分 时 日 月 周），按北京时间（UTC+8）解释；后台调度器每秒检查一次到期任务。
- **触发执行**：触发后在工作区新建会话，按顺序逐条发送消息 —— 每条消息作为一次 headless 运行，上一条完成后才发送下一条，不并发；消息支持 `{{msg}}` 占位符（替换为外部事件消息，cron 与手动触发时为空）。同一任务同一时间只运行一次。
- **外部事件 Webhook**：通过 `POST /api/hooks/event` 触发，请求体包含 `type`、可选 `msg` 与 `secret`；密钥优先读取请求头 `X-EMA-Secret`，否则读取 JSON `secret` 字段。每个 Webhook 任务生成 64 位 hex 密钥，按 `type` 匹配事件类型；该入口不经过登录鉴权，以任务密钥作为凭据（请求体上限 64 KiB）。
- **管理**：支持启用 / 停用、手动立即运行（`POST /api/schedules/{id}/run`）、运行历史（`GET /api/schedules/{id}/runs`，默认 50 条、最多 200 条），以及 `#/schedules` 页面管理。
- **上限**：每任务最多 50 条消息，单条消息最长 32000 字符，事件类型最长 64 字符（仅字母、数字、`-`、`_`、`.`），事件消息最长 16000 字符（超出截断）。

### 工作区与文件

- 以本地项目目录为工作区，自动关联会话、提示词与工具权限。
- 内置文件浏览器：列表、预览、上传、下载、写入、重命名、删除与 diff。
- 严格路径校验与符号链接防逃逸，避免访问工作区之外的文件。

### 模型与提示词

- 多 Provider 管理，支持自定义 Base URL、API Key、模型列表与模型参数。
- 模型发现、SSRF 防护、请求超时与代理配置。
- 提示词片段化组装，支持全局 / 工作区覆盖、变量替换、预览与恢复默认。
- 可复用技能库（Skill），支持导入、校验与启用管理。

### MCP 与扩展

- 支持 **stdio** 与 **Streamable HTTP** MCP 服务。
- 自动发现 MCP 工具并标注工具副作用（只读 / 执行 / 写入）。
- 工具调用取消、超时与连接恢复。

### 安全与可靠

- 工具调用审批：`deny` / `ai_approval` / `unrestricted` 三种模式，审批模型只做允许或拒绝裁决，AI 拒绝时主代理回退人工确认（等待人工确认 30 秒超时按拒绝处理），子代理直接拒绝，AI 审批超时直接拒绝。
- 访问密码使用 PBKDF2-SHA256 哈希，登录失败限流与 IP 黑名单。
- 启动期 HMAC 会话令牌，Cookie 支持 `HttpOnly`、`SameSite=Lax`，HTTPS 反代下自动启用 `Secure`。
- 同源校验、CSP、安全响应头、SSRF 防护与无重定向 HTTP 客户端。
- 双 SQLite 数据库（WAL），支持手动备份、下载、恢复与退出自动备份。
- 后端 `#![forbid(unsafe_code)]`，release 构建启用 LTO 与 `panic = "abort"`。
- 前端零构建依赖，全部静态资源嵌入单个可执行文件。

## 快速开始

### 环境要求

- Rust **1.89+**
- C 编译器（如 `gcc` / `cc`，用于编译内置 SQLite）
- 可访问 crates.io，或已准备完整 Cargo 缓存

### 构建与运行

```bash
git clone https://github.com/clain333/ema.git
cd ema

cargo build --release
./target/release/ema
```

启动后打开 <http://127.0.0.1:3000>。首次使用可在页面中设置访问密码。

> 默认仅监听 `127.0.0.1`。如需监听局域网或公网地址，请先配置访问密码，否则服务会拒绝启动。

### 重新部署

修改代码后可在仓库根目录运行部署脚本，重新构建并重启服务：

```bash
bash deploy.sh          # 交互确认后重新构建并重启
bash deploy.sh --yes    # 非交互环境跳过确认
bash deploy.sh --help   # 查看用法
```

- 先构建成功再停止旧服务，构建失败不影响正在运行的服务。
- 启动后轮询 `/api/health`（最多 30 秒）确认健康。
- 只操作本项目监听目标端口的进程，不影响其它端口实例。
- 不执行任何 git 操作，不删除或覆盖数据库；日志追加写入 `ema.log`。

## 配置与数据

首次启动会在可执行文件同目录创建：

| 文件 | 说明 |
| --- | --- |
| `ema.db` | 会话、消息、LLM 调用、角色运行、定时任务与运行记录、审计数据 |
| `ema-config.db` | 配置、项目、提示词、技能、MCP、代理与登录限制 |

常用配置项：

| 配置键 | 说明 | 默认值 |
| --- | --- | --- |
| `web.host` | 监听地址 | `127.0.0.1` |
| `web.port` | 监听端口 | `3000` |
| `model.provider` | 当前模型提供方 | `openai` |
| `model.model` | 当前模型 | `gpt-4.1-mini` |
| `context.compact_at` | 自动压缩阈值（占上下文窗口比例） | `0.92` |
| `tools.max_output_bytes` | 单次工具结果保存字节上限，`0` 表示不限制 | `0` |
| `storage.retention_days` | LLM 调用保留天数，`0` 为永久保留 | `0` |
| `storage.shutdown_backup` | 退出时自动备份数据库 | `true` |

配置可在 Web 界面的 **设置 / 模型** 页面修改，也可通过 `/api/config` 管理。项目级策略模式（`policy.mode`）支持：

- `deny`：只允许只读白名单命令
- `ai_approval`：白名单外操作由审批模型判断（只允许/拒绝）；AI 拒绝时主代理回退人工确认（30 秒超时按拒绝），子代理直接拒绝；AI 审批超时直接拒绝
- `unrestricted`：全部工具调用直接执行

审批规则（`policy.approval_prompt`）与压缩摘要提示词（`context.compact_prompt`）均可在设置页编辑，并可恢复内置默认。

## 技术栈

| 层次 | 技术 |
| --- | --- |
| 语言与运行时 | Rust 2021 · Tokio |
| Web 框架 | axum 0.8 · tower-http |
| 数据库 | SQLite（rusqlite + tokio-rusqlite，WAL） |
| HTTP 客户端 | reqwest + rustls（无 OpenSSL 依赖） |
| 前端 | 原生 DOM JavaScript · 零构建 · 资源内嵌 |
| 实时通信 | WebSocket 事件流 |
| 安全 | PBKDF2-SHA256 · HMAC 会话 · 同源校验 · CSP · SSRF 防护 |

## 项目结构

```text
ema/
├── src/
│   ├── config/       # 配置 schema、解析与校验
│   ├── core/         # Agent 运行循环、角色/子代理、压缩、审批
│   ├── http/         # axum 路由、认证、WebSocket、静态资源
│   │   ├── routes/   # API 路由（含 schedules 定时任务、hooks 外部事件入口）
│   │   └── scheduler.rs # 定时任务后台调度器（每秒检查到期任务）
│   ├── mcp/          # MCP stdio / HTTP 客户端
│   ├── model/        # 会话、消息、事件与协议模型（含 cron、schedule）
│   ├── net/          # HTTP 客户端、代理与 SSRF 防护
│   ├── policy/       # 工具权限策略
│   ├── store/        # SQLite 仓储、迁移、备份（含 schedule_repo）
│   └── tools/        # bash、agent、toolbox、skill、MCP 工具
├── web/              # 前端页面与静态资源
├── docs/screenshots/ # README 截图
├── deploy.sh         # 重新部署脚本（构建 + 重启 + 健康检查）
├── Cargo.toml
└── Cargo.lock
```

## 开发与测试

```bash
# 类型检查
cargo check --all-targets

# 运行全部测试
cargo test --all-targets

# 代码检查
cargo clippy --all-targets

# 发布构建
cargo build --release
```

当前测试：**288 个 Rust 测试全部通过**。

## 安全提示

- EMA 会在本机执行 shell 命令与文件操作，请仅在可信环境中使用。
- 不要在未设置访问密码的情况下将服务暴露到非回环地址。
- `ema.db` 与 `ema-config.db` 包含会话记录和配置信息，请妥善保管并定期备份。
- 如通过 HTTPS 反向代理访问，请确保代理正确设置 `X-Forwarded-Proto` 并配置可信代理列表。

## License

MIT
