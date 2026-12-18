//! Skill storage: reusable prompts, extracted workflows/roles/steps and scripts.

use crate::model::ids::SkillId;
use crate::model::skill::{PatchSkillInput, Skill, SkillInput, SkillScript};
use crate::store::{bool_int, int_bool, now_ms, Store, StoreError};
use serde::de::DeserializeOwned;

const SKILL_COLUMNS: &str = "id, name, description, role, workflow, steps, prompt, script, \
     scripts, source, enabled, created_at, updated_at";
const LIST_SKILLS: &str = "SELECT id, name, description, role, workflow, steps, prompt, script, \
     scripts, source, enabled, created_at, updated_at FROM skills ORDER BY name";
const GET_SKILL: &str = "SELECT id, name, description, role, workflow, steps, prompt, script, \
     scripts, source, enabled, created_at, updated_at FROM skills WHERE id = ?1";

fn parse_json_column<T: DeserializeOwned>(
    row: &rusqlite::Row<'_>,
    index: usize,
) -> rusqlite::Result<T> {
    let raw: String = row.get(index)?;
    serde_json::from_str(&raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(e),
        )
    })
}

fn row_to_skill(row: &rusqlite::Row<'_>) -> rusqlite::Result<Skill> {
    Ok(Skill {
        id: SkillId::from_db(row.get(0)?),
        name: row.get(1)?,
        description: row.get(2)?,
        role: row.get(3)?,
        workflow: row.get(4)?,
        steps: parse_json_column(row, 5)?,
        prompt: row.get(6)?,
        script: row.get(7)?,
        scripts: parse_json_column(row, 8)?,
        source: row.get(9)?,
        enabled: int_bool(row.get(10)?),
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
    })
}

const MAX_DESCRIPTION_CHARS: usize = 2000;
const MAX_PROMPT_BYTES: usize = 256 * 1024;
const MAX_SCRIPT_BYTES: usize = 256 * 1024;
const MAX_TOTAL_SCRIPT_BYTES: usize = 2 * 1024 * 1024;
const MAX_SCRIPTS: usize = 64;
const MAX_STEPS: usize = 256;
const MAX_STEP_CHARS: usize = 8192;

fn validate_skill(s: &Skill) -> Result<(), StoreError> {
    if s.name.trim().is_empty() || s.name.len() > 64 {
        return Err(StoreError::Invalid(
            "skill name must be 1..=64 characters".into(),
        ));
    }
    if !s
        .name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(StoreError::Invalid(
            "skill name may only contain letters, digits, '-' and '_'".into(),
        ));
    }
    if s.description.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(StoreError::Invalid(format!(
            "skill description must be at most {MAX_DESCRIPTION_CHARS} characters"
        )));
    }
    if s.role.len() > MAX_PROMPT_BYTES {
        return Err(StoreError::Invalid(format!(
            "skill role must be at most {MAX_PROMPT_BYTES} bytes"
        )));
    }
    if s.workflow.len() > MAX_PROMPT_BYTES {
        return Err(StoreError::Invalid(format!(
            "skill workflow must be at most {MAX_PROMPT_BYTES} bytes"
        )));
    }
    if s.steps.len() > MAX_STEPS {
        return Err(StoreError::Invalid(format!(
            "skill steps must have at most {MAX_STEPS} items"
        )));
    }
    for step in &s.steps {
        if step.chars().count() > MAX_STEP_CHARS {
            return Err(StoreError::Invalid(format!(
                "each skill step must be at most {MAX_STEP_CHARS} characters"
            )));
        }
    }
    if s.prompt.trim().is_empty()
        && s.role.trim().is_empty()
        && s.workflow.trim().is_empty()
        && s.steps.iter().all(|step| step.trim().is_empty())
    {
        return Err(StoreError::Invalid(
            "skill must contain prompt, role, workflow or steps".into(),
        ));
    }
    if s.prompt.len() > MAX_PROMPT_BYTES {
        return Err(StoreError::Invalid(format!(
            "skill prompt must be at most {MAX_PROMPT_BYTES} bytes"
        )));
    }
    if let Some(script) = &s.script {
        if script.len() > MAX_SCRIPT_BYTES {
            return Err(StoreError::Invalid(format!(
                "skill script must be at most {MAX_SCRIPT_BYTES} bytes"
            )));
        }
    }
    if s.scripts.len() > MAX_SCRIPTS {
        return Err(StoreError::Invalid(format!(
            "skill scripts must have at most {MAX_SCRIPTS} items"
        )));
    }
    let mut total_script_bytes = s.script.as_ref().map_or(0, String::len);
    for script in &s.scripts {
        if script.name.trim().is_empty() {
            return Err(StoreError::Invalid(
                "skill script name must not be empty".into(),
            ));
        }
        if script.content.len() > MAX_SCRIPT_BYTES {
            return Err(StoreError::Invalid(format!(
                "skill script {} must be at most {MAX_SCRIPT_BYTES} bytes",
                script.name
            )));
        }
        total_script_bytes += script.content.len();
    }
    if total_script_bytes > MAX_TOTAL_SCRIPT_BYTES {
        return Err(StoreError::Invalid(format!(
            "skill scripts must total at most {MAX_TOTAL_SCRIPT_BYTES} bytes"
        )));
    }
    Ok(())
}

fn steps_json(steps: &[String]) -> Result<String, StoreError> {
    serde_json::to_string(steps).map_err(|e| StoreError::Json(e.to_string()))
}

fn scripts_json(scripts: &[SkillScript]) -> Result<String, StoreError> {
    serde_json::to_string(scripts).map_err(|e| StoreError::Json(e.to_string()))
}

impl Store {
    pub async fn list_skills(&self) -> Result<Vec<Skill>, StoreError> {
        self.call_config(move |conn| {
            let mut stmt = conn.prepare(LIST_SKILLS)?;
            let rows = stmt.query_map([], row_to_skill)?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn get_skill(&self, id: &SkillId) -> Result<Skill, StoreError> {
        let id = id.clone();
        self.call_config(move |conn| {
            let mut stmt = conn.prepare(GET_SKILL)?;
            let mut rows = stmt.query(rusqlite::params![id.as_str()])?;
            match rows.next()? {
                Some(row) => Ok(row_to_skill(row)?),
                None => Err(StoreError::NotFound(format!("skill {id}"))),
            }
        })
        .await
    }

    pub async fn get_skill_by_name(&self, name: &str) -> Result<Option<Skill>, StoreError> {
        let name = name.to_string();
        self.call_config(move |conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {SKILL_COLUMNS} FROM skills WHERE name = ?1"
            ))?;
            let mut rows = stmt.query(rusqlite::params![name])?;
            match rows.next()? {
                Some(row) => Ok(Some(row_to_skill(row)?)),
                None => Ok(None),
            }
        })
        .await
    }

    pub async fn create_skill(&self, input: SkillInput) -> Result<Skill, StoreError> {
        let now = now_ms();
        let skill = Skill {
            id: SkillId::new(),
            name: input.name,
            description: input.description.unwrap_or_default(),
            role: input.role.unwrap_or_default(),
            workflow: input.workflow.unwrap_or_default(),
            steps: input.steps.unwrap_or_default(),
            prompt: input.prompt,
            script: input.script,
            scripts: input.scripts.unwrap_or_default(),
            source: input.source,
            enabled: input.enabled.unwrap_or(true),
            created_at: now,
            updated_at: now,
        };
        validate_skill(&skill)?;
        let steps = steps_json(&skill.steps)?;
        let scripts = scripts_json(&skill.scripts)?;
        let id = skill.id.clone();
        self.call_config(move |conn| {
            conn.execute(
                "INSERT INTO skills (id, name, description, role, workflow, steps, prompt, \
                 script, scripts, source, enabled, created_at, updated_at) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
                rusqlite::params![
                    skill.id.as_str(),
                    skill.name,
                    skill.description,
                    skill.role,
                    skill.workflow,
                    steps,
                    skill.prompt,
                    skill.script,
                    scripts,
                    skill.source,
                    bool_int(skill.enabled),
                    skill.created_at,
                    skill.updated_at
                ],
            )?;
            Ok(())
        })
        .await
        .map_err(map_skill_error)?;
        self.get_skill(&id).await
    }

    pub async fn patch_skill(
        &self,
        id: &SkillId,
        patch: PatchSkillInput,
    ) -> Result<Skill, StoreError> {
        let mut skill = self.get_skill(id).await?;
        if let Some(name) = patch.name {
            skill.name = name;
        }
        if let Some(description) = patch.description {
            skill.description = description;
        }
        if let Some(role) = patch.role {
            skill.role = role;
        }
        if let Some(workflow) = patch.workflow {
            skill.workflow = workflow;
        }
        if let Some(steps) = patch.steps {
            skill.steps = steps;
        }
        if let Some(prompt) = patch.prompt {
            skill.prompt = prompt;
        }
        if let Some(script) = patch.script {
            skill.script = script;
        }
        if let Some(scripts) = patch.scripts {
            skill.scripts = scripts;
        }
        if let Some(source) = patch.source {
            skill.source = source;
        }
        if let Some(enabled) = patch.enabled {
            skill.enabled = enabled;
        }
        skill.updated_at = now_ms();
        validate_skill(&skill)?;
        let steps = steps_json(&skill.steps)?;
        let scripts = scripts_json(&skill.scripts)?;
        let skill = skill.clone();
        self.call_config(move |conn| {
            conn.execute(
                "UPDATE skills SET name = ?1, description = ?2, role = ?3, workflow = ?4, \
                 steps = ?5, prompt = ?6, script = ?7, scripts = ?8, source = ?9, \
                 enabled = ?10, updated_at = ?11 WHERE id = ?12",
                rusqlite::params![
                    skill.name,
                    skill.description,
                    skill.role,
                    skill.workflow,
                    steps,
                    skill.prompt,
                    skill.script,
                    scripts,
                    skill.source,
                    bool_int(skill.enabled),
                    skill.updated_at,
                    skill.id.as_str()
                ],
            )?;
            Ok(())
        })
        .await
        .map_err(map_skill_error)?;
        self.get_skill(id).await
    }

    pub async fn delete_skill(&self, id: &SkillId) -> Result<(), StoreError> {
        let key = id.as_str().to_string();
        let removed = self
            .call_config(move |conn| {
                Ok(conn.execute(
                    "DELETE FROM skills WHERE id = ?1",
                    rusqlite::params![key],
                )?)
            })
            .await?;
        if removed == 0 {
            return Err(StoreError::NotFound(format!("skill {id}")));
        }
        Ok(())
    }
}

fn map_skill_error(e: StoreError) -> StoreError {
    match &e {
        StoreError::Sql(msg) if msg.contains("UNIQUE constraint failed: skills.name") => {
            StoreError::Conflict("a skill with that name already exists".into())
        }
        _ => e,
    }
}
