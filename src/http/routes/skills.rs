//! Skill CRUD: reusable prompts plus optional script code.

use crate::http::error::ApiError;
use crate::http::AppState;
use crate::model::ids::SkillId;
use crate::model::skill::{PatchSkillInput, Skill, SkillInput};
use axum::extract::{Path, State};
use axum::routing::get;
use crate::http::extract::Json;
use axum::Router;
use serde_json::{json, Value};
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/skills", get(list).post(create))
        .route("/skills/{id}", get(get_one).patch(update).delete(remove))
}

async fn list(State(state): State<Arc<AppState>>) -> Result<Json<Vec<Skill>>, ApiError> {
    Ok(Json(state.store.list_skills().await?))
}

async fn get_one(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Skill>, ApiError> {
    Ok(Json(
        state.store.get_skill(&SkillId::from_db(id)).await?,
    ))
}

async fn create(
    State(state): State<Arc<AppState>>,
    Json(body): Json<SkillInput>,
) -> Result<Json<Skill>, ApiError> {
    Ok(Json(state.store.create_skill(body).await?))
}

async fn update(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<PatchSkillInput>,
) -> Result<Json<Skill>, ApiError> {
    Ok(Json(
        state.store.patch_skill(&SkillId::from_db(id), body).await?,
    ))
}

async fn remove(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    state.store.delete_skill(&SkillId::from_db(id)).await?;
    Ok(Json(json!({"ok": true})))
}
