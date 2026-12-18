//! MCP servers and their cached tool catalogs.

use crate::model::ids::{ProxyId, ServerId};
use crate::model::mcp::{McpServer, McpServerInput, McpTool, McpTransport, PatchMcpServerInput};
use crate::model::tool::Effect;
use crate::store::{bool_int, int_bool, now_ms, Store, StoreError};
use std::collections::BTreeMap;

const LIST_SERVERS: &str = "SELECT id, name, description, transport, command, args, env, url, \
     headers, enabled, proxy_id, created_at FROM mcp_servers ORDER BY name";
const GET_SERVER: &str = "SELECT id, name, description, transport, command, args, env, url, \
     headers, enabled, proxy_id, created_at FROM mcp_servers WHERE id = ?1";

fn parse_json<T: serde::de::DeserializeOwned + Default>(s: &str) -> T {
    serde_json::from_str(s).unwrap_or_default()
}

fn row_to_server(row: &rusqlite::Row<'_>) -> rusqlite::Result<McpServer> {
    let transport: String = row.get(3)?;
    Ok(McpServer {
        id: ServerId::from_db(row.get(0)?),
        name: row.get(1)?,
        description: row.get(2)?,
        transport: McpTransport::parse(&transport).unwrap_or(McpTransport::Stdio),
        command: row.get(4)?,
        args: parse_json::<Vec<String>>(&row.get::<_, String>(5)?),
        env: parse_json::<BTreeMap<String, String>>(&row.get::<_, String>(6)?),
        url: row.get(7)?,
        headers: parse_json::<BTreeMap<String, String>>(&row.get::<_, String>(8)?),
        enabled: int_bool(row.get(9)?),
        proxy_id: row.get::<_, Option<String>>(10)?.map(ProxyId::from_db),
        created_at: row.get(11)?,
    })
}

const MAX_DESCRIPTION_CHARS: usize = 2000;

fn validate_server(s: &McpServer) -> Result<(), StoreError> {
    if s.description.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(StoreError::Invalid(format!(
            "server description must be at most {MAX_DESCRIPTION_CHARS} characters"
        )));
    }
    if s.name.trim().is_empty() || s.name.len() > 64 {
        return Err(StoreError::Invalid(
            "server name must be 1..=64 characters".into(),
        ));
    }
    if !s
        .name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(StoreError::Invalid(
            "server name may only contain letters, digits, '-' and '_'".into(),
        ));
    }
    match s.transport {
        McpTransport::Stdio => {
            if s.command.as_deref().unwrap_or("").trim().is_empty() {
                return Err(StoreError::Invalid("a stdio server needs a command".into()));
            }
        }
        McpTransport::Http => {
            let url = s.url.as_deref().unwrap_or("");
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return Err(StoreError::Invalid(
                    "an http server needs an http(s) url".into(),
                ));
            }
        }
    }
    Ok(())
}

impl Store {
    /// MCP servers are global: one list for every workspace.
    pub async fn list_mcp_servers(&self) -> Result<Vec<McpServer>, StoreError> {
        self.call_config(move |conn| {
            let mut stmt = conn.prepare(LIST_SERVERS)?;
            let rows = stmt.query_map([], row_to_server)?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn get_mcp_server(&self, id: &ServerId) -> Result<McpServer, StoreError> {
        let id = id.clone();
        self.call_config(move |conn| {
            let mut stmt = conn.prepare(GET_SERVER)?;
            let mut rows = stmt.query(rusqlite::params![id.as_str()])?;
            match rows.next()? {
                Some(row) => Ok(row_to_server(row)?),
                None => Err(StoreError::NotFound(format!("mcp server {id}"))),
            }
        })
        .await
    }

    pub async fn create_mcp_server(&self, input: McpServerInput) -> Result<McpServer, StoreError> {
        let server = McpServer {
            id: ServerId::new(),
            name: input.name,
            description: input.description.unwrap_or_default(),
            transport: input.transport,
            command: input.command,
            args: input.args.unwrap_or_default(),
            env: input.env.unwrap_or_default(),
            url: input.url,
            headers: input.headers.unwrap_or_default(),
            enabled: input.enabled.unwrap_or(true),
            proxy_id: input.proxy_id,
            created_at: now_ms(),
        };
        validate_server(&server)?;
        let id = server.id.clone();
        self.call_config(move |conn| {
            conn.execute(
                "INSERT INTO mcp_servers (id, name, description, transport, command, args, env, url, \
                 headers, enabled, proxy_id, created_at) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                rusqlite::params![
                    server.id.as_str(),
                    server.name,
                    server.description,
                    server.transport.as_str(),
                    server.command,
                    serde_json::to_string(&server.args)?,
                    serde_json::to_string(&server.env)?,
                    server.url,
                    serde_json::to_string(&server.headers)?,
                    bool_int(server.enabled),
                    server.proxy_id.as_ref().map(|p| p.as_str().to_string()),
                    server.created_at
                ],
            )?;
            Ok(())
        })
        .await
        .map_err(map_unique_name)?;
        self.get_mcp_server(&id).await
    }

    pub async fn patch_mcp_server(
        &self,
        id: &ServerId,
        patch: PatchMcpServerInput,
    ) -> Result<McpServer, StoreError> {
        let mut server = self.get_mcp_server(id).await?;
        if let Some(name) = patch.name {
            server.name = name;
        }
        if let Some(description) = patch.description {
            server.description = description;
        }
        if let Some(t) = patch.transport {
            server.transport = t;
        }
        if let Some(c) = patch.command {
            server.command = c;
        }
        if let Some(a) = patch.args {
            server.args = a;
        }
        if let Some(e) = patch.env {
            server.env = e;
        }
        if let Some(u) = patch.url {
            server.url = u;
        }
        if let Some(h) = patch.headers {
            server.headers = h;
        }
        if let Some(en) = patch.enabled {
            server.enabled = en;
        }
        if let Some(p) = patch.proxy_id {
            server.proxy_id = p;
        }
        validate_server(&server)?;
        let server2 = server.clone();
        self.call_config(move |conn| {
            conn.execute(
                "UPDATE mcp_servers SET name = ?2, description = ?3, transport = ?4, \
                 command = ?5, args = ?6, env = ?7, url = ?8, headers = ?9, enabled = ?10, \
                 proxy_id = ?11 WHERE id = ?1",
                rusqlite::params![
                    server2.id.as_str(),
                    server2.name,
                    server2.description,
                    server2.transport.as_str(),
                    server2.command,
                    serde_json::to_string(&server2.args)?,
                    serde_json::to_string(&server2.env)?,
                    server2.url,
                    serde_json::to_string(&server2.headers)?,
                    bool_int(server2.enabled),
                    server2.proxy_id.as_ref().map(|p| p.as_str().to_string()),
                ],
            )?;
            Ok(())
        })
        .await
        .map_err(map_unique_name)?;
        self.get_mcp_server(id).await
    }

    pub async fn delete_mcp_server(&self, id: &ServerId) -> Result<(), StoreError> {
        let id = id.clone();
        self.call_config(move |conn| {
            conn.execute(
                "DELETE FROM mcp_servers WHERE id = ?1",
                rusqlite::params![id.as_str()],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn list_mcp_tools(&self) -> Result<Vec<McpTool>, StoreError> {
        const LIST: &str = "SELECT t.server_id, s.name, t.name, t.description, t.input_schema, \
             t.effect, t.fetched_at FROM mcp_tools t JOIN mcp_servers s ON s.id = t.server_id \
             WHERE s.enabled = 1 ORDER BY s.name, t.name";
        self.call_config(move |conn| {
            let mut stmt = conn.prepare(LIST)?;
            let rows = stmt.query_map([], |row| {
                let effect: String = row.get(5)?;
                Ok(McpTool {
                    server_id: ServerId::from_db(row.get(0)?),
                    server_name: row.get(1)?,
                    name: row.get(2)?,
                    description: row.get(3)?,
                    input_schema: serde_json::from_str(&row.get::<_, String>(4)?)
                        .unwrap_or(serde_json::Value::Null),
                    effect: Effect::parse(&effect).unwrap_or(Effect::Exec),
                    fetched_at: row.get(6)?,
                })
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
    }

    /// Replace the cached tool catalog of one server in a single transaction.
    pub async fn replace_mcp_tools(
        &self,
        server_id: &ServerId,
        tools: Vec<(String, String, serde_json::Value, Effect)>,
    ) -> Result<Vec<McpTool>, StoreError> {
        let sid = server_id.clone();
        self.call_config(move |conn| {
            let tx = conn.transaction()?;
            // A refresh must not silently discard the user's effect overrides.
            let mut overrides: std::collections::HashMap<String, String> =
                std::collections::HashMap::new();
            {
                let mut stmt =
                    tx.prepare("SELECT name, effect FROM mcp_tools WHERE server_id = ?1")?;
                let rows = stmt.query_map(rusqlite::params![sid.as_str()], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })?;
                for row in rows {
                    let (name, effect) = row?;
                    overrides.insert(name, effect);
                }
            }
            tx.execute(
                "DELETE FROM mcp_tools WHERE server_id = ?1",
                rusqlite::params![sid.as_str()],
            )?;
            let now = now_ms();
            for (name, description, schema, effect) in &tools {
                let effect = overrides
                    .get(name)
                    .and_then(|s| Effect::parse(s))
                    .unwrap_or(*effect);
                tx.execute(
                    "INSERT INTO mcp_tools (server_id, name, description, input_schema, effect, \
                     fetched_at) VALUES (?1,?2,?3,?4,?5,?6)",
                    rusqlite::params![
                        sid.as_str(),
                        name,
                        description,
                        serde_json::to_string(schema)?,
                        effect.as_str(),
                        now
                    ],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await?;
        let all = self.list_mcp_tools().await?;
        Ok(all
            .into_iter()
            .filter(|t| &t.server_id == server_id)
            .collect())
    }

    pub async fn delete_mcp_tools(&self, server_id: &ServerId) -> Result<(), StoreError> {
        let sid = server_id.clone();
        self.call_config(move |conn| {
            conn.execute(
                "DELETE FROM mcp_tools WHERE server_id = ?1",
                rusqlite::params![sid.as_str()],
            )?;
            Ok(())
        })
        .await
    }
}

fn map_unique_name(e: StoreError) -> StoreError {
    if let StoreError::Sql(msg) = &e {
        if msg.contains("UNIQUE constraint failed: mcp_servers.name") {
            return StoreError::Conflict("a server with this name already exists".into());
        }
    }
    e
}

impl Store {
    /// Override the side-effect level of one discovered MCP tool.
    pub async fn set_mcp_tool_effect(
        &self,
        server_id: &ServerId,
        name: &str,
        effect: Effect,
    ) -> Result<(), StoreError> {
        let sid = server_id.clone();
        let name = name.to_string();
        self.call_config(move |conn| {
            let n = conn.execute(
                "UPDATE mcp_tools SET effect = ?3 WHERE server_id = ?1 AND name = ?2",
                rusqlite::params![sid.as_str(), name, effect.as_str()],
            )?;
            if n == 0 {
                return Err(StoreError::NotFound(format!("mcp tool {name}")));
            }
            Ok(())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn setup() -> Store {
        Store::open_in_memory().await.unwrap()
    }

    #[tokio::test]
    async fn server_crud_and_tools() {
        let store = setup().await;
        let server = store
            .create_mcp_server(McpServerInput {
                name: "fs".into(),
                description: Some("filesystem server".into()),
                transport: McpTransport::Stdio,
                command: Some("npx".into()),
                args: Some(vec!["-y".into(), "fs-server".into()]),
                env: None,
                url: None,
                headers: None,
                enabled: Some(true),
                proxy_id: None,
            })
            .await
            .unwrap();
        assert_eq!(server.args.len(), 2);
        assert!(store
            .create_mcp_server(McpServerInput {
                name: "fs".into(),
                description: None,
                transport: McpTransport::Stdio,
                command: Some("x".into()),
                args: None,
                env: None,
                url: None,
                headers: None,
                enabled: None,
                proxy_id: None,
            })
            .await
            .is_err());
        let tools = store
            .replace_mcp_tools(
                &server.id,
                vec![(
                    "read_file".into(),
                    "read".into(),
                    serde_json::json!({"type":"object"}),
                    Effect::Read,
                )],
            )
            .await
            .unwrap();
        assert_eq!(tools.len(), 1);
        let listed = store.list_mcp_tools().await.unwrap();
        assert_eq!(listed[0].server_name, "fs");
        store
            .set_mcp_tool_effect(&server.id, "read_file", Effect::Write)
            .await
            .unwrap();
        store
            .replace_mcp_tools(
                &server.id,
                vec![(
                    "read_file".into(),
                    "read again".into(),
                    serde_json::json!({"type":"object"}),
                    Effect::Read,
                )],
            )
            .await
            .unwrap();
        let listed = store.list_mcp_tools().await.unwrap();
        assert_eq!(listed[0].effect, Effect::Write);
        store.delete_mcp_server(&server.id).await.unwrap();
        assert!(store.list_mcp_tools().await.unwrap().is_empty());
    }
}
