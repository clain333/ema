//! agent: sub-agent dispatch and control, selected by `op`.

use super::args::AgentArgs;
use super::{schema, Tool, ToolContext};
use crate::model::tool::{Effect, ExecutionMode, ToolResult};
use futures::future::BoxFuture;
use std::time::Instant;

fn facade(ctx: &ToolContext) -> Result<&std::sync::Arc<dyn super::RoleFacade>, ToolResult> {
    ctx.roles
        .as_ref()
        .ok_or_else(|| ToolResult::err("sub-agents are not available in this run", 0))
}

async fn attach_skills(ctx: &ToolContext, task: String, names: Option<Vec<String>>) -> Result<String, String> {
    let Some(names) = names else {
        return Ok(task);
    };
    if names.is_empty() {
        return Ok(task);
    }
    let mut out = String::new();
    for name in names {
        let Some(skill) = ctx
            .store
            .get_skill_by_name(&name)
            .await
            .map_err(|e| format!("failed to load skill {name}: {e}"))?
        else {
            return Err(format!("unknown skill: {name}"));
        };
        let enabled = match &ctx.skills_enabled {
            Some(names) => names.iter().any(|n| n == &name),
            None => skill.enabled,
        };
        if !enabled {
            return Err(format!("skill is disabled: {name}"));
        }
        out.push_str(&skill.render_for_prompt());
        out.push('\n');
    }
    if out.trim().is_empty() {
        return Ok(task);
    }
    Ok(format!("{out}# 任务\n{task}"))
}

pub struct AgentTool;

impl Tool for AgentTool {
    fn name(&self) -> &'static str {
        "agent"
    }
    fn description(&self) -> &'static str {
        "Dispatch and control sub-agents. `op=spawn` starts a child agent with a self-contained task and returns immediately unless `wait=true`; multiple spawn calls issued in the same turn run concurrently. The child inherits the current workspace's enabled built-in tools, MCP servers and skills (except dispatch itself) and always uses AI approval for tool calls. You may choose the child's provider, model, reasoning_effort, max_output_tokens, temperature, max_tokens and max_wall_clock_ms, and attach skills whose prompt and script are prepended to the task. `op=list` reports this session's runs; `op=models` lists the models available for sub-agent spawn; `op=result` fetches a run's status and final report; `op=steer` queues a message for a running child (delivered at the next turn boundary); `op=abort` cancels one immediately."
    }
    fn prompt_snippet(&self) -> &'static str {
        "子agent：spawn 派发（task、skills?、wait?、provider/model/reasoning_effort 等，同轮多个并发；继承工作区内置工具/MCP/技能，工具调用只走 AI 审批）、list 列出、result 取报告、steer 引导、abort 中止、models 获取可用模型"
    }
    fn parameters(&self) -> serde_json::Value {
        schema::<AgentArgs>()
    }
    fn execution_mode(&self) -> ExecutionMode {
        // Multiple agent calls in one assistant turn (e.g. parallel spawns)
        // must run concurrently instead of waiting for each other.
        ExecutionMode::Parallel
    }
    /// `list` and `result` are read-only; everything else runs or controls a
    /// child, so an unparsable call must fall back to the conservative value.
    fn effect(&self, args: &serde_json::Value) -> Effect {
        match serde_json::from_value::<AgentArgs>(args.clone()) {
            Ok(a) if a.is_read_only() => Effect::Read,
            _ => Effect::Exec,
        }
    }
    fn run<'a>(
        &'a self,
        args: serde_json::Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            let start = Instant::now();
            let args: AgentArgs = match serde_json::from_value(args) {
                Ok(a) => a,
                Err(e) => return ToolResult::err(format!("invalid tool arguments: {e}"), 0),
            };
            let facade = match facade(ctx) {
                Ok(f) => f,
                Err(e) => return e,
            };
            let ms = |start: Instant| start.elapsed().as_millis() as u64;
            match args {
                AgentArgs::Spawn {
                    task,
                    skills,
                    wait,
                    provider,
                    model,
                    reasoning_effort,
                    max_output_tokens,
                    temperature,
                    max_tokens,
                    max_wall_clock_ms,
                } => {
                    if task.trim().is_empty() {
                        return ToolResult::err("task must not be empty", 0);
                    }
                    let task = match attach_skills(ctx, task, skills).await {
                        Ok(t) => t,
                        Err(e) => return ToolResult::err(e, ms(start)),
                    };
                    let budget = crate::tools::RoleBudget {
                        max_tokens,
                        max_wall_clock_ms,
                    };
                    let spec = crate::tools::SubagentSpec {
                        provider,
                        model,
                        reasoning_effort,
                        max_output_tokens,
                        temperature,
                    };
                    match facade
                        .spawn(
                            &task,
                            wait.unwrap_or(false),
                            ctx.cancel.clone(),
                            budget,
                            spec,
                        )
                        .await
                    {
                        Ok(out) => ToolResult::ok(out, ms(start)),
                        Err(e) => ToolResult::err(e, ms(start)),
                    }
                }
                AgentArgs::Result { run_id } => match facade.result(&run_id).await {
                    Ok(run) => ToolResult::ok(
                        serde_json::json!({
                            "run_id": run.id,
                            "model": run.role,
                            "status": run.status.as_str(),
                            "task": run.task,
                            "report": run.report,
                            "error": run.error,
                            "tokens": run.tokens,
                            "turns": run.turns,
                        })
                        .to_string(),
                        ms(start),
                    ),
                    Err(e) => ToolResult::err(e, ms(start)),
                },
                AgentArgs::List {} => {
                    let runs = facade.list().await;
                    let items: Vec<serde_json::Value> = runs
                        .iter()
                        .map(|r| {
                            serde_json::json!({
                                "run_id": r.id,
                                "model": r.role,
                                "status": r.status.as_str(),
                                "task": r.task,
                                "turns": r.turns,
                                "tokens": r.tokens,
                                "error": r.error,
                            })
                        })
                        .collect();
                    ToolResult::ok(serde_json::json!({ "runs": items }).to_string(), ms(start))
                }
                AgentArgs::Models {} => {
                    let models = facade.models();
                    ToolResult::ok(
                        serde_json::json!({ "models": models }).to_string(),
                        ms(start),
                    )
                }
                AgentArgs::Steer { run_id, message } => {
                    match facade.steer(&run_id, &message).await {
                        Ok(()) => ToolResult::ok(
                            format!("steering message queued for {run_id}"),
                            ms(start),
                        ),
                        Err(e) => ToolResult::err(e, ms(start)),
                    }
                }
                AgentArgs::Abort { run_id } => match facade.abort(&run_id).await {
                    Ok(()) => ToolResult::ok(format!("aborted {run_id}"), ms(start)),
                    Err(e) => ToolResult::err(e, ms(start)),
                },
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ids::{ProjectId, SessionId};
    use crate::model::tool::ToolLimits;
    use crate::tools::{RoleFacade, RunFiles, Tool, ToolContext};
    use futures::FutureExt;
    use std::sync::{Arc, Mutex};
    use tokio_util::sync::CancellationToken;

    #[derive(Default)]
    struct FakeFacade {
        waits: Mutex<Vec<bool>>,
        tasks: Mutex<Vec<String>>,
    }

    impl RoleFacade for FakeFacade {
        fn spawn<'a>(
            &'a self,
            task: &'a str,
            wait: bool,
            _cancel: CancellationToken,
            _budget: crate::tools::RoleBudget,
            _spec: crate::tools::SubagentSpec,
        ) -> BoxFuture<'a, Result<String, String>> {
            self.waits.lock().unwrap().push(wait);
            self.tasks.lock().unwrap().push(task.to_string());
            async move { Ok("child report".to_string()) }.boxed()
        }

        fn list<'a>(&'a self) -> BoxFuture<'a, Vec<crate::store::role_repo::RoleRun>> {
            async move { Vec::new() }.boxed()
        }

        fn models(&self) -> Vec<String> {
            vec!["openai/child-model".into(), "openai/fast-model".into()]
        }

        fn result<'a>(
            &'a self,
            _run_id: &'a str,
        ) -> BoxFuture<'a, Result<crate::store::role_repo::RoleRun, String>> {
            async move { Err("not found".to_string()) }.boxed()
        }

        fn steer<'a>(
            &'a self,
            _run_id: &'a str,
            _message: &'a str,
        ) -> BoxFuture<'a, Result<(), String>> {
            async move { Ok(()) }.boxed()
        }

        fn abort<'a>(&'a self, _run_id: &'a str) -> BoxFuture<'a, Result<(), String>> {
            async move { Ok(()) }.boxed()
        }

        fn cancel_all<'a>(&'a self) -> BoxFuture<'a, ()> {
            async move {}.boxed()
        }
    }

    async fn ctx_with(facade: Arc<dyn RoleFacade>) -> ToolContext {
        ToolContext {
            cwd: std::env::temp_dir(),
            limits: ToolLimits::default(),
            cancel: CancellationToken::new(),
            proxy_env: Default::default(),
            extra_env: Default::default(),
            store: crate::store::Store::open_in_memory().await.unwrap(),
            project_id: ProjectId::new(),
            session_id: SessionId::new(),
            run_id: "run".into(),
            run_files: Arc::new(RunFiles::default()),
            roles: Some(facade),
            mcp: None,
            mcp_servers: None,
            skills_enabled: None,
            activated: Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }

    #[tokio::test]
    async fn spawn_is_async_by_default_and_honors_wait_true() {
        let facade = Arc::new(FakeFacade::default());
        let ctx = ctx_with(facade.clone()).await;
        let tool = AgentTool;

        let out = tool
            .run(serde_json::json!({"op": "spawn", "task": "do it"}), &ctx)
            .await;
        assert!(out.ok, "{}", out.output);
        assert_eq!(out.output, "child report");

        let out = tool
            .run(
                serde_json::json!({"op": "spawn", "task": "do it", "wait": true}),
                &ctx,
            )
            .await;
        assert!(out.ok, "{}", out.output);

        let out = tool
            .run(
                serde_json::json!({"op": "spawn", "task": "do it", "wait": false}),
                &ctx,
            )
            .await;
        assert!(out.ok, "{}", out.output);

        assert_eq!(*facade.waits.lock().unwrap(), vec![false, true, false]);

        // An empty task never reaches the facade.
        let out = tool
            .run(serde_json::json!({"op": "spawn", "task": "  "}), &ctx)
            .await;
        assert!(!out.ok);
        assert!(out.output.contains("task must not be empty"));
        assert_eq!(facade.waits.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn spawn_attaches_skill_prompt_and_script() {
        let facade = Arc::new(FakeFacade::default());
        let ctx = ctx_with(facade.clone()).await;
        ctx.store
            .create_skill(crate::model::skill::SkillInput {
                name: "deploy".into(),
                description: Some("部署流程".into()),
                role: None,
                workflow: None,
                steps: None,
                prompt: "先构建再发布".into(),
                script: Some("echo deploy".into()),
                scripts: None,
                source: None,
                enabled: Some(true),
            })
            .await
            .unwrap();
        let tool = AgentTool;
        let out = tool
            .run(
                serde_json::json!({"op": "spawn", "task": "上线", "skills": ["deploy"]}),
                &ctx,
            )
            .await;
        assert!(out.ok, "{}", out.output);
        let tasks = facade.tasks.lock().unwrap();
        assert!(tasks[0].contains("先构建再发布"));
        assert!(tasks[0].contains("echo deploy"));
        assert!(tasks[0].contains("# 任务\n上线"));

        let out = tool
            .run(
                serde_json::json!({"op": "spawn", "task": "x", "skills": ["missing"]}),
                &ctx,
            )
            .await;
        assert!(!out.ok);
        assert!(out.output.contains("unknown skill"));
    }

    #[tokio::test]
    async fn list_steer_and_abort_are_one_tool() {
        let facade = Arc::new(FakeFacade::default());
        let ctx = ctx_with(facade).await;
        let tool = AgentTool;

        let out = tool.run(serde_json::json!({"op": "list"}), &ctx).await;
        assert!(out.ok, "{}", out.output);
        assert!(out.output.contains("\"runs\""));

        let out = tool.run(serde_json::json!({"op": "models"}), &ctx).await;
        assert!(out.ok, "{}", out.output);
        assert!(out.output.contains("openai/child-model"));
        assert_eq!(tool.effect(&serde_json::json!({"op": "models"})), Effect::Read);

        let out = tool
            .run(
                serde_json::json!({"op": "steer", "run_id": "run_1", "message": "go left"}),
                &ctx,
            )
            .await;
        assert!(out.ok, "{}", out.output);
        assert_eq!(out.output, "steering message queued for run_1");

        let out = tool
            .run(serde_json::json!({"op": "abort", "run_id": "run_1"}), &ctx)
            .await;
        assert!(out.ok, "{}", out.output);
        assert_eq!(out.output, "aborted run_1");

        // Effect: only `list`/`result` are read-only, and bad args stay conservative.
        assert_eq!(
            tool.effect(&serde_json::json!({"op": "list"})),
            Effect::Read
        );
        assert_eq!(
            tool.effect(&serde_json::json!({"op": "result", "run_id": "r"})),
            Effect::Read
        );
        assert_eq!(
            tool.effect(&serde_json::json!({"op": "abort", "run_id": "r"})),
            Effect::Exec
        );
        assert_eq!(tool.effect(&serde_json::json!({})), Effect::Exec);
        assert_eq!(tool.execution_mode(), ExecutionMode::Parallel);
    }
}
