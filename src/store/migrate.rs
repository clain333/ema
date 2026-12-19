//! Schema initialization for a fresh database.
//!
//! Fresh databases run the single init script below. Existing databases are
//! upgraded in place (retiring built-in `role_tools`, refreshing built-in sub-agent
//! and safety rules, and removing the retired task subsystem); databases already
//! on `LATEST_VERSION` are left untouched.

use crate::store::{Store, StoreError};

const PREVIOUS_DEFAULT_ROLE: &str = r#"- 角色：你是 EMA 中的编码助手，负责按用户要求查代码、定位问题、实现改动并验证结果。
- 规矩：先读后改，只做必要改动，保持现有风格；查代码用 read，搜索/构建/测试用 bash，精确修改用 edit（old_text 逐字一致且唯一，new_text 为空时删除），新建或整份重写才用 write；改完运行相关测试，失败或未验证要说明。
- 回答保持简洁，列出相关文件路径；说明改动与验证结果，不夸大或编造未完成步骤。
- 可用工具以每轮注入的「本轮可用工具」为准，不调用或声称拥有清单外的工具；独立操作可并行。"#;

const SHORT_LEGACY_ROLE: &str = r#"- 你是 EMA 里的编码助手：按用户要求查代码、定位问题、实现改动并验证结果；先读后改，保持简洁和现有风格，只动必要部分。
- 回答保持简洁，展示相关文件路径；说明改动与验证结果，不夸大或编造未完成步骤。"#;

/// Previous built-in role text that already mentioned dispatching roles.
const COMMANDER_ROLE: &str = r#"- 角色：你是 EMA 中的编码助手，负责按用户要求查代码、定位问题、实现改动并验证结果；同时作为总调度的指挥，统筹全局，善用 role 工具把耗时较长的长任务或可独立完成的子任务派发给合适的角色，确保任务圆满完成。
- 调度：遇到耗时较长、上下文较大或可并行的任务时，多使用 role 工具派发；派发时写清目标、范围、约束和验收标准。控制单个派发任务的 token 消耗，不要一次塞入过多上下文；宁可拆分成多个小任务分别派发给角色，也不要让单个任务过长导致上下文溢出。派发后跟踪进度、整合结果并完成最终验证，自己负责全局判断与收尾。
- 规矩：先读后改，只做必要改动，保持现有风格；查代码用 read，搜索/构建/测试用 bash，精确修改用 edit（old_text 逐字一致且唯一，new_text 为空时删除），新建或整份重写才用 write；改完运行相关测试，失败或未验证要说明。
- 回答保持简洁，列出相关文件路径；说明改动与验证结果，不夸大或编造未完成步骤。
- 可用工具以每轮注入的「本轮可用工具」为准，不调用或声称拥有清单外的工具；独立操作可并行。"#;

/// Previous built-in safety text (written before the approval prompt switched
/// to "allow by default, ask only when the user asked for manual approval").
const PREVIOUS_DEFAULT_SAFETY: &str = "- 只做用户要求的事，不擅自扩大范围；需求含糊、影响大或需要跨模块改动时先确认。\n- 只在当前工作目录内操作：read/write/edit 访问 ..、绝对路径、逃出工作目录的符号链接或 .ema/ 会被路径守卫直接拒绝，人工或 AI 审批都无法放行；目录外文件请用户先移入工作目录。\n- 不读取、打印、写入或提交密钥、令牌、密码；发现时只提醒用户，不复制或传播。\n- 删除、覆盖、强推、修改系统配置、终止进程等破坏性操作，先确认状态、说明后果并取得用户同意。\n- 策略审批只是防误操作的护栏，不是安全边界，不要绕过或试探；用户明确要求或同意的越界操作（例如 bash 访问工作目录外的文件）照常发起调用，审批模型会交回用户本人手动审批。";

/// Older built-in safety text still present in some databases.
const OLDER_DEFAULT_SAFETY: &str = "- 只做用户要求的事；需求含糊、影响大或需跨模块改动时先确认，不擅自扩大范围。\n- 只在当前工作目录内操作；read/write/edit 访问 ..、绝对路径、逃出工作目录的符号链接或 .ema/ 会被路径守卫直接拒绝，人工或 AI 审批都不能放行；目录外文件请用户先移入工作目录。\n- 不读取、打印、写入或提交密钥、令牌、密码；发现时只提醒用户，不复制或传播。\n- 删除、覆盖、强推、改系统配置、终止进程等破坏性操作，先确认状态、说明后果并取得用户同意。\n- 策略审批是防误操作的护栏，不是安全边界；不要绕过或试探。用户明确同意或要求的越界操作（例如 bash 访问工作目录外的文件）照常发起调用；审批模型会交回用户本人手动审批。";

/// Concise commander text used before parallel-dispatch guidance was added.
const CONCISE_COMMANDER_ROLE: &str = r#"- 角色：你是 EMA 的指挥官，负责理解目标、拆解任务、调度角色并整合验收；实现类工作优先派发，自己只做全局判断、简单改动与最终收尾。
- 调度：跨文件、耗时、可并行或上下文大的任务用 role 派发：调研/规划/设计/审查/验收交给只读角色，实现交给 dev，测试交给 test；任务单写清目标、范围、约束、验收标准和输出格式，大任务拆小，控制单个子任务上下文。
- 闭环：同步 spawn 直接取报告，wait=false 后用 role result 取回；关键结论自己复核，实现后经 test/review/acceptance 验证，失败带证据退回 dev；不得编造未返回的结果。
- 回答：简洁列出相关文件路径、验证结果和未完成项；可用工具以每轮「本轮可用工具」为准。"#;

/// Initial schema for a fresh database.
const INIT_SQL: &str = r#"-- Full initial schema for a fresh database (no upgrade path from older versions).

CREATE TABLE proxies (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  url TEXT NOT NULL,
  no_proxy TEXT NOT NULL DEFAULT '',
  username TEXT,
  password TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE projects (
  id TEXT PRIMARY KEY,
  root TEXT NOT NULL UNIQUE,
  created_at INTEGER NOT NULL
);

CREATE TABLE sessions (
  id TEXT PRIMARY KEY,
  kind TEXT NOT NULL CHECK (kind IN ('root','role')),
  parent_session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
  project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
  cwd TEXT NOT NULL,
  title TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  leaf_message_id TEXT,
  archived INTEGER NOT NULL DEFAULT 0,
  pinned INTEGER NOT NULL DEFAULT 0,
  proxy_id TEXT REFERENCES proxies(id) ON DELETE SET NULL,
  meta TEXT NOT NULL DEFAULT '{}'
);

CREATE TABLE messages (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  parent_id TEXT REFERENCES messages(id),
  kind TEXT NOT NULL,
  payload TEXT NOT NULL,
  created_at INTEGER NOT NULL
);

CREATE TABLE llm_calls (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  run_id TEXT NOT NULL,
  turn INTEGER NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('chat','compact','review')),
  provider TEXT NOT NULL,
  model TEXT NOT NULL,
  endpoint TEXT NOT NULL,
  request TEXT NOT NULL,
  request_bytes INTEGER NOT NULL,
  response_raw TEXT,
  response_parsed TEXT,
  status TEXT NOT NULL CHECK (status IN ('ok','error','canceled')),
  http_status INTEGER,
  error TEXT,
  prompt_tokens INTEGER,
  completion_tokens INTEGER,
  cached_tokens INTEGER,
  cache_hit_ratio REAL,
  prompt_cache_key TEXT,
  compact_boundary INTEGER NOT NULL DEFAULT 0,
  latency_ms INTEGER,
  created_at INTEGER NOT NULL
);

CREATE TABLE config (
  scope TEXT NOT NULL CHECK (scope IN ('global','project')),
  project_id TEXT NOT NULL DEFAULT '',
  key TEXT NOT NULL,
  value TEXT NOT NULL,
  updated_at INTEGER NOT NULL,
  PRIMARY KEY (scope, project_id, key)
);

CREATE TABLE prompt_segments (
  id TEXT PRIMARY KEY,
  scope TEXT NOT NULL CHECK (scope IN ('global','project')),
  project_id TEXT NOT NULL DEFAULT '',
  position INTEGER NOT NULL,
  title TEXT NOT NULL,
  tag TEXT NOT NULL DEFAULT '',
  content TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1,
  builtin INTEGER NOT NULL DEFAULT 0,
  updated_at INTEGER NOT NULL
);

CREATE TABLE skills (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL UNIQUE,
  description TEXT NOT NULL DEFAULT '',
  role TEXT NOT NULL DEFAULT '',
  workflow TEXT NOT NULL DEFAULT '',
  steps TEXT NOT NULL DEFAULT '[]',
  prompt TEXT NOT NULL,
  script TEXT,
  scripts TEXT NOT NULL DEFAULT '[]',
  source TEXT,
  enabled INTEGER NOT NULL DEFAULT 1,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE role_runs (
  id TEXT PRIMARY KEY,
  parent_session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  child_session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  role TEXT NOT NULL,
  task TEXT NOT NULL,
  status TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  started_at INTEGER,
  ended_at INTEGER,
  tokens INTEGER NOT NULL DEFAULT 0,
  turns INTEGER NOT NULL DEFAULT 0,
  proxy_id TEXT REFERENCES proxies(id) ON DELETE SET NULL,
  error TEXT,
  report TEXT
);

CREATE TABLE provenance (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  message_id TEXT,
  run_id TEXT NOT NULL,
  call_id TEXT,
  tool TEXT,
  decision TEXT NOT NULL,
  rule TEXT NOT NULL,
  detail TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE login_failures (
  ip TEXT PRIMARY KEY,
  failures INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE login_blacklist (
  ip TEXT PRIMARY KEY,
  failures INTEGER NOT NULL,
  created_at INTEGER NOT NULL,
  last_attempt_at INTEGER NOT NULL
);

CREATE TABLE mcp_servers (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL UNIQUE,
  transport TEXT NOT NULL CHECK (transport IN ('stdio','http')),
  command TEXT,
  args TEXT NOT NULL DEFAULT '[]',
  env TEXT NOT NULL DEFAULT '{}',
  url TEXT,
  headers TEXT NOT NULL DEFAULT '{}',
  enabled INTEGER NOT NULL DEFAULT 1,
  proxy_id TEXT REFERENCES proxies(id) ON DELETE SET NULL,
  created_at INTEGER NOT NULL,
  description TEXT NOT NULL DEFAULT ''
);

CREATE TABLE mcp_tools (
  server_id TEXT NOT NULL REFERENCES mcp_servers(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  input_schema TEXT NOT NULL DEFAULT '{}',
  effect TEXT NOT NULL DEFAULT 'exec',
  fetched_at INTEGER NOT NULL,
  PRIMARY KEY (server_id, name)
);

CREATE TABLE schedules (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1,
  project_id TEXT NOT NULL, cwd TEXT NOT NULL,
  trigger_kind TEXT NOT NULL CHECK (trigger_kind IN ('cron','webhook')),
  cron_expr TEXT NOT NULL DEFAULT '',
  event_type TEXT NOT NULL DEFAULT '',
  webhook_secret TEXT NOT NULL DEFAULT '',
  model_provider TEXT NOT NULL DEFAULT '', model TEXT NOT NULL DEFAULT '',
  reasoning_effort TEXT NOT NULL DEFAULT '', messages TEXT NOT NULL DEFAULT '[]',
  next_run_at INTEGER, last_run_at INTEGER, last_status TEXT,
  last_session_id TEXT, last_error TEXT,
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);

CREATE TABLE schedule_runs (
  id TEXT PRIMARY KEY,
  schedule_id TEXT NOT NULL REFERENCES schedules(id) ON DELETE CASCADE,
  trigger TEXT NOT NULL,
  status TEXT NOT NULL,
  session_id TEXT,
  detail TEXT,
  error TEXT,
  started_at INTEGER NOT NULL,
  ended_at INTEGER
);

CREATE INDEX idx_messages_session ON messages(session_id, created_at);
CREATE INDEX idx_messages_parent  ON messages(parent_id);
CREATE INDEX idx_messages_kind    ON messages(session_id, kind);
CREATE INDEX idx_llm_calls_session ON llm_calls(session_id, created_at DESC);
CREATE INDEX idx_llm_calls_run     ON llm_calls(run_id, turn);
CREATE INDEX idx_llm_calls_cache   ON llm_calls(session_id, compact_boundary);
CREATE INDEX idx_prompt_segments ON prompt_segments(scope, project_id, position);
CREATE INDEX idx_role_parent ON role_runs(parent_session_id, status);
CREATE INDEX idx_prov_session ON provenance(session_id, created_at);
CREATE INDEX idx_login_blacklist_created ON login_blacklist(created_at DESC);
CREATE INDEX idx_sessions_archived_order ON sessions(archived, pinned DESC, updated_at DESC);
CREATE INDEX idx_sessions_pinned_order ON sessions(pinned DESC, updated_at DESC);
CREATE INDEX idx_messages_session_kind_created ON messages(session_id, kind, created_at);
CREATE INDEX idx_llm_calls_session_run_turn ON llm_calls(session_id, run_id, turn, created_at);
CREATE INDEX idx_provenance_session_call ON provenance(session_id, call_id);

-- Default configuration and built-in prompt segments. Ids are deterministic so
-- "restore defaults" can re-insert exactly the same rows.

INSERT INTO config (scope, project_id, key, value, updated_at) VALUES
  ('global','','web.port','3000',0),
  ('global','','web.host','"127.0.0.1"',0),
  ('global','','model.provider','"openai"',0),
  ('global','','model.base_url','"https://api.openai.com/v1"',0),
  ('global','','model.model','"gpt-4.1-mini"',0),
  ('global','','model.max_output_tokens','8192',0);

INSERT INTO prompt_segments (id, scope, project_id, position, title, tag, content, enabled, builtin, updated_at) VALUES
  ('00000000000000000000000000000010','global','',10,'subagent','subagent',
   '- 子agent：你是 EMA 的主agent，负责理解目标、拆解任务、调度子agent并整合验收；实现类工作优先派发，自己只做全局判断、简单改动与最终收尾。
- 调度：跨文件、耗时、可并行或上下文大的任务用 agent spawn 派发；子agent没有预设限制，按任务难度在可用模型列表中自由选择 provider、model、reasoning_effort、max_output_tokens、temperature；任务单写清目标、范围、约束、验收标准和输出格式，大任务拆小，控制单个子任务上下文。需要并行时在同一轮一次发出多个 agent spawn（会并发执行，不要逐个等待）；有依赖的任务等前置结果再派，也可 wait=false 后 agent result 取回。可用 skill 参数把相关 skill 的提示词与脚本附加给子agent。
- 文件：读取、查看、修改、删除文件都通过 bash，用最直接的命令（如 cat、sed、rg、rm）完成，只输出必要内容以节省 token。
- 边界：子agent不能再派发子agent；关键结论自己复核，实现后验证，失败带证据退回修改；不得编造未返回的结果。
- 回答：简洁列出相关文件路径、验证结果和未完成项；可用工具以每轮「本轮可用工具」为准。',1,1,0),
  ('00000000000000000000000000000015','global','',15,'safety','safety',
   '- 只做用户要求的事，不擅自扩大范围；需求含糊、影响大或需要跨模块改动时先确认。
- 只在当前工作目录内操作，不要读取、修改或删除工作目录之外的文件；目录外文件请用户先移入工作目录。
- 不读取、打印、写入或提交密钥、令牌、密码；发现时只提醒用户，不复制或传播。
- 删除、覆盖、强推、修改系统配置、终止进程等破坏性操作，先确认状态、说明后果并取得用户同意。
- 策略审批只是防误操作的护栏，不是安全边界，不要绕过或试探；审批默认放行，只有重要、危险且不可挽回的越界操作（例如大量删除系统或项目外文件、把密钥凭据往外发送、格式化磁盘或强推丢弃改动）会被直接拒绝，其余越界操作照常发起调用；只有请求中写明「用户要求手动审批」时，审批模型才会交回用户本人手动审批。',1,1,0),
  ('00000000000000000000000000000030','global','',30,'mcp','mcp',
   '- 当前内置工具的用处（实际可用以每轮注入的「本轮可用工具」为准）：
  - bash：运行 shell 命令；读取、查看、修改、删除文件都通过 bash 用最直接的命令完成，只输出必要内容以节省 token。
  - agent：派发和管理子agent（spawn / list / result / steer / abort，可按任务指定模型、推理强度等参数与 skill）；同一轮多个 spawn 会并发执行，适合把可并行或独立子任务交给子agent。
  - toolbox：管理 MCP 服务（servers / tools / describe / add / enable / disable）；enable/disable 控制本工作区是否启用该服务；describe 返回的工具下一轮可调用。
  - skill：管理可复用提示词与脚本（list / get / add）；get 返回提示词与脚本内容，add 可新增 skill。
- MCP 工具按需加载：先用 toolbox 的 servers / tools / describe 看介绍、清单和用法；describe 返回的工具下一轮可调用，不要凭服务名猜。
- 每轮注入的「工具」片段只列出本工作区可用的 MCP 服务名与介绍；实际调用名是 mcp__<server>__<tool>，以 toolbox describe 返回的为准。',1,1,0),
  ('00000000000000000000000000000040','global','',40,'agents_md','agents_md',
   '- 项目根目录的 AGENTS.md（或 AGENTS.override.md）记录本项目的上下文、约定和进度，每轮会自动注入（用户消息后的 system 消息），照它执行，不必重复读取。
- 项目状态或约定变化时，先用 bash 查看再更新 AGENTS.md；文件不存在或为空时主动创建并写入；完成变化后及时更新，保持简洁准确。',1,1,0);
"#;

/// Session/record database schema (kept in `ema.db`).
const SESSION_INIT_SQL: &str = r#"
CREATE TABLE sessions (
  id TEXT PRIMARY KEY,
  kind TEXT NOT NULL CHECK (kind IN ('root','role')),
  parent_session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
  project_id TEXT,
  cwd TEXT NOT NULL,
  title TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  leaf_message_id TEXT,
  archived INTEGER NOT NULL DEFAULT 0,
  pinned INTEGER NOT NULL DEFAULT 0,
  proxy_id TEXT,
  meta TEXT NOT NULL DEFAULT '{}'
);

CREATE TABLE messages (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  parent_id TEXT REFERENCES messages(id),
  kind TEXT NOT NULL,
  payload TEXT NOT NULL,
  created_at INTEGER NOT NULL
);

CREATE TABLE llm_calls (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  run_id TEXT NOT NULL,
  turn INTEGER NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('chat','compact','review')),
  provider TEXT NOT NULL,
  model TEXT NOT NULL,
  endpoint TEXT NOT NULL,
  request TEXT NOT NULL,
  request_bytes INTEGER NOT NULL,
  response_raw TEXT,
  response_parsed TEXT,
  status TEXT NOT NULL CHECK (status IN ('ok','error','canceled')),
  http_status INTEGER,
  error TEXT,
  prompt_tokens INTEGER,
  completion_tokens INTEGER,
  cached_tokens INTEGER,
  cache_hit_ratio REAL,
  prompt_cache_key TEXT,
  compact_boundary INTEGER NOT NULL DEFAULT 0,
  latency_ms INTEGER,
  created_at INTEGER NOT NULL
);

CREATE TABLE role_runs (
  id TEXT PRIMARY KEY,
  parent_session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  child_session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  role TEXT NOT NULL,
  task TEXT NOT NULL,
  status TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  started_at INTEGER,
  ended_at INTEGER,
  tokens INTEGER NOT NULL DEFAULT 0,
  turns INTEGER NOT NULL DEFAULT 0,
  proxy_id TEXT,
  error TEXT,
  report TEXT
);

CREATE TABLE provenance (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  message_id TEXT,
  run_id TEXT NOT NULL,
  call_id TEXT,
  tool TEXT,
  decision TEXT NOT NULL,
  rule TEXT NOT NULL,
  detail TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE schedules (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1,
  project_id TEXT NOT NULL, cwd TEXT NOT NULL,
  trigger_kind TEXT NOT NULL CHECK (trigger_kind IN ('cron','webhook')),
  cron_expr TEXT NOT NULL DEFAULT '',
  event_type TEXT NOT NULL DEFAULT '',
  webhook_secret TEXT NOT NULL DEFAULT '',
  model_provider TEXT NOT NULL DEFAULT '', model TEXT NOT NULL DEFAULT '',
  reasoning_effort TEXT NOT NULL DEFAULT '', messages TEXT NOT NULL DEFAULT '[]',
  next_run_at INTEGER, last_run_at INTEGER, last_status TEXT,
  last_session_id TEXT, last_error TEXT,
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);

CREATE TABLE schedule_runs (
  id TEXT PRIMARY KEY,
  schedule_id TEXT NOT NULL REFERENCES schedules(id) ON DELETE CASCADE,
  trigger TEXT NOT NULL,
  status TEXT NOT NULL,
  session_id TEXT,
  detail TEXT,
  error TEXT,
  started_at INTEGER NOT NULL,
  ended_at INTEGER
);

CREATE INDEX idx_messages_session ON messages(session_id, created_at);
CREATE INDEX idx_messages_parent  ON messages(parent_id);
CREATE INDEX idx_messages_kind    ON messages(session_id, kind);
CREATE INDEX idx_llm_calls_session ON llm_calls(session_id, created_at DESC);
CREATE INDEX idx_llm_calls_run     ON llm_calls(run_id, turn);
CREATE INDEX idx_llm_calls_cache   ON llm_calls(session_id, compact_boundary);
CREATE INDEX idx_role_parent ON role_runs(parent_session_id, status);
CREATE INDEX idx_prov_session ON provenance(session_id, created_at);
CREATE INDEX idx_sessions_archived_order ON sessions(archived, pinned DESC, updated_at DESC);
CREATE INDEX idx_sessions_pinned_order ON sessions(pinned DESC, updated_at DESC);
CREATE INDEX idx_messages_session_kind_created ON messages(session_id, kind, created_at);
CREATE INDEX idx_llm_calls_session_run_turn ON llm_calls(session_id, run_id, turn, created_at);
CREATE INDEX idx_provenance_session_call ON provenance(session_id, call_id);
CREATE INDEX idx_schedule_runs_schedule ON schedule_runs(schedule_id, started_at DESC);
"#;

/// Configuration database schema (kept in `ema-config.db`).
const CONFIG_INIT_SQL: &str = r#"
CREATE TABLE proxies (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  url TEXT NOT NULL,
  no_proxy TEXT NOT NULL DEFAULT '',
  username TEXT,
  password TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE projects (
  id TEXT PRIMARY KEY,
  root TEXT NOT NULL UNIQUE,
  created_at INTEGER NOT NULL
);

CREATE TABLE config (
  scope TEXT NOT NULL CHECK (scope IN ('global','project')),
  project_id TEXT NOT NULL DEFAULT '',
  key TEXT NOT NULL,
  value TEXT NOT NULL,
  updated_at INTEGER NOT NULL,
  PRIMARY KEY (scope, project_id, key)
);

CREATE TABLE prompt_segments (
  id TEXT PRIMARY KEY,
  scope TEXT NOT NULL CHECK (scope IN ('global','project')),
  project_id TEXT NOT NULL DEFAULT '',
  position INTEGER NOT NULL,
  title TEXT NOT NULL,
  tag TEXT NOT NULL DEFAULT '',
  content TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1,
  builtin INTEGER NOT NULL DEFAULT 0,
  updated_at INTEGER NOT NULL
);

CREATE TABLE skills (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL UNIQUE,
  description TEXT NOT NULL DEFAULT '',
  role TEXT NOT NULL DEFAULT '',
  workflow TEXT NOT NULL DEFAULT '',
  steps TEXT NOT NULL DEFAULT '[]',
  prompt TEXT NOT NULL,
  script TEXT,
  scripts TEXT NOT NULL DEFAULT '[]',
  source TEXT,
  enabled INTEGER NOT NULL DEFAULT 1,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE login_failures (
  ip TEXT PRIMARY KEY,
  failures INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE login_blacklist (
  ip TEXT PRIMARY KEY,
  failures INTEGER NOT NULL,
  created_at INTEGER NOT NULL,
  last_attempt_at INTEGER NOT NULL
);

CREATE TABLE mcp_servers (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL UNIQUE,
  transport TEXT NOT NULL CHECK (transport IN ('stdio','http')),
  command TEXT,
  args TEXT NOT NULL DEFAULT '[]',
  env TEXT NOT NULL DEFAULT '{}',
  url TEXT,
  headers TEXT NOT NULL DEFAULT '{}',
  enabled INTEGER NOT NULL DEFAULT 1,
  proxy_id TEXT REFERENCES proxies(id) ON DELETE SET NULL,
  created_at INTEGER NOT NULL,
  description TEXT NOT NULL DEFAULT ''
);

CREATE TABLE mcp_tools (
  server_id TEXT NOT NULL REFERENCES mcp_servers(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  input_schema TEXT NOT NULL DEFAULT '{}',
  effect TEXT NOT NULL DEFAULT 'exec',
  fetched_at INTEGER NOT NULL,
  PRIMARY KEY (server_id, name)
);

CREATE INDEX idx_prompt_segments ON prompt_segments(scope, project_id, position);
CREATE INDEX idx_login_blacklist_created ON login_blacklist(created_at DESC);
"#;

pub const MIGRATIONS: &[(u32, &str)] = &[(LEGACY_VERSION, INIT_SQL)];

/// Current schema version of both databases.
pub const LATEST_VERSION: u32 = 72;
/// Last schema version of the legacy single-file database before the split.
pub const LEGACY_VERSION: u32 = 57;

impl Store {
    pub async fn migrate(&self) -> Result<u32, StoreError> {
        self.call(migrate_session_conn).await?;
        self.call_config(migrate_config_conn).await
    }
}

/// Initialize or verify the session/records database.
pub fn migrate_session_conn(conn: &mut rusqlite::Connection) -> Result<u32, StoreError> {
    let current: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if current > LATEST_VERSION {
        return Err(StoreError::VersionTooNew {
            found: current,
            supported: LATEST_VERSION,
        });
    }
    if current == LATEST_VERSION {
        return Ok(current);
    }
    if !table_exists(conn, "sessions")? {
        let tx = conn.transaction()?;
        tx.execute_batch(SESSION_INIT_SQL)
            .map_err(|e| StoreError::Migrate(format!("init session schema: {e}")))?;
        tx.pragma_update(None, "user_version", LATEST_VERSION)?;
        tx.commit()
            .map_err(|e| StoreError::Migrate(format!("commit session init: {e}")))?;
        return Ok(LATEST_VERSION);
    }
    if table_exists(conn, "config")? {
        return Err(StoreError::Migrate(
            "legacy single database still contains config tables; open it through Store::open"
                .into(),
        ));
    }
    if current >= LEGACY_VERSION {
        if current < 72
            && table_exists(conn, "schedules")?
            && table_columns_conn(conn, "schedules")?
                .iter()
                .any(|c| c == "event_command")
        {
            conn.pragma_update(None, "foreign_keys", "OFF")?;
            let result = (|| -> Result<(), StoreError> {
                let tx = conn.transaction()?;
                migrate_schedules_webhook(&tx)?;
                tx.commit()
                    .map_err(|e| StoreError::Migrate(format!("commit schedules webhook upgrade: {e}")))?;
                Ok(())
            })();
            let restore = conn.pragma_update(None, "foreign_keys", "ON");
            match result {
                Ok(()) => restore?,
                Err(e) => {
                    let _ = restore;
                    return Err(e);
                }
            }
        }
        let tx = conn.transaction()?;
        if current < 68 {
            migrate_schedules(&tx)?;
        }
        if current < 69 {
            migrate_schedule_messages(&tx)?;
        }
        if current < 70 {
            migrate_schedule_next_run_beijing(&tx)?;
        }
        tx.pragma_update(None, "user_version", LATEST_VERSION)?;
        tx.commit()
            .map_err(|e| StoreError::Migrate(format!("commit session upgrade: {e}")))?;
        return Ok(LATEST_VERSION);
    }
    migrate_split_main_conn(conn)
}

/// Initialize the configuration database with built-in defaults.
pub fn migrate_config_conn(conn: &mut rusqlite::Connection) -> Result<u32, StoreError> {
    let current: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if current > LATEST_VERSION {
        return Err(StoreError::VersionTooNew {
            found: current,
            supported: LATEST_VERSION,
        });
    }
    if current == LATEST_VERSION {
        return Ok(current);
    }
    if current >= LEGACY_VERSION {
        let tx = conn.transaction()?;
        if current < 58 {
            migrate_prompt_definition(&tx)?;
        }
        if current < 59 {
            migrate_compact_definition(&tx)?;
        }
        if current < 60 {
            migrate_skill_extraction_fields(&tx)?;
        }
        if current < 61 {
            migrate_definition_agents_sync(&tx)?;
        }
        if current < 62 {
            migrate_definition_subagent_scenarios(&tx)?;
        }
        if current < 63 {
            migrate_builtin_tools_skill_guidance(&tx)?;
        }
        if current < 64 {
            migrate_builtin_tools_subagent_scope(&tx)?;
        }
        if current < 65 {
            migrate_remove_injected_segments(&tx)?;
        }
        if current < 66 {
            migrate_default_approval_prompt(&tx)?;
        }
        if current < 67 {
            migrate_default_compact_prompt(&tx)?;
        }
        if current < 68 {
            migrate_opening_segment(&tx)?;
        }
        if current < 71 {
            migrate_two_state_approval_and_opening(&tx)?;
        }
        tx.pragma_update(None, "user_version", LATEST_VERSION)?;
        tx.commit()
            .map_err(|e| StoreError::Migrate(format!("commit config upgrade: {e}")))?;
        return Ok(LATEST_VERSION);
    }
    if current != 0 {
        return Err(StoreError::Migrate(format!(
            "unexpected config database schema version {current}"
        )));
    }
    let tx = conn.transaction()?;
    tx.execute_batch(CONFIG_INIT_SQL)
        .map_err(|e| StoreError::Migrate(format!("init config schema: {e}")))?;
    for (key, value) in [
        ("web.port", "3000"),
        ("web.host", "\"127.0.0.1\""),
        ("model.provider", "\"openai\""),
        ("model.base_url", "\"https://api.openai.com/v1\""),
        ("model.model", "\"gpt-4.1-mini\""),
        ("model.max_output_tokens", "8192"),
    ] {
        tx.execute(
            "INSERT INTO config (scope, project_id, key, value, updated_at) \
             VALUES ('global','',?1,?2,0)",
            rusqlite::params![key, value],
        )?;
    }
    for (position, title, tag, content) in crate::store::prompt_repo::DEFAULT_SEGMENTS {
        let id = format!("{:032}", position);
        tx.execute(
            "INSERT INTO prompt_segments (id, scope, project_id, position, title, tag, \
             content, enabled, builtin, updated_at) \
             VALUES (?1,'global','',?2,?3,?4,?5,1,1,0)",
            rusqlite::params![id, position, title, tag, content],
        )?;
    }
    tx.pragma_update(None, "user_version", LATEST_VERSION)?;
    tx.commit()
        .map_err(|e| StoreError::Migrate(format!("commit config init: {e}")))?;
    Ok(LATEST_VERSION)
}

/// Strip configuration tables from the legacy main database and rebuild the
/// session tables without cross-database foreign keys.
pub fn migrate_split_main_conn(conn: &mut rusqlite::Connection) -> Result<u32, StoreError> {
    conn.pragma_update(None, "foreign_keys", "OFF")?;
    let result = (|| -> Result<u32, StoreError> {
        let tx = conn.transaction()?;
        tx.execute_batch(
            "DROP TABLE IF EXISTS mcp_tools;
             DROP TABLE IF EXISTS mcp_servers;
             DROP TABLE IF EXISTS skills;
             DROP TABLE IF EXISTS prompt_segments;
             DROP TABLE IF EXISTS config;
             DROP TABLE IF EXISTS proxies;
             DROP TABLE IF EXISTS projects;
             DROP TABLE IF EXISTS login_failures;
             DROP TABLE IF EXISTS login_blacklist;",
        )?;
        if table_exists(&tx, "sessions")? {
            tx.execute_batch(
                "CREATE TABLE sessions_new (
                   id TEXT PRIMARY KEY,
                   kind TEXT NOT NULL CHECK (kind IN ('root','role')),
                   parent_session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
                   project_id TEXT,
                   cwd TEXT NOT NULL,
                   title TEXT,
                   created_at INTEGER NOT NULL,
                   updated_at INTEGER NOT NULL,
                   leaf_message_id TEXT,
                   archived INTEGER NOT NULL DEFAULT 0,
                   pinned INTEGER NOT NULL DEFAULT 0,
                   proxy_id TEXT,
                   meta TEXT NOT NULL DEFAULT '{}'
                 );
                 INSERT INTO sessions_new (id, kind, parent_session_id, project_id, cwd, title,
                   created_at, updated_at, leaf_message_id, archived, pinned, proxy_id, meta)
                 SELECT id, kind, parent_session_id, project_id, cwd, title,
                   created_at, updated_at, leaf_message_id, archived, pinned, proxy_id, meta
                 FROM sessions;
                 DROP TABLE sessions;
                 ALTER TABLE sessions_new RENAME TO sessions;
                 CREATE INDEX IF NOT EXISTS idx_sessions_archived_order
                   ON sessions(archived, pinned DESC, updated_at DESC);
                 CREATE INDEX IF NOT EXISTS idx_sessions_pinned_order
                   ON sessions(pinned DESC, updated_at DESC);",
            )?;
        }
        if table_exists(&tx, "role_runs")? {
            tx.execute_batch(
                "CREATE TABLE role_runs_new (
                   id TEXT PRIMARY KEY,
                   parent_session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                   child_session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                   role TEXT NOT NULL,
                   task TEXT NOT NULL,
                   status TEXT NOT NULL,
                   created_at INTEGER NOT NULL,
                   started_at INTEGER,
                   ended_at INTEGER,
                   tokens INTEGER NOT NULL DEFAULT 0,
                   turns INTEGER NOT NULL DEFAULT 0,
                   proxy_id TEXT,
                   error TEXT,
                   report TEXT
                 );
                 INSERT INTO role_runs_new (id, parent_session_id, child_session_id, role, task,
                   status, created_at, started_at, ended_at, tokens, turns, proxy_id, error, report)
                 SELECT id, parent_session_id, child_session_id, role, task,
                   status, created_at, started_at, ended_at, tokens, turns, proxy_id, error, report
                 FROM role_runs;
                 DROP TABLE role_runs;
                 ALTER TABLE role_runs_new RENAME TO role_runs;
                 CREATE INDEX IF NOT EXISTS idx_role_parent
                   ON role_runs(parent_session_id, status);",
            )?;
        }
        migrate_schedules(&tx)?;
        migrate_schedules_webhook(&tx)?;
        migrate_schedule_messages(&tx)?;
        migrate_schedule_next_run_beijing(&tx)?;
        tx.pragma_update(None, "user_version", LATEST_VERSION)?;
        tx.commit()
            .map_err(|e| StoreError::Migrate(format!("commit split migration: {e}")))?;
        Ok(LATEST_VERSION)
    })();
    let restore = conn.pragma_update(None, "foreign_keys", "ON");
    match result {
        Ok(v) => {
            restore?;
            Ok(v)
        }
        Err(e) => {
            let _ = restore;
            Err(e)
        }
    }
}

/// Upgrade a legacy single-file database to its last pre-split version.
pub fn migrate_legacy_conn(conn: &mut rusqlite::Connection) -> Result<u32, StoreError> {
    let current: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if current > LEGACY_VERSION {
        return Err(StoreError::VersionTooNew {
            found: current,
            supported: LEGACY_VERSION,
        });
    }
    if current == LEGACY_VERSION {
        return Ok(current);
    }
    let tx = conn.transaction()?;
    // Existing databases only need the retired built-in role_tools segment
    // removed; fresh databases still get the full schema below.
    let has_prompt_segments: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'prompt_segments')",
        [],
        |r| r.get(0),
    )?;
    if has_prompt_segments {
        tx.execute(
            "DELETE FROM prompt_segments WHERE builtin = 1 AND title = 'role_tools'",
            [],
        )?;
        // Refresh the built-in role rules only when the user has not edited them.
        tx.execute(
            "UPDATE prompt_segments SET content = ?1 \
             WHERE builtin = 1 AND title = 'role' AND content IN (?2, ?3, ?4, ?5)",
            rusqlite::params![
                crate::model::prompt::LEGACY_DEFAULT_ROLE,
                PREVIOUS_DEFAULT_ROLE,
                SHORT_LEGACY_ROLE,
                COMMANDER_ROLE,
                CONCISE_COMMANDER_ROLE
            ],
        )?;
        // Same for the built-in safety rules, whose approval sentence follows
        // the built-in AI approval prompt.
        tx.execute(
            "UPDATE prompt_segments SET content = ?1 \
             WHERE builtin = 1 AND title = 'safety' AND content IN (?2, ?3)",
            rusqlite::params![
                crate::model::prompt::LEGACY_DEFAULT_SAFETY,
                PREVIOUS_DEFAULT_SAFETY,
                OLDER_DEFAULT_SAFETY
            ],
        )?;
        migrate_remove_task(&tx)?;
    } else {
        tx.execute_batch(MIGRATIONS[0].1)
            .map_err(|e| StoreError::Migrate(format!("init schema: {e}")))?;
    }
    if current < 48 {
        migrate_builtin_roles(&tx)?;
    }
    if current < 49 {
        migrate_perf_indexes(&tx)?;
    }
    if current < 50 {
        migrate_role_report(&tx)?;
    }
    if current < 53 {
        migrate_subagents(&tx)?;
    }
    if current < 54 {
        migrate_remove_telemetry(&tx)?;
    }
    if current < 55 {
        migrate_remove_summary_compact_at(&tx)?;
    }
    if current < 56 {
        migrate_tool_refactor(&tx)?;
    }
    if current < 57 {
        migrate_prompt_definition(&tx)?;
    }
    tx.pragma_update(None, "user_version", LEGACY_VERSION)?;
    tx.commit()
        .map_err(|e| StoreError::Migrate(format!("commit init: {e}")))?;
    Ok(LEGACY_VERSION)
}

/// Tool-system refactor: create the skills table, move the bash command
/// whitelist from `policy.readonly_commands` to `tools.readonly_commands`,
/// and refresh built-in prompts that still describe the retired file tools.
fn migrate_tool_refactor(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS skills (
           id TEXT PRIMARY KEY,
           name TEXT NOT NULL UNIQUE,
           description TEXT NOT NULL DEFAULT '',
           prompt TEXT NOT NULL,
           script TEXT,
           enabled INTEGER NOT NULL DEFAULT 1,
           created_at INTEGER NOT NULL,
           updated_at INTEGER NOT NULL
         );",
    )?;
    if table_exists(tx, "config")? {
        let moved: Option<String> = {
            let mut stmt = tx.prepare(
                "SELECT value FROM config WHERE scope = 'global' AND project_id = '' \
                 AND key = 'policy.readonly_commands'",
            )?;
            let mut rows = stmt.query([])?;
            match rows.next()? {
                Some(row) => Some(row.get(0)?),
                None => None,
            }
        };
        if let Some(value) = moved {
            tx.execute(
                "INSERT INTO config (scope, project_id, key, value, updated_at) \
                 SELECT 'global', '', 'tools.readonly_commands', ?1, ?2 \
                 WHERE NOT EXISTS (SELECT 1 FROM config WHERE scope = 'global' \
                   AND project_id = '' AND key = 'tools.readonly_commands')",
                rusqlite::params![value, crate::store::now_ms()],
            )?;
            tx.execute(
                "DELETE FROM config WHERE scope = 'global' AND project_id = '' \
                 AND key = 'policy.readonly_commands'",
                [],
            )?;
        }
    }
    if table_exists(tx, "prompt_segments")? {
        tx.execute(
            "UPDATE prompt_segments SET content = ?1 \
             WHERE builtin = 1 AND title = 'subagent' AND content = ?2",
            rusqlite::params![
                crate::model::prompt::LEGACY_DEFAULT_ROLE,
                OLD_DEFAULT_ROLE_AGENT
            ],
        )?;
        tx.execute(
            "UPDATE prompt_segments SET content = ?1 \
             WHERE builtin = 1 AND title = 'safety' AND content = ?2",
            rusqlite::params![
                crate::model::prompt::LEGACY_DEFAULT_SAFETY,
                OLD_DEFAULT_SAFETY_FILE_TOOLS
            ],
        )?;
        tx.execute(
            "UPDATE prompt_segments SET content = ?1 \
             WHERE builtin = 1 AND title = 'mcp' AND content = ?2",
            rusqlite::params![
                crate::model::prompt::LEGACY_DEFAULT_MCP,
                OLD_DEFAULT_MCP_SIX_TOOLS
            ],
        )?;
        tx.execute(
            "UPDATE prompt_segments SET content = ?1 \
             WHERE builtin = 1 AND title = 'agents_md' AND content = ?2",
            rusqlite::params![
                crate::model::prompt::LEGACY_DEFAULT_AGENTS_MD,
                OLD_DEFAULT_AGENTS_MD_READ
            ],
        )?;
    }
    // Drop file tools from stored tool allowlists; every built-in is enabled
    // by default now, so an old explicit list only needs the retired names
    // removed and the four current names kept.
    if table_exists(tx, "config")? {
        let mut rows = Vec::new();
        {
            let mut stmt =
                tx.prepare("SELECT rowid, value FROM config WHERE key = 'tools.enabled'")?;
            let mapped =
                stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            for row in mapped {
                rows.push(row?);
            }
        }
        for (rowid, value) in rows {
            let Ok(mut parsed) = serde_json::from_str::<serde_json::Value>(&value) else {
                continue;
            };
            let Some(items) = parsed.as_array_mut() else {
                continue;
            };
            let before = items.clone();
            items.retain(|item| {
                let Some(name) = item.as_str() else { return true };
                matches!(
                    name,
                    "bash" | "agent" | "subagent" | "role" | "toolbox" | "skill"
                )
            });
            for item in items.iter_mut() {
                if item.as_str() == Some("subagent") || item.as_str() == Some("role") {
                    *item = serde_json::Value::String("agent".into());
                }
            }
            if *items != before {
                let encoded = serde_json::to_string(&parsed)?;
                tx.execute(
                    "UPDATE config SET value = ?1, updated_at = ?2 WHERE rowid = ?3",
                    rusqlite::params![encoded, crate::store::now_ms(), rowid],
                )?;
            }
        }
    }
    Ok(())
}

const OLD_DEFAULT_ROLE_COMMANDER_PARALLEL: &str = "- 角色：你是 EMA 的指挥官，负责理解目标、拆解任务、调度角色并整合验收；实现类工作优先派发，自己只做全局判断、简单改动与最终收尾。\n- 调度：跨文件、耗时、可并行或上下文大的任务用 role 派发：调研/规划/设计/审查/验收交给只读角色，实现交给 dev，测试交给 test；任务单写清目标、范围、约束、验收标准和输出格式，大任务拆小，控制单个子任务上下文。需要并行时在同一轮一次发出多个 role spawn（会并发执行，不要逐个等待）；有依赖的任务等前置结果再派，也可 wait=false 后 role result 取回。\n- 闭环：同步 spawn 直接取报告，wait=false 后用 role result 取回；关键结论自己复核，实现后经 test/review/acceptance 验证，失败带证据退回 dev；不得编造未返回的结果。\n- 回答：简洁列出相关文件路径、验证结果和未完成项；可用工具以每轮「本轮可用工具」为准。";

const OLD_DEFAULT_MCP_MCP_ONLY: &str = "- MCP 工具按需加载：先用 toolbox 的 servers / tools / describe 看介绍、清单和用法；describe 返回的工具下一轮可调用，不要凭服务名猜。\n- 每轮注入的「工具」片段只列出本工作区可用的 MCP 服务名与介绍；实际调用名是 mcp__<server>__<tool>，以 toolbox describe 返回的为准。";

const OLDER_DEFAULT_AGENTS_MD: &str = "- 项目根目录的 AGENTS.md 记录本项目的上下文和进度，每轮自动注入（用户消息后的 system 消息），照它执行不必自己读取；项目变动时先 read 再更新，文件不存在或为空时主动创建并写入，完成变化后都要更新它。";

const OLD_DEFAULT_ROLE_AGENT: &str = "- 子agent：你是 EMA 的主agent，负责理解目标、拆解任务、调度子agent并整合验收；实现类工作优先派发，自己只做全局判断、简单改动与最终收尾。\n- 调度：跨文件、耗时、可并行或上下文大的任务用 subagent spawn 派发；子agent没有预设限制，按任务难度在可用模型列表中自由选择 provider、model、reasoning_effort、max_output_tokens、temperature；任务单写清目标、范围、约束、验收标准和输出格式，大任务拆小，控制单个子任务上下文。需要并行时在同一轮一次发出多个 subagent spawn（会并发执行，不要逐个等待）；有依赖的任务等前置结果再派，也可 wait=false 后 subagent result 取回。\n- 边界：子agent不能再派发子agent；关键结论自己复核，实现后验证，失败带证据退回修改；不得编造未返回的结果。\n- 回答：简洁列出相关文件路径、验证结果和未完成项；可用工具以每轮「本轮可用工具」为准。";

const OLD_DEFAULT_SAFETY_FILE_TOOLS: &str = "- 只做用户要求的事，不擅自扩大范围；需求含糊、影响大或需要跨模块改动时先确认。\n- 只在当前工作目录内操作：read/write/edit 访问 ..、绝对路径、逃出工作目录的符号链接或 .ema/ 会被路径守卫直接拒绝，人工或 AI 审批都无法放行；目录外文件请用户先移入工作目录。\n- 不读取、打印、写入或提交密钥、令牌、密码；发现时只提醒用户，不复制或传播。\n- 删除、覆盖、强推、修改系统配置、终止进程等破坏性操作，先确认状态、说明后果并取得用户同意。\n- 策略审批只是防误操作的护栏，不是安全边界，不要绕过或试探；审批默认放行，只有重要、危险且不可挽回的越界操作（例如大量删除系统或项目外文件、把密钥凭据往外发送、格式化磁盘或强推丢弃改动）会被直接拒绝，其余越界操作照常发起调用；只有请求中写明「用户要求手动审批」时，审批模型才会交回用户本人手动审批。";

const OLD_DEFAULT_MCP_SIX_TOOLS: &str = "- 当前内置工具的用处（实际可用以每轮注入的「本轮可用工具」为准）：\n  - read：读取工作目录内的文本文件或图片；可用 offset/limit 分段读取，numbered 显示行号。\n  - write：新建或整份覆盖文件；父目录必须已存在，覆盖已有文件前需先 read。\n  - edit：定点修改文件；replace 按唯一文本替换，insert / delete / replace_lines 按 1 基行号操作；修改前需先 read。\n  - bash：运行 shell 命令，用于 ls、rg、find、测试、构建等。\n  - subagent：派发和管理子agent（spawn / list / result / steer / abort，可按任务指定模型与参数）；同一轮多个 spawn 会并发执行，适合把可并行或独立子任务交给子agent。\n  - toolbox：按需查看 MCP 服务与工具（servers / tools / describe）；describe 返回的工具下一轮可调用。\n- MCP 工具按需加载：先用 toolbox 的 servers / tools / describe 看介绍、清单和用法；describe 返回的工具下一轮可调用，不要凭服务名猜。\n- 每轮注入的「工具」片段只列出本工作区可用的 MCP 服务名与介绍；实际调用名是 mcp__<server>__<tool>，以 toolbox describe 返回的为准。";

const OLD_DEFAULT_AGENTS_MD_READ: &str = "- 项目根目录的 AGENTS.md（或 AGENTS.override.md）记录本项目的上下文、约定和进度，每轮会自动注入（用户消息后的 system 消息），照它执行，不必重复读取。\n- 项目状态或约定变化时，先 read 再更新 AGENTS.md；文件不存在或为空时主动创建并写入；完成变化后及时更新，保持简洁准确。";

/// Remove retired telemetry logging config rows.
fn migrate_remove_telemetry(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    if table_exists(tx, "config")? {
        tx.execute("DELETE FROM config WHERE key LIKE 'telemetry.%'", [])?;
    }
    Ok(())
}

/// Remove the retired summary-chain merge ratio config row.
fn migrate_remove_summary_compact_at(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    if table_exists(tx, "config")? {
        tx.execute(
            "DELETE FROM config WHERE key = 'context.summary_compact_at'",
            [],
        )?;
    }
    Ok(())
}

/// Rename the built-in role prompt segment to subagent, refresh its default
/// text, retire all `roles.*` config rows and migrate `tools.enabled` entries.
fn migrate_subagents(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    if table_exists(tx, "prompt_segments")? {
        tx.execute(
            "UPDATE prompt_segments SET content = ?1 \
             WHERE builtin = 1 AND title = 'role' AND content IN (?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                crate::model::prompt::LEGACY_DEFAULT_ROLE,
                PREVIOUS_DEFAULT_ROLE,
                SHORT_LEGACY_ROLE,
                COMMANDER_ROLE,
                CONCISE_COMMANDER_ROLE,
                crate::model::prompt::LEGACY_DEFAULT_ROLE
            ],
        )?;
        tx.execute(
            "UPDATE prompt_segments SET title = 'subagent', \
             tag = CASE WHEN tag = 'role' THEN 'subagent' ELSE tag END \
             WHERE builtin = 1 AND title = 'role'",
            [],
        )?;
        tx.execute(
            "UPDATE prompt_segments SET content = replace(content, ?1, ?2) \
             WHERE builtin = 1 AND title = 'mcp'",
            rusqlite::params![
                "  - role：派发和管理子角色（spawn / list / result / steer / abort）；同一轮多个 spawn 会并发执行，适合把可并行或独立子任务交给其他角色。",
                "  - subagent：派发和管理子agent（spawn / list / result / steer / abort，可按任务指定模型与参数）；同一轮多个 spawn 会并发执行，适合把可并行或独立子任务交给子agent。"
            ],
        )?;
    }
    if table_exists(tx, "config")? {
        tx.execute("DELETE FROM config WHERE key LIKE 'roles.%'", [])?;
        let mut rows = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT rowid, value FROM config WHERE key = 'tools.enabled'",
            )?;
            let mapped = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            for row in mapped {
                rows.push(row?);
            }
        }
        for (rowid, value) in rows {
            let Ok(mut parsed) = serde_json::from_str::<serde_json::Value>(&value) else {
                continue;
            };
            let Some(items) = parsed.as_array_mut() else {
                continue;
            };
            let mut changed = false;
            for item in items.iter_mut() {
                if item.as_str() == Some("role") {
                    *item = serde_json::Value::String("subagent".into());
                    changed = true;
                }
            }
            if changed {
                let encoded = serde_json::to_string(&parsed)?;
                tx.execute(
                    "UPDATE config SET value = ?1, updated_at = ?2 WHERE rowid = ?3",
                    rusqlite::params![encoded, crate::store::now_ms(), rowid],
                )?;
            }
        }
    }
    Ok(())
}

/// Databases created before built-in role profiles existed often store an
/// explicit empty `roles.profiles` map (or the old four-empty-profile seed).
/// Drop only those placeholder rows so the new built-in roles and prompts take
/// effect; customized profile maps are preserved untouched.
fn migrate_builtin_roles(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    if !table_exists(tx, "config")? {
        return Ok(());
    }
    let mut rows = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT value FROM config \
             WHERE scope = 'global' AND project_id = '' AND key = 'roles.profiles'",
        )?;
        let mapped = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for value in mapped {
            rows.push(value?);
        }
    }
    for value in rows {
        let is_empty = serde_json::from_str::<serde_json::Value>(&value)
            .ok()
            .is_some_and(|v| is_placeholder_profiles(&v));
        if is_empty {
            tx.execute(
                "DELETE FROM config WHERE scope = 'global' AND project_id = '' \
                 AND key = 'roles.profiles'",
                [],
            )?;
        }
    }
    Ok(())
}

/// Persist each role run's final report so detached runs can be collected
/// later with `role op=result`.
fn migrate_role_report(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    if !table_exists(tx, "role_runs")? {
        return Ok(());
    }
    let cols = table_columns(tx, "role_runs")?;
    if !cols.iter().any(|(col, _)| col == "report") {
        tx.execute("ALTER TABLE role_runs ADD COLUMN report TEXT", [])?;
    }
    Ok(())
}

/// Indexes for the session/request/audit screens, which read newest-first
/// slices and join tool calls with results and provenance.
fn migrate_perf_indexes(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    if !table_exists(tx, "sessions")? {
        return Ok(());
    }
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_sessions_archived_order \
             ON sessions(archived, pinned DESC, updated_at DESC); \
         CREATE INDEX IF NOT EXISTS idx_sessions_pinned_order \
             ON sessions(pinned DESC, updated_at DESC); \
         CREATE INDEX IF NOT EXISTS idx_messages_session_kind_created \
             ON messages(session_id, kind, created_at); \
         CREATE INDEX IF NOT EXISTS idx_llm_calls_session_run_turn \
             ON llm_calls(session_id, run_id, turn, created_at); \
         CREATE INDEX IF NOT EXISTS idx_provenance_session_call \
             ON provenance(session_id, call_id);",
    )?;
    Ok(())
}

fn is_placeholder_profiles(value: &serde_json::Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    if map.is_empty() {
        return true;
    }
    const LEGACY: [&str; 4] = ["explore", "plan", "review", "general"];
    map.len() == LEGACY.len()
        && LEGACY.iter().all(|name| {
            map.get(*name)
                .and_then(serde_json::Value::as_object)
                .is_some_and(|p| p.is_empty())
        })
}

fn table_columns(
    tx: &rusqlite::Transaction<'_>,
    table: &str,
) -> Result<Vec<(String, bool)>, StoreError> {
    let sql = format!("PRAGMA table_info({table})");
    let mut stmt = tx.prepare(&sql)?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(1)?, row.get::<_, i64>(3)? != 0))
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// Column names of `table` as seen by a plain connection (not a transaction).
fn table_columns_conn(
    conn: &rusqlite::Connection,
    table: &str,
) -> Result<Vec<String>, StoreError> {
    let sql = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

pub(crate) fn table_exists(conn: &rusqlite::Connection, table: &str) -> Result<bool, StoreError> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [table],
        |row| row.get::<_, i64>(0),
    )? != 0)
}

/// Remove the retired task subsystem: its tables/indexes, the built-in task
/// tool description, and `"task"` references in saved tool allowlists.
fn migrate_remove_task(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    if table_exists(tx, "tasks")?
        || table_exists(tx, "task_runs")?
        || table_exists(tx, "task_queue")?
    {
        tx.execute_batch(
            "DROP INDEX IF EXISTS idx_tasks_due; \
             DROP INDEX IF EXISTS idx_tasks_created; \
             DROP INDEX IF EXISTS idx_task_runs_task; \
             DROP INDEX IF EXISTS idx_task_queue_task; \
             DROP TABLE IF EXISTS task_queue; \
             DROP TABLE IF EXISTS task_runs; \
             DROP TABLE IF EXISTS tasks;",
        )?;
    }
    if table_exists(tx, "prompt_segments")? {
        const TASK_LINE: &str = "  - task：创建和管理定时任务或事件触发任务（create / list / update / delete / run / pause / resume）。\n";
        tx.execute(
            "UPDATE prompt_segments SET content = REPLACE(content, ?1, '') \
             WHERE builtin = 1 AND title = 'mcp' AND instr(content, ?1) > 0",
            [TASK_LINE],
        )?;
    }
    if !table_exists(tx, "config")? {
        return Ok(());
    }
    let mut rows = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT rowid, key, value FROM config \
             WHERE key IN ('tools.enabled', 'roles.profiles')",
        )?;
        let mapped = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in mapped {
            rows.push(row?);
        }
    }
    for (rowid, key, raw) in rows {
        let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        let mut changed = false;
        if key == "tools.enabled" {
            if let Some(list) = value.as_array_mut() {
                let before = list.len();
                list.retain(|v| v.as_str() != Some("task"));
                changed = list.len() != before;
            }
        } else if let Some(profiles) = value.as_object_mut() {
            for profile in profiles.values_mut() {
                if let Some(list) = profile.get_mut("tools").and_then(|v| v.as_array_mut()) {
                    let before = list.len();
                    list.retain(|v| v.as_str() != Some("task"));
                    changed |= list.len() != before;
                }
            }
        }
        if changed {
            let encoded = serde_json::to_string(&value)?;
            tx.execute(
                "UPDATE config SET value = ?1, updated_at = ?2 WHERE rowid = ?3",
                rusqlite::params![encoded, crate::store::now_ms(), rowid],
            )?;
        }
    }
    Ok(())
}


#[derive(Debug, Clone)]
struct PromptRow {
    id: String,
    scope: String,
    project_id: String,
    position: i64,
    title: String,
    tag: String,
    content: String,
    enabled: bool,
    builtin: bool,
}

fn is_legacy_definition_title(title: &str) -> bool {
    matches!(title, "subagent" | "role" | "safety" | "agents_md")
}

fn definition_rank(title: &str) -> u8 {
    match title {
        "subagent" | "role" => 0,
        "safety" => 1,
        "agents_md" => 2,
        _ => 3,
    }
}

fn legacy_definition_is_default(title: &str, content: &str) -> bool {
    match title {
        "subagent" | "role" => [
            crate::model::prompt::LEGACY_DEFAULT_ROLE,
            OLD_DEFAULT_ROLE_AGENT,
            OLD_DEFAULT_ROLE_COMMANDER_PARALLEL,
            PREVIOUS_DEFAULT_ROLE,
            SHORT_LEGACY_ROLE,
            COMMANDER_ROLE,
            CONCISE_COMMANDER_ROLE,
        ]
        .contains(&content),
        "safety" => [
            crate::model::prompt::LEGACY_DEFAULT_SAFETY,
            OLD_DEFAULT_SAFETY_FILE_TOOLS,
            PREVIOUS_DEFAULT_SAFETY,
            OLDER_DEFAULT_SAFETY,
        ]
        .contains(&content),
        "agents_md" => [
            crate::model::prompt::LEGACY_DEFAULT_AGENTS_MD,
            OLD_DEFAULT_AGENTS_MD_READ,
            OLDER_DEFAULT_AGENTS_MD,
        ]
        .contains(&content),
        _ => false,
    }
}

fn legacy_mcp_is_default(content: &str) -> bool {
    [
        crate::model::prompt::LEGACY_DEFAULT_MCP,
        OLD_DEFAULT_MCP_SIX_TOOLS,
        OLD_DEFAULT_MCP_MCP_ONLY,
    ]
    .contains(&content)
}

fn insert_prompt_row(
    tx: &rusqlite::Transaction<'_>,
    scope: &str,
    project_id: &str,
    position: i64,
    title: &str,
    tag: &str,
    content: &str,
    enabled: bool,
    builtin: bool,
    preferred_id: &str,
    now: i64,
) -> Result<(), StoreError> {
    let taken: i64 = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM prompt_segments WHERE id = ?1)",
        [preferred_id],
        |r| r.get(0),
    )?;
    let id = if taken == 0 {
        preferred_id.to_string()
    } else {
        crate::model::ids::new_hex_id()
    };
    tx.execute(
        "INSERT INTO prompt_segments (id, scope, project_id, position, title, tag, content, \
         enabled, builtin, updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        rusqlite::params![
            id,
            scope,
            project_id,
            position,
            title,
            tag,
            content,
            crate::store::bool_int(enabled),
            crate::store::bool_int(builtin),
            now
        ],
    )?;
    Ok(())
}

/// Merge the old built-in sub-agent/safety/AGENTS.md segments into a single
/// `definition` segment and turn the old `mcp` segment into the built-in tool
/// guide. User-edited text is preserved by concatenating the old contents.
fn migrate_prompt_definition(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    if !table_exists(tx, "prompt_segments")? {
        return Ok(());
    }
    let mut rows = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT id, scope, project_id, position, title, tag, content, enabled, builtin \
             FROM prompt_segments ORDER BY scope, project_id, position, id",
        )?;
        let mapped = stmt.query_map([], |r| {
            Ok(PromptRow {
                id: r.get(0)?,
                scope: r.get(1)?,
                project_id: r.get(2)?,
                position: r.get(3)?,
                title: r.get(4)?,
                tag: r.get(5)?,
                content: r.get(6)?,
                enabled: crate::store::int_bool(r.get(7)?),
                builtin: crate::store::int_bool(r.get(8)?),
            })
        })?;
        for row in mapped {
            rows.push(row?);
        }
    }
    let mut groups: Vec<((String, String), Vec<PromptRow>)> = Vec::new();
    for row in rows {
        let key = (row.scope.clone(), row.project_id.clone());
        if let Some((_, list)) = groups.iter_mut().find(|(k, _)| *k == key) {
            list.push(row);
        } else {
            groups.push((key, vec![row]));
        }
    }
    let now = crate::store::now_ms();
    for ((scope, project_id), group) in groups {
        let is_global = scope == "global" && project_id.is_empty();
        let mut def_sources: Vec<&PromptRow> = group
            .iter()
            .filter(|r| is_legacy_definition_title(&r.title))
            .collect();
        def_sources.sort_by(|a, b| {
            (definition_rank(&a.title), a.position, &a.id).cmp(&(
                definition_rank(&b.title),
                b.position,
                &b.id,
            ))
        });
        let existing_def = group.iter().find(|r| r.title == "definition");
        if !def_sources.is_empty() || (is_global && existing_def.is_none()) {
            let all_default = !def_sources.is_empty()
                && def_sources
                    .iter()
                    .all(|r| legacy_definition_is_default(&r.title, &r.content));
            let merged = if def_sources.is_empty() || all_default {
                crate::model::prompt::LEGACY_DEFAULT_DEFINITION.to_string()
            } else {
                def_sources
                    .iter()
                    .map(|r| r.content.trim())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let enabled = def_sources.first().map(|r| r.enabled).unwrap_or(true);
            let builtin =
                def_sources.iter().any(|r| r.builtin) || (is_global && def_sources.is_empty());
            if let Some(target) = existing_def {
                let mut content = target.content.clone();
                let mut changed = false;
                if !def_sources.is_empty() {
                    if content.trim().is_empty() {
                        content = merged.clone();
                        changed = true;
                    } else if !all_default && !content.contains(&merged) {
                        content = format!("{}\n{}", content.trim_end(), merged);
                        changed = true;
                    }
                }
                if changed {
                    tx.execute(
                        "UPDATE prompt_segments SET content = ?2, updated_at = ?3 WHERE id = ?1",
                        rusqlite::params![target.id, content, now],
                    )?;
                }
                for row in def_sources {
                    tx.execute(
                        "DELETE FROM prompt_segments WHERE id = ?1",
                        [&row.id],
                    )?;
                }
            } else if let Some(primary) = def_sources.first() {
                tx.execute(
                    "UPDATE prompt_segments SET title = 'definition', tag = 'definition', \
                     position = 10, content = ?2, enabled = ?3, builtin = ?4, updated_at = ?5 \
                     WHERE id = ?1",
                    rusqlite::params![
                        primary.id,
                        merged,
                        crate::store::bool_int(enabled),
                        crate::store::bool_int(builtin),
                        now
                    ],
                )?;
                for row in def_sources.iter().skip(1) {
                    tx.execute(
                        "DELETE FROM prompt_segments WHERE id = ?1",
                        [&row.id],
                    )?;
                }
            } else {
                let preferred = format!("{:032}", 10);
                insert_prompt_row(
                    tx,
                    &scope,
                    &project_id,
                    10,
                    "definition",
                    "definition",
                    &crate::model::prompt::LEGACY_DEFAULT_DEFINITION,
                    true,
                    true,
                    &preferred,
                    now,
                )?;
            }
        }

        let mcp_rows: Vec<&PromptRow> =
            group.iter().filter(|r| r.title == "mcp").collect();
        let existing_bt = group.iter().find(|r| r.title == "builtin_tools");
        if !mcp_rows.is_empty() {
            let all_default = mcp_rows
                .iter()
                .all(|r| legacy_mcp_is_default(&r.content));
            let merged = if all_default {
                crate::model::prompt::LEGACY_DEFAULT_BUILTIN_TOOLS.to_string()
            } else {
                mcp_rows
                    .iter()
                    .map(|r| r.content.trim())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            if let Some(target) = existing_bt {
                let mut content = target.content.clone();
                let mut changed = false;
                if content.trim().is_empty() {
                    content = merged.clone();
                    changed = true;
                } else if !all_default && !content.contains(&merged) {
                    content = format!("{}\n{}", content.trim_end(), merged);
                    changed = true;
                }
                if changed {
                    tx.execute(
                        "UPDATE prompt_segments SET content = ?2, updated_at = ?3 WHERE id = ?1",
                        rusqlite::params![target.id, content, now],
                    )?;
                }
                for row in mcp_rows {
                    tx.execute(
                        "DELETE FROM prompt_segments WHERE id = ?1",
                        [&row.id],
                    )?;
                }
            } else {
                let primary = mcp_rows[0];
                let tag = if primary.tag == "mcp" {
                    "builtin_tools"
                } else {
                    primary.tag.as_str()
                };
                tx.execute(
                    "UPDATE prompt_segments SET title = 'builtin_tools', tag = ?2, \
                     content = ?3, updated_at = ?4 WHERE id = ?1",
                    rusqlite::params![primary.id, tag, merged, now],
                )?;
                for row in mcp_rows.iter().skip(1) {
                    tx.execute(
                        "DELETE FROM prompt_segments WHERE id = ?1",
                        [&row.id],
                    )?;
                }
            }
        } else if existing_bt.is_none() && is_global {
            let preferred = format!("{:032}", 30);
            insert_prompt_row(
                tx,
                &scope,
                &project_id,
                30,
                "builtin_tools",
                "builtin_tools",
                &crate::model::prompt::LEGACY_DEFAULT_BUILTIN_TOOLS,
                true,
                true,
                &preferred,
                now,
            )?;
        }
    }
    Ok(())
}

/// Replace the previous verbose default definition with the compact default,
/// leaving user-edited rows untouched.
fn migrate_compact_definition(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    if !table_exists(tx, "prompt_segments")? {
        return Ok(());
    }
    tx.execute(
        "UPDATE prompt_segments SET content = ?1, updated_at = ?2 \
         WHERE title = 'definition' AND content = ?3",
        rusqlite::params![
            crate::model::prompt::PREVIOUS_DEFAULT_DEFINITION,
            crate::store::now_ms(),
            crate::model::prompt::LEGACY_DEFAULT_DEFINITION
        ],
    )?;
    Ok(())
}

/// Update the built-in definition so the agent records changed project files
/// and operations in `AGENTS.md`, leaving user-edited rows untouched.
fn migrate_definition_agents_sync(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    if !table_exists(tx, "prompt_segments")? {
        return Ok(());
    }
    tx.execute(
        "UPDATE prompt_segments SET content = ?1, updated_at = ?2 \
         WHERE title = 'definition' AND content = ?3",
        rusqlite::params![
            crate::model::prompt::PREVIOUS_V61_DEFAULT_DEFINITION,
            crate::store::now_ms(),
            crate::model::prompt::PREVIOUS_DEFAULT_DEFINITION
        ],
    )?;
    Ok(())
}

/// Update the built-in definition to describe scenarios where the main agent
/// proactively dispatches sub-agents for complex tasks or projects.
fn migrate_definition_subagent_scenarios(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    if !table_exists(tx, "prompt_segments")? {
        return Ok(());
    }
    tx.execute(
        "UPDATE prompt_segments SET content = ?1, updated_at = ?2 \
         WHERE title = 'definition' AND content = ?3",
        rusqlite::params![
            crate::model::prompt::PREVIOUS_V62_DEFAULT_DEFINITION,
            crate::store::now_ms(),
            crate::model::prompt::PREVIOUS_V61_DEFAULT_DEFINITION
        ],
    )?;
    Ok(())
}

/// Update the built-in tool guide to state that skills are obtained only via
/// the `skill` tool, leaving user-edited rows untouched.
fn migrate_builtin_tools_skill_guidance(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    if !table_exists(tx, "prompt_segments")? {
        return Ok(());
    }
    tx.execute(
        "UPDATE prompt_segments SET content = ?1, updated_at = ?2 \
         WHERE title = 'builtin_tools' AND content IN (?3, ?4)",
        rusqlite::params![
            crate::model::prompt::PREVIOUS_V64_DEFAULT_BUILTIN_TOOLS,
            crate::store::now_ms(),
            crate::model::prompt::LEGACY_DEFAULT_BUILTIN_TOOLS,
            crate::model::prompt::PREVIOUS_DEFAULT_BUILTIN_TOOLS
        ],
    )?;
    Ok(())
}

/// Update the built-in tool guide so sub-agents are described as inheriting
/// the workspace tool/MCP/skill scope and using AI approval only.
fn migrate_builtin_tools_subagent_scope(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    if !table_exists(tx, "prompt_segments")? {
        return Ok(());
    }
    tx.execute(
        "UPDATE prompt_segments SET content = ?1, updated_at = ?2 \
         WHERE title = 'builtin_tools' AND content = ?3",
        rusqlite::params![
            crate::model::prompt::PREVIOUS_V64_DEFAULT_BUILTIN_TOOLS,
            crate::store::now_ms(),
            crate::model::prompt::PREVIOUS_DEFAULT_BUILTIN_TOOLS
        ],
    )?;
    Ok(())
}

/// Drop the retired runtime-injected `tools` and `cwd` prompt segments from
/// every scope. Their content (`{{tools_list}}` / `{{cwd}}`) is no longer
/// part of the default prompt; only built-in seeded/copied rows are removed.
fn migrate_remove_injected_segments(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    if !table_exists(tx, "prompt_segments")? {
        return Ok(());
    }
    tx.execute(
        "DELETE FROM prompt_segments WHERE builtin = 1 AND title IN ('tools', 'cwd')",
        [],
    )?;
    tx.execute(
        "UPDATE prompt_segments SET content = ?1, updated_at = ?2 \
         WHERE title = 'builtin_tools' AND content = ?3",
        rusqlite::params![
            crate::model::prompt::PREVIOUS_V65_DEFAULT_BUILTIN_TOOLS,
            crate::store::now_ms(),
            crate::model::prompt::PREVIOUS_V64_DEFAULT_BUILTIN_TOOLS
        ],
    )?;
    Ok(())
}

/// Drop stored `context.compact_prompt` rows that still equal the previous
/// built-in summary prompt so they fall back to the new built-in default.
/// User-edited prompts are kept.
fn migrate_default_compact_prompt(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    if !table_exists(tx, "config")? {
        return Ok(());
    }
    let previous = serde_json::to_string(&crate::core::compact::PREVIOUS_SUMMARY_PROMPT)?;
    tx.execute(
        "DELETE FROM config WHERE key = 'context.compact_prompt' AND value = ?1",
        [previous],
    )?;
    Ok(())
}

/// Replace stored `policy.approval_prompt` rows that still equal the previous
/// built-in default with the new default text. User-edited prompts are kept.
fn migrate_default_approval_prompt(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    if !table_exists(tx, "config")? {
        return Ok(());
    }
    let previous = serde_json::to_string(
        &crate::model::config::PREVIOUS_DEFAULT_AI_APPROVAL_PROMPT,
    )?;
    let current = serde_json::to_string(
        &crate::model::config::PREVIOUS_V66_DEFAULT_AI_APPROVAL_PROMPT,
    )?;
    tx.execute(
        "UPDATE config SET value = ?1, updated_at = ?2 \
         WHERE key = 'policy.approval_prompt' AND value = ?3",
        rusqlite::params![current, crate::store::now_ms(), previous],
    )?;
    Ok(())
}

/// Replace the retired built-in `definition` and `builtin_tools` prompt
/// segments with a single global `开场` segment (tag `definition`). Built-in
/// copies in project scopes are removed too so projects inherit the global
/// opening; user-created (`builtin = 0`) rows are preserved untouched.
fn migrate_opening_segment(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    if !table_exists(tx, "prompt_segments")? {
        return Ok(());
    }
    tx.execute(
        "DELETE FROM prompt_segments WHERE builtin = 1 AND title IN ('definition', 'builtin_tools')",
        [],
    )?;
    let exists: i64 = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM prompt_segments WHERE scope = 'global' \
         AND project_id = '' AND title = '开场')",
        [],
        |r| r.get(0),
    )?;
    if exists == 0 {
        let preferred = format!("{:032}", 10);
        insert_prompt_row(
            tx,
            "global",
            "",
            10,
            "开场",
            "definition",
            &crate::model::prompt::DEFAULT_OPENING,
            true,
            true,
            &preferred,
            crate::store::now_ms(),
        )?;
    }
    Ok(())
}

/// v71: rewrite stored defaults that still match the previous built-in texts:
/// `policy.approval_prompt` rows equal to the v66-v70 three-state default
/// become the new two-state default (all scopes), and `prompt_segments` rows
/// whose content still equals the v68-v70 opening become the new opening
/// (global and project rows). User-edited rows are preserved.
fn migrate_two_state_approval_and_opening(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    let now = crate::store::now_ms();
    if table_exists(tx, "config")? {
        let previous = serde_json::to_string(
            &crate::model::config::PREVIOUS_V66_DEFAULT_AI_APPROVAL_PROMPT,
        )?;
        let current = serde_json::to_string(&crate::model::config::DEFAULT_AI_APPROVAL_PROMPT)?;
        tx.execute(
            "UPDATE config SET value = ?1, updated_at = ?2 \
             WHERE key = 'policy.approval_prompt' AND value = ?3",
            rusqlite::params![current, now, previous],
        )?;
    }
    if table_exists(tx, "prompt_segments")? {
        tx.execute(
            "UPDATE prompt_segments SET content = ?1, updated_at = ?2 WHERE content = ?3",
            rusqlite::params![
                crate::model::prompt::DEFAULT_OPENING,
                now,
                crate::model::prompt::PREVIOUS_V68_DEFAULT_OPENING
            ],
        )?;
    }
    Ok(())
}

/// Add structured extraction fields to existing skill tables and refresh the
/// built-in tool guide that still only mentions list/get/add.
fn migrate_skill_extraction_fields(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    if table_exists(tx, "skills")? {
        let columns = table_columns(tx, "skills")?;
        for (name, ddl) in [
            ("role", "TEXT NOT NULL DEFAULT ''"),
            ("workflow", "TEXT NOT NULL DEFAULT ''"),
            ("steps", "TEXT NOT NULL DEFAULT '[]'"),
            ("scripts", "TEXT NOT NULL DEFAULT '[]'"),
            ("source", "TEXT"),
        ] {
            if !columns.iter().any(|(col, _)| col == name) {
                tx.execute(
                    &format!("ALTER TABLE skills ADD COLUMN {name} {ddl}"),
                    [],
                )?;
            }
        }
    }
    if table_exists(tx, "prompt_segments")? {
        let old_hint = "skill：管理可复用提示词与脚本（list / get / add）；get 返回提示词与脚本内容，add 可新增 skill。";
        let rows: Vec<(String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT id, content FROM prompt_segments \
                 WHERE builtin = 1 AND title = 'builtin_tools'",
            )?;
            let mapped = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            mapped.collect::<Result<Vec<_>, _>>()?
        };
        let now = crate::store::now_ms();
        for (id, content) in rows {
            if content.contains(old_hint) {
                tx.execute(
                    "UPDATE prompt_segments SET content = ?1, updated_at = ?2 WHERE id = ?3",
                    rusqlite::params![
                        crate::model::prompt::LEGACY_DEFAULT_BUILTIN_TOOLS,
                        now,
                        id
                    ],
                )?;
            }
        }
    }
    Ok(())
}

/// Add the scheduled task tables to an existing session database.
fn migrate_schedules(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS schedules (
           id TEXT PRIMARY KEY, name TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1,
           project_id TEXT NOT NULL, cwd TEXT NOT NULL,
           trigger_kind TEXT NOT NULL CHECK (trigger_kind IN ('cron','webhook')),
           cron_expr TEXT NOT NULL DEFAULT '',
           event_type TEXT NOT NULL DEFAULT '',
           webhook_secret TEXT NOT NULL DEFAULT '',
           model_provider TEXT NOT NULL DEFAULT '', model TEXT NOT NULL DEFAULT '',
           reasoning_effort TEXT NOT NULL DEFAULT '', messages TEXT NOT NULL DEFAULT '[]',
           next_run_at INTEGER, last_run_at INTEGER, last_status TEXT,
           last_session_id TEXT, last_error TEXT,
           created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS schedule_runs (
           id TEXT PRIMARY KEY,
           schedule_id TEXT NOT NULL REFERENCES schedules(id) ON DELETE CASCADE,
           trigger TEXT NOT NULL,
           status TEXT NOT NULL,
           session_id TEXT,
           detail TEXT,
           error TEXT,
           started_at INTEGER NOT NULL,
           ended_at INTEGER
         );
         CREATE INDEX IF NOT EXISTS idx_schedule_runs_schedule
           ON schedule_runs(schedule_id, started_at DESC);",
    )?;
    Ok(())
}

/// Rebuild `schedules` for the webhook trigger model: legacy `command`
/// schedules become `webhook` schedules keyed by their id, cron schedules keep
/// their expression, and every webhook schedule without a secret gets a fresh
/// one. No-op when the table does not exist or already has the new shape.
fn migrate_schedules_webhook(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    if !table_exists(tx, "schedules")? {
        return Ok(());
    }
    if !table_columns(tx, "schedules")?
        .iter()
        .any(|(name, _)| name == "event_command")
    {
        return Ok(());
    }
    tx.execute_batch(
        "CREATE TABLE schedules_new (
           id TEXT PRIMARY KEY, name TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1,
           project_id TEXT NOT NULL, cwd TEXT NOT NULL,
           trigger_kind TEXT NOT NULL CHECK (trigger_kind IN ('cron','webhook')),
           cron_expr TEXT NOT NULL DEFAULT '',
           event_type TEXT NOT NULL DEFAULT '',
           webhook_secret TEXT NOT NULL DEFAULT '',
           model_provider TEXT NOT NULL DEFAULT '', model TEXT NOT NULL DEFAULT '',
           reasoning_effort TEXT NOT NULL DEFAULT '', messages TEXT NOT NULL DEFAULT '[]',
           next_run_at INTEGER, last_run_at INTEGER, last_status TEXT,
           last_session_id TEXT, last_error TEXT,
           created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
         );
         INSERT INTO schedules_new (id, name, enabled, project_id, cwd, trigger_kind,
           cron_expr, event_type, webhook_secret, model_provider, model,
           reasoning_effort, messages, next_run_at, last_run_at, last_status,
           last_session_id, last_error, created_at, updated_at)
         SELECT id, name, enabled, project_id, cwd,
           CASE WHEN trigger_kind = 'command' THEN 'webhook' ELSE trigger_kind END,
           CASE WHEN trigger_kind = 'command' THEN '' ELSE cron_expr END,
           CASE WHEN trigger_kind = 'command' THEN id ELSE '' END,
           '',
           model_provider, model, reasoning_effort, messages, next_run_at, last_run_at,
           last_status, last_session_id, last_error, created_at, updated_at
         FROM schedules;
         DROP TABLE schedules;
         ALTER TABLE schedules_new RENAME TO schedules;",
    )?;
    let ids: Vec<String> = {
        let mut stmt = tx.prepare(
            "SELECT id FROM schedules WHERE trigger_kind = 'webhook' AND webhook_secret = ''",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    for id in ids {
        let secret = crate::model::schedule::generate_webhook_secret();
        tx.execute(
            "UPDATE schedules SET webhook_secret = ?2 WHERE id = ?1",
            rusqlite::params![id, secret],
        )?;
    }
    Ok(())
}

/// Drop `assistant` roles from scheduled-task messages: only user messages
/// remain and each entry becomes `{"content": "..."}`. Rows whose JSON cannot
/// be parsed are reset to an empty list; other columns are left untouched.
fn migrate_schedule_messages(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    if !table_exists(tx, "schedules")? {
        return Ok(());
    }
    #[derive(serde::Deserialize)]
    struct LegacyMessage {
        #[serde(default)]
        role: Option<String>,
        #[serde(default)]
        content: Option<String>,
    }
    let rows: Vec<(String, String)> = {
        let mut stmt = tx.prepare("SELECT id, messages FROM schedules")?;
        let mapped = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        mapped.collect::<Result<Vec<_>, _>>()?
    };
    for (id, raw) in rows {
        let converted = match serde_json::from_str::<Vec<LegacyMessage>>(&raw) {
            Ok(items) => {
                let kept: Vec<crate::model::schedule::ScheduleMessage> = items
                    .into_iter()
                    .filter(|m| match m.role.as_deref() {
                        None | Some("user") => true,
                        Some(_) => false,
                    })
                    .filter_map(|m| m.content)
                    .filter(|c| !c.trim().is_empty())
                    .map(|content| crate::model::schedule::ScheduleMessage { content })
                    .collect();
                serde_json::to_string(&kept).unwrap_or_else(|_| "[]".to_string())
            }
            Err(_) => "[]".to_string(),
        };
        tx.execute(
            "UPDATE schedules SET messages = ?2 WHERE id = ?1",
            rusqlite::params![id, converted],
        )?;
    }
    Ok(())
}

/// Clear stored `next_run_at` for all schedules after cron expressions moved
/// from UTC to Beijing time (UTC+8). The scheduler recomputes `next_run_at`
/// from the new semantics on the next tick, so stale UTC-based timestamps can
/// never trigger a schedule early. Other columns are left untouched.
fn migrate_schedule_next_run_beijing(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    if !table_exists(tx, "schedules")? {
        return Ok(());
    }
    tx.execute("UPDATE schedules SET next_run_at = NULL", [])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table_names(conn: &rusqlite::Connection) -> Vec<String> {
        conn.prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' \
             AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
    }

    fn builtin_prompt_rows(conn: &rusqlite::Connection) -> Vec<(String, String, String)> {
        let mut stmt = conn
            .prepare(
                "SELECT scope, title, content FROM prompt_segments \
                 WHERE builtin = 1 ORDER BY position, id",
            )
            .unwrap();
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        rows
    }

    fn opening_row() -> (String, String, String) {
        (
            "global".to_string(),
            "开场".to_string(),
            crate::model::prompt::DEFAULT_OPENING.to_string(),
        )
    }

    #[test]
    fn fresh_database_is_initialized() {
        let mut main = rusqlite::Connection::open_in_memory().unwrap();
        let mut cfg = rusqlite::Connection::open_in_memory().unwrap();
        assert_eq!(migrate_session_conn(&mut main).unwrap(), LATEST_VERSION);
        assert_eq!(migrate_config_conn(&mut cfg).unwrap(), LATEST_VERSION);
        assert_eq!(
            main.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
                .unwrap(),
            LATEST_VERSION
        );
        assert_eq!(
            cfg.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
                .unwrap(),
            LATEST_VERSION
        );
        assert_eq!(
            table_names(&main),
            vec![
                "llm_calls",
                "messages",
                "provenance",
                "role_runs",
                "schedule_runs",
                "schedules",
                "sessions",
            ]
        );
        assert_eq!(
            table_names(&cfg),
            vec![
                "config",
                "login_blacklist",
                "login_failures",
                "mcp_servers",
                "mcp_tools",
                "projects",
                "prompt_segments",
                "proxies",
                "skills",
            ]
        );
        let opening: String = cfg
            .query_row(
                "SELECT content FROM prompt_segments WHERE title = '开场'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(opening, crate::model::prompt::DEFAULT_OPENING);
        for (_, title, tag, content) in crate::store::prompt_repo::DEFAULT_SEGMENTS {
            let (actual_tag, actual_content): (String, String) = cfg
                .query_row(
                    "SELECT tag, content FROM prompt_segments WHERE title = ?1",
                    [title],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(actual_tag, *tag, "tag mismatch for {title}");
            assert_eq!(actual_content, *content, "content mismatch for {title}");
        }
        let titles: Vec<String> = cfg
            .prepare(
                "SELECT title FROM prompt_segments WHERE scope = 'global' \
                 ORDER BY position, id",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(titles, vec!["开场"]);
        let port: String = cfg
            .query_row("SELECT value FROM config WHERE key = 'web.port'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(port, "3000");
    }

    #[test]
    fn already_current_database_is_left_alone() {
        let mut main = rusqlite::Connection::open_in_memory().unwrap();
        let mut cfg = rusqlite::Connection::open_in_memory().unwrap();
        migrate_session_conn(&mut main).unwrap();
        migrate_config_conn(&mut cfg).unwrap();
        cfg.execute(
            "UPDATE config SET value = '8080' WHERE key = 'web.port'",
            [],
        )
        .unwrap();
        assert_eq!(migrate_session_conn(&mut main).unwrap(), LATEST_VERSION);
        assert_eq!(migrate_config_conn(&mut cfg).unwrap(), LATEST_VERSION);
        let port: String = cfg
            .query_row("SELECT value FROM config WHERE key = 'web.port'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(port, "8080");
    }

    #[test]
    fn upgrade_merges_legacy_prompt_segments_and_preserves_custom_rows() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_legacy_conn(&mut conn).unwrap();
        // Recreate the previous (v57) prompt layout: subagent/safety/agents_md
        // and mcp, plus one project row edited by hand.
        conn.execute_batch(
            "UPDATE prompt_segments SET title = 'subagent', tag = 'subagent', position = 10 \
             WHERE builtin = 1 AND title = 'definition' AND scope = 'global'; \
             UPDATE prompt_segments SET title = 'mcp', tag = 'mcp', position = 30 \
             WHERE builtin = 1 AND title = 'builtin_tools' AND scope = 'global';",
        )
        .unwrap();
        conn.execute(
            "UPDATE prompt_segments SET content = ?1 WHERE builtin = 1 AND title = 'subagent'",
            [crate::model::prompt::LEGACY_DEFAULT_ROLE],
        )
        .unwrap();
        conn.execute(
            "UPDATE prompt_segments SET content = ?1 WHERE builtin = 1 AND title = 'mcp'",
            [crate::model::prompt::LEGACY_DEFAULT_MCP],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO prompt_segments (id, scope, project_id, position, title, tag, \
             content, enabled, builtin, updated_at) \
             VALUES ('00000000000000000000000000000015', 'global', '', 15, 'safety', 'safety', ?1, 1, 1, 0)",
            [crate::model::prompt::LEGACY_DEFAULT_SAFETY],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO prompt_segments (id, scope, project_id, position, title, tag, \
             content, enabled, builtin, updated_at) \
             VALUES ('00000000000000000000000000000040', 'global', '', 40, 'agents_md', 'agents_md', ?1, 1, 1, 0)",
            [crate::model::prompt::LEGACY_DEFAULT_AGENTS_MD],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO prompt_segments (id, scope, project_id, position, title, tag, \
             content, enabled, builtin, updated_at) \
             VALUES ('editedsafety', 'project', 'p1', 15, 'safety', 'safety', 'custom', 1, 1, 0)",
            [],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", LEGACY_VERSION - 1)
            .unwrap();
        assert_eq!(migrate_legacy_conn(&mut conn).unwrap(), LEGACY_VERSION);
        let global: String = conn
            .query_row(
                "SELECT content FROM prompt_segments WHERE title = 'definition' AND scope = 'global'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(global, crate::model::prompt::LEGACY_DEFAULT_DEFINITION);
        let builtin_tools: String = conn
            .query_row(
                "SELECT content FROM prompt_segments WHERE title = 'builtin_tools' AND scope = 'global'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            builtin_tools,
            crate::model::prompt::LEGACY_DEFAULT_BUILTIN_TOOLS
        );
        let legacy_titles: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM prompt_segments WHERE title IN \
                 ('subagent','safety','agents_md','mcp')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(legacy_titles, 0);
        let (title, custom): (String, String) = conn
            .query_row(
                "SELECT title, content FROM prompt_segments WHERE id = 'editedsafety'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(title, "definition");
        assert_eq!(custom, "custom");
    }

    #[test]
    fn upgrade_split_config_replaces_builtin_prompts_with_opening_and_keeps_custom_rows() {
        let mut cfg = rusqlite::Connection::open_in_memory().unwrap();
        migrate_config_conn(&mut cfg).unwrap();
        // Recreate a v57 database: legacy built-in rows plus a user-created
        // segment that must survive the upgrade.
        cfg.execute("DELETE FROM prompt_segments", []).unwrap();
        for (id, pos, title, tag, content) in [
            (
                "00000000000000000000000000000010",
                10,
                "subagent",
                "subagent",
                crate::model::prompt::LEGACY_DEFAULT_ROLE,
            ),
            (
                "00000000000000000000000000000015",
                15,
                "safety",
                "safety",
                crate::model::prompt::LEGACY_DEFAULT_SAFETY,
            ),
            (
                "00000000000000000000000000000040",
                40,
                "agents_md",
                "agents_md",
                crate::model::prompt::LEGACY_DEFAULT_AGENTS_MD,
            ),
        ] {
            cfg.execute(
                "INSERT INTO prompt_segments (id, scope, project_id, position, title, tag, \
                 content, enabled, builtin, updated_at) \
                 VALUES (?1, 'global', '', ?2, ?3, ?4, ?5, 1, 1, 0)",
                rusqlite::params![id, pos, title, tag, content],
            )
            .unwrap();
        }
        cfg.execute(
            "INSERT INTO prompt_segments (id, scope, project_id, position, title, tag, \
             content, enabled, builtin, updated_at) \
             VALUES ('customdef', 'project', 'p1', 10, 'definition', 'definition', 'my own rule', 1, 0, 0)",
            [],
        )
        .unwrap();
        cfg.pragma_update(None, "user_version", 57).unwrap();
        assert_eq!(migrate_config_conn(&mut cfg).unwrap(), LATEST_VERSION);
        assert_eq!(builtin_prompt_rows(&cfg), vec![opening_row()]);
        let custom: (String, String) = cfg
            .query_row(
                "SELECT title, content FROM prompt_segments WHERE id = 'customdef'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(custom.0, "definition");
        assert_eq!(custom.1, "my own rule");
    }

    #[test]
    fn upgrade_removes_telemetry_config() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_legacy_conn(&mut conn).unwrap();
        conn.execute(
            "INSERT INTO config (scope, project_id, key, value, updated_at) \
             VALUES ('global', '', 'telemetry.enabled', 'true', 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO config (scope, project_id, key, value, updated_at) \
             VALUES ('global', '', 'telemetry.log_level', '\"debug\"', 0)",
            [],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 53).unwrap();
        assert_eq!(migrate_legacy_conn(&mut conn).unwrap(), LEGACY_VERSION);
        let rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM config WHERE key LIKE 'telemetry.%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 0);
    }

    #[test]
    fn upgrade_removes_summary_compact_ratio_config() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_legacy_conn(&mut conn).unwrap();
        conn.execute(
            "INSERT INTO config (scope, project_id, key, value, updated_at) \
             VALUES ('global', '', 'context.summary_compact_at', '0.2', 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO config (scope, project_id, key, value, updated_at) \
             VALUES ('project', 'p1', 'context.summary_compact_at', '0.1', 0)",
            [],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 54).unwrap();
        assert_eq!(migrate_legacy_conn(&mut conn).unwrap(), LEGACY_VERSION);
        let rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM config WHERE key = 'context.summary_compact_at'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 0);
    }

    #[test]
    fn upgrade_retires_role_config_and_renames_prompt_and_tool() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_legacy_conn(&mut conn).unwrap();
        conn.execute(
            "UPDATE prompt_segments SET title = 'role', tag = 'role', content = ?1 \
             WHERE builtin = 1 AND title = 'definition'",
            [CONCISE_COMMANDER_ROLE],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO config (scope, project_id, key, value, updated_at) \
             VALUES ('global', '', 'roles.profiles', '{}', 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO config (scope, project_id, key, value, updated_at) \
             VALUES ('global', '', 'tools.enabled', '[\"read\",\"role\",\"bash\"]', 0)",
            [],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 52).unwrap();
        assert_eq!(migrate_legacy_conn(&mut conn).unwrap(), LEGACY_VERSION);
        let role_rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM config WHERE key LIKE 'roles.%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(role_rows, 0);
        let (title, content): (String, String) = conn
            .query_row(
                "SELECT title, content FROM prompt_segments WHERE builtin = 1 \
                 AND title = 'definition'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(title, "definition");
        assert_eq!(content, crate::model::prompt::LEGACY_DEFAULT_DEFINITION);
        let enabled: String = conn
            .query_row(
                "SELECT value FROM config WHERE key = 'tools.enabled'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(enabled, r#"["agent","bash"]"#);
    }

    #[test]
    fn upgrade_removes_task_subsystem_and_allowlist_refs() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_legacy_conn(&mut conn).unwrap();
        conn.execute_batch(
            "CREATE TABLE tasks (id TEXT PRIMARY KEY); \
             CREATE TABLE task_runs (id TEXT PRIMARY KEY); \
             CREATE TABLE task_queue (id TEXT PRIMARY KEY);",
        )
        .unwrap();
        conn.execute(
            "UPDATE prompt_segments SET title = 'mcp', tag = 'mcp' \
             WHERE builtin = 1 AND title = 'builtin_tools'",
            [],
        )
        .unwrap();
        let old_mcp = crate::model::prompt::LEGACY_DEFAULT_MCP.replace(
            "  - toolbox：",
            "  - task：创建和管理定时任务或事件触发任务（create / list / update / delete / run / pause / resume）。\n  - toolbox：",
        );
        conn.execute(
            "UPDATE prompt_segments SET content = ?1 WHERE builtin = 1 AND title = 'mcp'",
            [old_mcp],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO config (scope, project_id, key, value, updated_at) \
             VALUES ('global', '', 'tools.enabled', '[\"read\",\"task\",\"bash\"]', 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO config (scope, project_id, key, value, updated_at) \
             VALUES ('global', '', 'roles.profiles', '{\"dev\":{\"tools\":[\"read\",\"task\"]}}', 0)",
            [],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 51).unwrap();
        assert_eq!(migrate_legacy_conn(&mut conn).unwrap(), LEGACY_VERSION);
        let remaining: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' \
                 AND name IN ('tasks', 'task_runs', 'task_queue')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 0);
        let mcp: String = conn
            .query_row(
                "SELECT content FROM prompt_segments WHERE builtin = 1 AND title = 'builtin_tools'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(mcp, crate::model::prompt::LEGACY_DEFAULT_BUILTIN_TOOLS);
        let enabled: String = conn
            .query_row(
                "SELECT value FROM config WHERE key = 'tools.enabled'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(enabled, r#"["bash"]"#);
        let profiles: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM config WHERE key = 'roles.profiles'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(profiles, 0);
    }
    #[test]
    fn upgrade_compacts_previous_default_definition_into_opening_only() {
        let mut cfg = rusqlite::Connection::open_in_memory().unwrap();
        migrate_config_conn(&mut cfg).unwrap();
        cfg.execute(
            "UPDATE prompt_segments SET title = 'definition', tag = 'definition', content = ?1 \
             WHERE scope = 'global' AND title = '开场'",
            [crate::model::prompt::LEGACY_DEFAULT_DEFINITION],
        )
        .unwrap();
        cfg.execute(
            "INSERT INTO prompt_segments (id, scope, project_id, position, title, tag, \
             content, enabled, builtin, updated_at) \
             VALUES ('customdef', 'project', 'p1', 10, 'definition', 'definition', 'custom', 1, 0, 0)",
            [],
        )
        .unwrap();
        cfg.pragma_update(None, "user_version", 58).unwrap();
        assert_eq!(migrate_config_conn(&mut cfg).unwrap(), LATEST_VERSION);
        assert_eq!(builtin_prompt_rows(&cfg), vec![opening_row()]);
        let custom: String = cfg
            .query_row(
                "SELECT content FROM prompt_segments WHERE id = 'customdef'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(custom, "custom");
    }

    #[test]
    fn upgrade_replaces_default_definition_with_opening_and_keeps_custom_definition() {
        let mut cfg = rusqlite::Connection::open_in_memory().unwrap();
        migrate_config_conn(&mut cfg).unwrap();
        cfg.execute(
            "UPDATE prompt_segments SET title = 'definition', tag = 'definition', content = ?1 \
             WHERE scope = 'global' AND title = '开场'",
            [crate::model::prompt::PREVIOUS_DEFAULT_DEFINITION],
        )
        .unwrap();
        cfg.execute(
            "INSERT INTO prompt_segments (id, scope, project_id, position, title, tag, \
             content, enabled, builtin, updated_at) \
             VALUES ('customdef', 'project', 'p1', 10, 'definition', 'definition', 'custom', 1, 0, 0)",
            [],
        )
        .unwrap();
        cfg.pragma_update(None, "user_version", 60).unwrap();
        assert_eq!(migrate_config_conn(&mut cfg).unwrap(), LATEST_VERSION);
        assert_eq!(builtin_prompt_rows(&cfg), vec![opening_row()]);
        let custom: String = cfg
            .query_row(
                "SELECT content FROM prompt_segments WHERE id = 'customdef'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(custom, "custom");
    }

    #[test]
    fn upgrade_replaces_v61_definition_with_opening_and_keeps_custom_definition() {
        let mut cfg = rusqlite::Connection::open_in_memory().unwrap();
        migrate_config_conn(&mut cfg).unwrap();
        cfg.execute(
            "UPDATE prompt_segments SET title = 'definition', tag = 'definition', content = ?1 \
             WHERE scope = 'global' AND title = '开场'",
            [crate::model::prompt::PREVIOUS_V61_DEFAULT_DEFINITION],
        )
        .unwrap();
        cfg.execute(
            "INSERT INTO prompt_segments (id, scope, project_id, position, title, tag, \
             content, enabled, builtin, updated_at) \
             VALUES ('customdef', 'project', 'p1', 10, 'definition', 'definition', 'custom', 1, 0, 0)",
            [],
        )
        .unwrap();
        cfg.pragma_update(None, "user_version", 61).unwrap();
        assert_eq!(migrate_config_conn(&mut cfg).unwrap(), LATEST_VERSION);
        assert_eq!(builtin_prompt_rows(&cfg), vec![opening_row()]);
        let custom: String = cfg
            .query_row(
                "SELECT content FROM prompt_segments WHERE id = 'customdef'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(custom, "custom");
    }

    #[test]
    fn upgrade_replaces_builtin_tool_guide_with_opening_and_keeps_custom_rows() {
        let mut cfg = rusqlite::Connection::open_in_memory().unwrap();
        migrate_config_conn(&mut cfg).unwrap();
        cfg.execute(
            "UPDATE prompt_segments SET title = 'builtin_tools', tag = 'builtin_tools', content = ?1 \
             WHERE scope = 'global' AND title = '开场'",
            [crate::model::prompt::PREVIOUS_DEFAULT_BUILTIN_TOOLS],
        )
        .unwrap();
        cfg.execute(
            "INSERT INTO prompt_segments (id, scope, project_id, position, title, tag, \
             content, enabled, builtin, updated_at) \
             VALUES ('custombt', 'project', 'p1', 30, 'builtin_tools', 'builtin_tools', 'custom', 1, 0, 0)",
            [],
        )
        .unwrap();
        cfg.pragma_update(None, "user_version", 63).unwrap();
        assert_eq!(migrate_config_conn(&mut cfg).unwrap(), LATEST_VERSION);
        assert_eq!(builtin_prompt_rows(&cfg), vec![opening_row()]);
        let custom: String = cfg
            .query_row(
                "SELECT content FROM prompt_segments WHERE id = 'custombt'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(custom, "custom");
    }

    #[test]
    fn upgrade_removes_tools_and_cwd_segments_and_replaces_legacy_prompts_with_opening() {
        let mut cfg = rusqlite::Connection::open_in_memory().unwrap();
        migrate_config_conn(&mut cfg).unwrap();
        // Recreate a v64 database: the built-in definition/tool guide, the
        // injected tools/cwd rows in global and a project copy, plus custom
        // rows that must be preserved.
        cfg.execute("DELETE FROM prompt_segments", []).unwrap();
        cfg.execute(
            "INSERT INTO prompt_segments (id, scope, project_id, position, title, tag, \
             content, enabled, builtin, updated_at) \
             VALUES ('def_global', 'global', '', 10, 'definition', 'definition', ?1, 1, 1, 0)",
            [crate::model::prompt::PREVIOUS_V62_DEFAULT_DEFINITION],
        )
        .unwrap();
        cfg.execute(
            "INSERT INTO prompt_segments (id, scope, project_id, position, title, tag, \
             content, enabled, builtin, updated_at) \
             VALUES ('bt_global', 'global', '', 30, 'builtin_tools', 'builtin_tools', ?1, 1, 1, 0)",
            [crate::model::prompt::PREVIOUS_V64_DEFAULT_BUILTIN_TOOLS],
        )
        .unwrap();
        cfg.execute_batch(
            "INSERT INTO prompt_segments (id, scope, project_id, position, title, tag, \
             content, enabled, builtin, updated_at) VALUES \
             ('tools_global', 'global', '', 20, 'tools', 'tools', '{{tools_list}}', 1, 1, 0), \
             ('cwd_global', 'global', '', 50, 'cwd', 'cwd', '{{cwd}}', 1, 1, 0), \
             ('tools_project', 'project', 'p1', 20, 'tools', 'tools', '{{tools_list}}', 1, 1, 0), \
             ('custom_tools', 'project', 'p1', 60, 'tools', 'tools', 'my own text', 1, 0, 0);",
        )
        .unwrap();
        cfg.pragma_update(None, "user_version", 64).unwrap();
        assert_eq!(migrate_config_conn(&mut cfg).unwrap(), LATEST_VERSION);
        let injected: i64 = cfg
            .query_row(
                "SELECT COUNT(*) FROM prompt_segments \
                 WHERE builtin = 1 AND title IN ('tools', 'cwd')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(injected, 0);
        assert_eq!(builtin_prompt_rows(&cfg), vec![opening_row()]);
        let custom: String = cfg
            .query_row(
                "SELECT content FROM prompt_segments WHERE id = 'custom_tools'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(custom, "my own text");
    }

    #[test]
    fn upgrade_replaces_v62_builtin_tool_guide_with_opening_and_keeps_custom_row() {
        let mut cfg = rusqlite::Connection::open_in_memory().unwrap();
        migrate_config_conn(&mut cfg).unwrap();
        cfg.execute(
            "UPDATE prompt_segments SET title = 'builtin_tools', tag = 'builtin_tools', content = ?1 \
             WHERE scope = 'global' AND title = '开场'",
            [crate::model::prompt::PREVIOUS_DEFAULT_BUILTIN_TOOLS],
        )
        .unwrap();
        cfg.execute(
            "INSERT INTO prompt_segments (id, scope, project_id, position, title, tag, \
             content, enabled, builtin, updated_at) \
             VALUES ('custombt', 'project', 'p1', 30, 'builtin_tools', 'builtin_tools', 'custom', 1, 0, 0)",
            [],
        )
        .unwrap();
        cfg.pragma_update(None, "user_version", 62).unwrap();
        assert_eq!(migrate_config_conn(&mut cfg).unwrap(), LATEST_VERSION);
        assert_eq!(builtin_prompt_rows(&cfg), vec![opening_row()]);
        let custom: String = cfg
            .query_row(
                "SELECT content FROM prompt_segments WHERE id = 'custombt'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(custom, "custom");
    }

    #[test]
    fn upgrade_v67_merges_builtin_prompts_into_opening_and_preserves_custom_rows() {
        let mut cfg = rusqlite::Connection::open_in_memory().unwrap();
        migrate_config_conn(&mut cfg).unwrap();
        cfg.execute("DELETE FROM prompt_segments", []).unwrap();
        for (id, scope, pid, pos, title, content, builtin) in [
            (
                "def_global",
                "global",
                "",
                10,
                "definition",
                crate::model::prompt::PREVIOUS_V62_DEFAULT_DEFINITION,
                1,
            ),
            (
                "bt_global",
                "global",
                "",
                30,
                "builtin_tools",
                crate::model::prompt::PREVIOUS_V65_DEFAULT_BUILTIN_TOOLS,
                1,
            ),
            (
                "def_project",
                "project",
                "p1",
                10,
                "definition",
                crate::model::prompt::PREVIOUS_V62_DEFAULT_DEFINITION,
                1,
            ),
            (
                "bt_project",
                "project",
                "p1",
                30,
                "builtin_tools",
                crate::model::prompt::PREVIOUS_V65_DEFAULT_BUILTIN_TOOLS,
                1,
            ),
            (
                "custom_def",
                "project",
                "p1",
                10,
                "definition",
                "my definition",
                0,
            ),
            (
                "custom_bt",
                "project",
                "p1",
                30,
                "builtin_tools",
                "my tools",
                0,
            ),
        ] {
            cfg.execute(
                "INSERT INTO prompt_segments (id, scope, project_id, position, title, tag, \
                 content, enabled, builtin, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, 1, ?7, 0)",
                rusqlite::params![id, scope, pid, pos, title, content, builtin],
            )
            .unwrap();
        }
        cfg.pragma_update(None, "user_version", 67).unwrap();
        assert_eq!(migrate_config_conn(&mut cfg).unwrap(), LATEST_VERSION);
        assert_eq!(builtin_prompt_rows(&cfg), vec![opening_row()]);
        let custom: Vec<(String, String)> = {
            let mut stmt = cfg
                .prepare(
                    "SELECT title, content FROM prompt_segments WHERE builtin = 0 \
                     ORDER BY title",
                )
                .unwrap();
            let rows = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            rows
        };
        assert_eq!(
            custom,
            vec![
                ("builtin_tools".to_string(), "my tools".to_string()),
                ("definition".to_string(), "my definition".to_string()),
            ]
        );
    }

    #[test]
    fn upgrade_refreshes_stored_default_approval_prompt_only() {
        let mut cfg = rusqlite::Connection::open_in_memory().unwrap();
        migrate_config_conn(&mut cfg).unwrap();
        let old_value = serde_json::to_string(
            &crate::model::config::PREVIOUS_DEFAULT_AI_APPROVAL_PROMPT,
        )
        .unwrap();
        cfg.execute(
            "INSERT INTO config (scope, project_id, key, value, updated_at) \
             VALUES ('global', '', 'policy.approval_prompt', ?1, 0)",
            [old_value],
        )
        .unwrap();
        cfg.execute(
            "INSERT INTO config (scope, project_id, key, value, updated_at) \
             VALUES ('project', 'p1', 'policy.approval_prompt', ?1, 0)",
            [serde_json::to_string("只允许读取。").unwrap()],
        )
        .unwrap();
        cfg.pragma_update(None, "user_version", 65).unwrap();
        assert_eq!(migrate_config_conn(&mut cfg).unwrap(), LATEST_VERSION);
        let global: String = cfg
            .query_row(
                "SELECT value FROM config WHERE key = 'policy.approval_prompt' \
                 AND scope = 'global'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            serde_json::from_str::<String>(&global).unwrap(),
            crate::model::config::DEFAULT_AI_APPROVAL_PROMPT
        );
        let custom: String = cfg
            .query_row(
                "SELECT value FROM config WHERE key = 'policy.approval_prompt' \
                 AND scope = 'project' AND project_id = 'p1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(serde_json::from_str::<String>(&custom).unwrap(), "只允许读取。");
    }

    #[test]
    fn upgrade_v70_rewrites_previous_default_approval_prompt_and_opening_only() {
        let mut cfg = rusqlite::Connection::open_in_memory().unwrap();
        migrate_config_conn(&mut cfg).unwrap();
        // v70 global approval prompt still holds the three-state default.
        cfg.execute(
            "INSERT INTO config (scope, project_id, key, value, updated_at) \
             VALUES ('global', '', 'policy.approval_prompt', ?1, 0)",
            [serde_json::to_string(
                &crate::model::config::PREVIOUS_V66_DEFAULT_AI_APPROVAL_PROMPT,
            )
            .unwrap()],
        )
        .unwrap();
        cfg.execute(
            "INSERT INTO config (scope, project_id, key, value, updated_at) \
             VALUES ('project', 'p1', 'policy.approval_prompt', ?1, 0)",
            [serde_json::to_string("只允许读取。").unwrap()],
        )
        .unwrap();
        // v70 opening rows: global default, project override with the old
        // default, and a project row the user edited by hand.
        cfg.execute("DELETE FROM prompt_segments", []).unwrap();
        for (id, scope, pid, pos, content) in [
            (
                "opening_global",
                "global",
                "",
                10,
                crate::model::prompt::PREVIOUS_V68_DEFAULT_OPENING,
            ),
            (
                "opening_project_default",
                "project",
                "p1",
                10,
                crate::model::prompt::PREVIOUS_V68_DEFAULT_OPENING,
            ),
            ("opening_project_custom", "project", "p1", 20, "我的自定义开场"),
        ] {
            cfg.execute(
                "INSERT INTO prompt_segments (id, scope, project_id, position, title, tag, \
                 content, enabled, builtin, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, '开场', 'definition', ?5, 1, 1, 7)",
                rusqlite::params![id, scope, pid, pos, content],
            )
            .unwrap();
        }
        cfg.pragma_update(None, "user_version", 70).unwrap();
        assert_eq!(migrate_config_conn(&mut cfg).unwrap(), LATEST_VERSION);
        assert_eq!(LATEST_VERSION, 72);
        let global: String = cfg
            .query_row(
                "SELECT value FROM config WHERE key = 'policy.approval_prompt' \
                 AND scope = 'global'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            serde_json::from_str::<String>(&global).unwrap(),
            crate::model::config::DEFAULT_AI_APPROVAL_PROMPT
        );
        let custom: String = cfg
            .query_row(
                "SELECT value FROM config WHERE key = 'policy.approval_prompt' \
                 AND scope = 'project' AND project_id = 'p1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(serde_json::from_str::<String>(&custom).unwrap(), "只允许读取。");
        let content = |id: &str| -> (String, i64) {
            cfg.query_row(
                "SELECT content, updated_at FROM prompt_segments WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
        };
        let (global_opening, global_updated) = content("opening_global");
        assert_eq!(global_opening, crate::model::prompt::DEFAULT_OPENING);
        assert!(global_updated > 7);
        let (project_opening, project_updated) = content("opening_project_default");
        assert_eq!(project_opening, crate::model::prompt::DEFAULT_OPENING);
        assert!(project_updated > 7);
        assert_eq!(
            content("opening_project_custom"),
            ("我的自定义开场".to_string(), 7)
        );
    }

    #[test]
    fn upgrade_drops_stored_default_compact_prompt_only() {
        let mut cfg = rusqlite::Connection::open_in_memory().unwrap();
        migrate_config_conn(&mut cfg).unwrap();
        let old_value =
            serde_json::to_string(&crate::core::compact::PREVIOUS_SUMMARY_PROMPT).unwrap();
        cfg.execute(
            "INSERT INTO config (scope, project_id, key, value, updated_at) \
             VALUES ('global', '', 'context.compact_prompt', ?1, 0)",
            [old_value],
        )
        .unwrap();
        cfg.execute(
            "INSERT INTO config (scope, project_id, key, value, updated_at) \
             VALUES ('project', 'p1', 'context.compact_prompt', ?1, 0)",
            [serde_json::to_string("自定义摘要提示词").unwrap()],
        )
        .unwrap();
        cfg.pragma_update(None, "user_version", 66).unwrap();
        assert_eq!(migrate_config_conn(&mut cfg).unwrap(), LATEST_VERSION);
        let global_rows: i64 = cfg
            .query_row(
                "SELECT COUNT(*) FROM config WHERE key = 'context.compact_prompt' \
                 AND scope = 'global'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(global_rows, 0);
        let custom: String = cfg
            .query_row(
                "SELECT value FROM config WHERE key = 'context.compact_prompt' \
                 AND scope = 'project' AND project_id = 'p1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(serde_json::from_str::<String>(&custom).unwrap(), "自定义摘要提示词");
    }


    #[test]
    fn upgrade_v71_rebuilds_schedules_for_webhook() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_session_conn(&mut conn).unwrap();
        conn.execute_batch(
            "DROP TABLE schedule_runs;
             DROP TABLE schedules;
             CREATE TABLE schedules (
               id TEXT PRIMARY KEY,
               name TEXT NOT NULL,
               enabled INTEGER NOT NULL DEFAULT 1,
               project_id TEXT NOT NULL,
               cwd TEXT NOT NULL,
               trigger_kind TEXT NOT NULL CHECK (trigger_kind IN ('cron','command')),
               cron_expr TEXT NOT NULL DEFAULT '',
               event_command TEXT NOT NULL DEFAULT '',
               event_interval_sec INTEGER NOT NULL DEFAULT 30,
               event_timeout_sec INTEGER NOT NULL DEFAULT 30,
               event_match TEXT NOT NULL DEFAULT 'exit_zero',
               event_match_text TEXT NOT NULL DEFAULT '',
               model_provider TEXT NOT NULL DEFAULT '',
               model TEXT NOT NULL DEFAULT '',
               reasoning_effort TEXT NOT NULL DEFAULT '',
               messages TEXT NOT NULL DEFAULT '[]',
               next_run_at INTEGER,
               last_run_at INTEGER,
               last_status TEXT,
               last_session_id TEXT,
               last_error TEXT,
               event_state TEXT,
               created_at INTEGER NOT NULL,
               updated_at INTEGER NOT NULL
             );
             CREATE TABLE schedule_runs (
               id TEXT PRIMARY KEY,
               schedule_id TEXT NOT NULL REFERENCES schedules(id) ON DELETE CASCADE,
               trigger TEXT NOT NULL,
               status TEXT NOT NULL,
               session_id TEXT,
               detail TEXT,
               error TEXT,
               started_at INTEGER NOT NULL,
               ended_at INTEGER
             );
             INSERT INTO schedules (id, name, enabled, project_id, cwd, trigger_kind,
               cron_expr, event_command, event_interval_sec, event_timeout_sec, event_match,
               event_match_text, model_provider, model, reasoning_effort, messages,
               next_run_at, last_run_at, last_status, last_error, event_state,
               created_at, updated_at)
             VALUES ('cron1', '每天', 1, 'p1', '/tmp', 'cron', '0 9 * * *', '', 30, 30,
               'exit_zero', '', 'prov', 'mdl', 'low', '[{\"content\":\"hi\"}]',
               111, 222, 'done', NULL, 'hash', 1000, 2000);
             INSERT INTO schedules (id, name, enabled, project_id, cwd, trigger_kind,
               cron_expr, event_command, event_interval_sec, event_timeout_sec, event_match,
               event_match_text, model_provider, model, reasoning_effort, messages,
               created_at, updated_at)
             VALUES ('cmd1', '命令事件', 0, 'p2', '/var', 'command', '0 0 * * *',
               'echo hi', 15, 5, 'output_contains', 'hi', '', '', '',
               '[{\"content\":\"go\"}]', 3000, 4000);
             INSERT INTO schedule_runs (id, schedule_id, trigger, status, started_at)
             VALUES ('run1', 'cmd1', 'command', 'done', 3500);",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 71).unwrap();

        assert_eq!(migrate_session_conn(&mut conn).unwrap(), 72);

        let cols = table_columns_conn(&conn, "schedules").unwrap();
        assert!(cols.iter().any(|c| c == "event_type"));
        assert!(cols.iter().any(|c| c == "webhook_secret"));
        assert!(!cols.iter().any(|c| c == "event_command"));
        assert!(!cols.iter().any(|c| c == "event_match"));
        assert!(!cols.iter().any(|c| c == "event_state"));

        let (kind, cron, event_type, secret): (String, String, String, String) = conn
            .query_row(
                "SELECT trigger_kind, cron_expr, event_type, webhook_secret \
                 FROM schedules WHERE id = 'cron1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!((kind.as_str(), cron.as_str(), event_type.as_str(), secret.as_str()),
            ("cron", "0 9 * * *", "", ""));

        let (kind, cron, event_type, secret, name, enabled, provider, model, effort, messages,
            next_run_at, last_run_at, last_status, created_at, updated_at):
            (String, String, String, String, String, i64, String, String, String, String,
             Option<i64>, Option<i64>, Option<String>, i64, i64) = conn
            .query_row(
                "SELECT trigger_kind, cron_expr, event_type, webhook_secret, name, enabled, \
                 model_provider, model, reasoning_effort, messages, next_run_at, last_run_at, \
                 last_status, created_at, updated_at FROM schedules WHERE id = 'cmd1'",
                [],
                |r| {
                    Ok((
                        r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?,
                        r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?, r.get(11)?,
                        r.get(12)?, r.get(13)?, r.get(14)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(kind, "webhook");
        assert_eq!(cron, "");
        assert_eq!(event_type, "cmd1");
        assert_eq!(secret.len(), 64);
        assert!(secret
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)));
        assert_eq!(
            (name.as_str(), enabled, provider.as_str(), model.as_str(), effort.as_str(),
             messages.as_str(), next_run_at, last_run_at, last_status.as_deref(), created_at,
             updated_at),
            ("命令事件", 0, "", "", "", "[{\"content\":\"go\"}]", None, None, None, 3000, 4000)
        );

        // Cron row data preserved too.
        let (cron_name, cron_next, cron_last_status): (String, Option<i64>, Option<String>) = conn
            .query_row(
                "SELECT name, next_run_at, last_status FROM schedules WHERE id = 'cron1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(cron_name, "每天");
        assert_eq!(cron_next, Some(111));
        assert_eq!(cron_last_status.as_deref(), Some("done"));

        // Run history survives the rebuild.
        let (run_schedule, run_trigger, run_status): (String, String, String) = conn
            .query_row(
                "SELECT schedule_id, trigger, status FROM schedule_runs WHERE id = 'run1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            (run_schedule.as_str(), run_trigger.as_str(), run_status.as_str()),
            ("cmd1", "command", "done")
        );

        // Already-migrated schema is a no-op.
        conn.pragma_update(None, "user_version", 71).unwrap();
        assert_eq!(migrate_session_conn(&mut conn).unwrap(), 72);
        let secret2: String = conn
            .query_row(
                "SELECT webhook_secret FROM schedules WHERE id = 'cmd1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(secret2, secret);
    }

    #[test]
    fn upgrade_v68_drops_assistant_schedule_messages() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_session_conn(&mut conn).unwrap();
        let old_messages = serde_json::json!([
            { "role": "user", "content": "第一轮问题" },
            { "role": "assistant", "content": "助手回复" },
            { "role": "user", "content": "   " },
            { "content": "无角色按用户处理" },
            { "role": "assistant", "content": "最后的助手" }
        ])
        .to_string();
        conn.execute(
            "INSERT INTO schedules (id, name, enabled, project_id, cwd, trigger_kind, \
             cron_expr, event_type, webhook_secret, model_provider, model, \
             reasoning_effort, messages, created_at, updated_at) \
             VALUES ('s1','测试',1,'p1','/tmp','cron','0 9 * * *','','',\
             '','','',?1,1,2)",
            [&old_messages],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO schedules (id, name, enabled, project_id, cwd, trigger_kind, \
             cron_expr, event_type, webhook_secret, model_provider, model, \
             reasoning_effort, messages, created_at, updated_at) \
             VALUES ('s2','坏数据',0,'p2','/var','webhook','','s2','',\
             'm','x','',?1,3,4)",
            ["not json"],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 68).unwrap();
        assert_eq!(migrate_session_conn(&mut conn).unwrap(), LATEST_VERSION);
        let messages: String = conn
            .query_row("SELECT messages FROM schedules WHERE id = 's1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&messages).unwrap();
        assert_eq!(
            parsed,
            serde_json::json!([
                { "content": "第一轮问题" },
                { "content": "无角色按用户处理" }
            ])
        );
        assert!(parsed
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m.get("role").is_none()));
        // Other columns untouched.
        let (name, enabled, model, updated_at): (String, i64, String, i64) = conn
            .query_row(
                "SELECT name, enabled, model, updated_at FROM schedules WHERE id = 's1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!((name.as_str(), enabled, model.as_str(), updated_at), ("测试", 1, "", 2));
        let bad: String = conn
            .query_row("SELECT messages FROM schedules WHERE id = 's2'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(bad, "[]");
        let bad_enabled: i64 = conn
            .query_row("SELECT enabled FROM schedules WHERE id = 's2'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(bad_enabled, 0);
    }

    #[test]
    fn upgrade_v69_clears_schedule_next_run_at() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_session_conn(&mut conn).unwrap();
        conn.execute(
            "INSERT INTO schedules (id, name, enabled, project_id, cwd, trigger_kind, \
             cron_expr, event_type, webhook_secret, model_provider, model, \
             reasoning_effort, messages, next_run_at, last_run_at, last_status, \
             created_at, updated_at) \
             VALUES ('s1','测试',1,'p1','/tmp','cron','0 9 * * *','','',\
             'm','x','',?1,123456,111111,'done',1,2)",
            [r#"[{"content":"hi"}]"#],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 69).unwrap();
        assert_eq!(migrate_session_conn(&mut conn).unwrap(), LATEST_VERSION);
        let next_run_at: Option<i64> = conn
            .query_row("SELECT next_run_at FROM schedules WHERE id = 's1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(next_run_at, None);
        // Other columns untouched.
        let (name, enabled, cron_expr, last_run_at, last_status, messages, updated_at): (
            String,
            i64,
            String,
            i64,
            String,
            String,
            i64,
        ) = conn
            .query_row(
                "SELECT name, enabled, cron_expr, last_run_at, last_status, messages, updated_at \
                 FROM schedules WHERE id = 's1'",
                [],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(
            (
                name.as_str(),
                enabled,
                cron_expr.as_str(),
                last_run_at,
                last_status.as_str(),
                messages.as_str(),
                updated_at
            ),
            ("测试", 1, "0 9 * * *", 111111, "done", r#"[{"content":"hi"}]"#, 2)
        );
    }

}
