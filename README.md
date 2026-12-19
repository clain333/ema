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
- **子代理编排**：支持同步与后台异步子代理，可并发处理调研、实现、测试、审查等子任务。
- **会话管理**：置顶、归档、分叉、草稿、搜索、导出 HTML / JSONL、上下文占用统计与自动压缩。
- **运行控制**：随时中断运行、注入补充指令、查看工具调用与令牌用量。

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

## 配置与数据

首次启动会在可执行文件同目录创建：

| 文件 | 说明 |
| --- | --- |
| `ema.db` | 会话、消息、LLM 调用、角色运行与审计数据 |
| `ema-config.db` | 配置、项目、提示词、技能、MCP、代理与登录限制 |

常用配置项：

| 配置键 | 说明 | 默认值 |
| --- | --- | --- |
| `web.host` | 监听地址 | `127.0.0.1` |
| `web.port` | 监听端口 | `3000` |
| `model.provider` | 当前模型提供方 | `openai` |
| `model.model` | 当前模型 | `gpt-4.1-mini` |
| `storage.retention_days` | LLM 调用保留天数，`0` 为永久保留 | `0` |
| `storage.shutdown_backup` | 退出时自动备份数据库 | `true` |

配置可在 Web 界面的 **设置 / 模型** 页面修改，也可通过 `/api/config` 管理。项目级策略模式（`policy.mode`）支持：

- `deny`：只允许只读白名单命令
- `ai_approval`：白名单外操作由审批模型判断（只允许/拒绝）；AI 拒绝时主代理回退人工确认（30 秒超时按拒绝），子代理直接拒绝；AI 审批超时直接拒绝
- `unrestricted`：全部工具调用直接执行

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
│   ├── mcp/          # MCP stdio / HTTP 客户端
│   ├── model/        # 会话、消息、事件与协议模型
│   ├── net/          # HTTP 客户端、代理与 SSRF 防护
│   ├── policy/       # 工具权限策略
│   ├── store/        # SQLite 仓储、迁移、备份
│   └── tools/        # bash、agent、toolbox、skill、MCP 工具
├── web/              # 前端页面与静态资源
├── docs/screenshots/ # README 截图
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

当前测试：**249 个 Rust 测试全部通过**。

## 安全提示

- EMA 会在本机执行 shell 命令与文件操作，请仅在可信环境中使用。
- 不要在未设置访问密码的情况下将服务暴露到非回环地址。
- `ema.db` 与 `ema-config.db` 包含会话记录和配置信息，请妥善保管并定期备份。
- 如通过 HTTPS 反向代理访问，请确保代理正确设置 `X-Forwarded-Proto` 并配置可信代理列表。

## License

MIT
