use super::{auth::authenticate, error::ApiError};
use crate::db::UnlockResult;
use crate::domain::TECH_TREE;
use crate::state::AppState;
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::HeaderMap,
    routing::{get, post},
};
use serde::Serialize;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/component-packs", get(list_packs))
        .route("/component-packs/{pack_id}/unlock", post(unlock_pack))
        .route("/organism-components", get(list_all))
        .route("/organism-components/unlocked", get(list_unlocked))
        .route("/organism-components/locked", get(list_locked))
        .route(
            "/organism-components/{component_id}/unlock",
            post(unlock_component),
        )
}

#[derive(Serialize)]
struct DataResponse<T> {
    data: T,
}

async fn list_packs(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<DataResponse<serde_json::Value>>, ApiError> {
    let user = authenticate(&state, &headers).await?.user_id;
    let repo = &state.component_unlocks;
    let (owned, model_count) = tokio::try_join!(repo.list_for_user(user), repo.model_count(user))
        .map_err(|error| {
        tracing::error!(%error, "failed to load tech tree");
        ApiError::Internal
    })?;
    let packs: Vec<_> = TECH_TREE
        .iter()
        .map(|pack| {
            let mut node = serde_json::json!(pack);
            node["owned"] = serde_json::json!(
                pack.unlock.default_unlocked || pack.components.iter().all(|id| owned.contains(id))
            );
            node["available"] =
                serde_json::json!(pack.prerequisites().iter().all(|id| owned.contains(id)));
            for method in &pack.unlock.methods {
                if let crate::domain::ComponentUnlockMethod::ModelCount { count } = method {
                    node["task"] = serde_json::json!({
                        "name": "保存生物模型", "name_en": "Save organism models",
                        "progress": model_count, "goal": count,
                        "ready": model_count >= i64::from(*count)
                    });
                }
            }
            node
        })
        .collect();
    Ok(Json(DataResponse {
        data: serde_json::json!({
            "packs": packs
        }),
    }))
}

async fn list_all(
    State(state): State<AppState>,
) -> Result<Json<DataResponse<Vec<crate::domain::ComponentDefinition>>>, ApiError> {
    let components = state.components.iter().cloned().collect();
    Ok(Json(DataResponse { data: components }))
}

async fn list_unlocked(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<DataResponse<Vec<crate::domain::ComponentDefinition>>>, ApiError> {
    let session = authenticate(&state, &headers).await?;
    let unlocked = state
        .component_unlocks
        .list_for_user(session.user_id)
        .await
        .map_err(|error| {
            tracing::error!(target: "api", %error, user_id = session.user_id, "failed to query unlocked components");
            ApiError::Internal
        })?;
    let components = state
        .components
        .iter()
        .filter(|component| {
            component.unlock.default_unlocked || unlocked.contains(component.id.as_str())
        })
        .cloned()
        .collect();

    Ok(Json(DataResponse { data: components }))
}

async fn list_locked(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<DataResponse<Vec<crate::domain::ComponentDefinition>>>, ApiError> {
    let session = authenticate(&state, &headers).await?;
    let unlocked = state
        .component_unlocks
        .list_for_user(session.user_id)
        .await
        .map_err(|error| {
            tracing::error!(target: "api", %error, user_id = session.user_id, "failed to query unlocked components");
            ApiError::Internal
        })?;
    let components = state
        .components
        .iter()
        .filter(|component| {
            !component.unlock.default_unlocked && !unlocked.contains(component.id.as_str())
        })
        .cloned()
        .collect();

    Ok(Json(DataResponse { data: components }))
}

#[derive(Serialize)]
struct UnlockResponse {
    component: crate::domain::ComponentDefinition,
    energy_coins: i64,
    gold_coins: i64,
}

#[derive(serde::Deserialize)]
struct UnlockOptions {
    #[serde(default)]
    paid: bool,
}

async fn unlock_pack(
    options: Query<UnlockOptions>,
    state: State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<DataResponse<UnlockResponse>>, ApiError> {
    let pack = TECH_TREE
        .iter()
        .find(|p| p.id == id)
        .ok_or(ApiError::NotFound)?;
    unlock_component(options, state, headers, Path(pack.components[0].clone())).await
}

// Legacy component requests use the same whole-pack transaction.
async fn unlock_component(
    Query(options): Query<UnlockOptions>,
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(component_id): Path<String>,
) -> Result<Json<DataResponse<UnlockResponse>>, ApiError> {
    let session = authenticate(&state, &headers).await?;
    let component = state
        .components
        .get(&component_id)
        .ok_or(ApiError::NotFound)?;

    if component.unlock.default_unlocked {
        let data = state
            .player_data
            .get(session.user_id)
            .await
            .map_err(|error| {
                tracing::error!(target: "api", %error, "failed to query player wallet");
                ApiError::Internal
            })?;
        return Ok(Json(DataResponse {
            data: UnlockResponse {
                component: component.clone(),
                energy_coins: data.energy_coins,
                gold_coins: data.gold_coins,
            },
        }));
    }

    // Free claims must never fall through to a charge on stale client data.
    use crate::domain::ComponentUnlockMethod::{EnergyCoins, GoldCoins};
    let pack = TECH_TREE
        .iter()
        .find(|p| p.components.contains(&component_id))
        .ok_or(ApiError::NotFound)?;
    let mut methods = pack.unlock.methods.clone();
    let paid = |m: &crate::domain::ComponentUnlockMethod| {
        matches!(m, EnergyCoins { .. } | GoldCoins { .. })
    };
    if options.paid {
        methods.sort_by_key(paid);
    } else {
        methods.retain(|m| !paid(m));
    }
    let result = state
        .component_unlocks
        .unlock_with_methods(session.user_id, &pack.components, &pack.prerequisites(), &methods)
        .await
        .map_err(|error| {
            tracing::error!(target: "api", %error, user_id = session.user_id, %component_id, "failed to unlock component");
            ApiError::Internal
        })?;

    match result {
        UnlockResult::MissingPrerequisite => {
            return Err(ApiError::Conflict("请先解锁前置组件包".into()));
        }
        UnlockResult::InsufficientFunds => {
            return Err(ApiError::Conflict("任务条件未满足或余额不足".to_string()));
        }
        UnlockResult::Unlocked | UnlockResult::AlreadyUnlocked => {}
    }

    let data = state
        .player_data
        .get(session.user_id)
        .await
        .map_err(|error| {
            tracing::error!(target: "api", %error, "failed to query player wallet after unlock");
            ApiError::Internal
        })?;
    Ok(Json(DataResponse {
        data: UnlockResponse {
            component: component.clone(),
            energy_coins: data.energy_coins,
            gold_coins: data.gold_coins,
        },
    }))
}
