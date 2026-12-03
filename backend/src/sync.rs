use crate::{auth, Error, Result, Shared, MAX_SNAPSHOT};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, SqliteConnection};

#[derive(FromRow)]
struct Stored {
    revision: i64,
    payload: String,
}
#[derive(Serialize)]
pub struct Snapshot {
    revision: i64,
    data: Option<Value>,
}
#[derive(Deserialize)]
pub struct Write {
    revision: i64,
    data: Value,
}

async fn snapshot(connection: &mut SqliteConnection, user_id: &str) -> Result<Snapshot> {
    let row: Option<Stored> =
        sqlx::query_as("SELECT revision, payload FROM snapshots WHERE user_id = ?")
            .bind(user_id)
            .fetch_optional(connection)
            .await?;
    match row {
        Some(row) => Ok(Snapshot {
            revision: row.revision,
            data: Some(serde_json::from_str(&row.payload)?),
        }),
        None => Ok(Snapshot {
            revision: 0,
            data: None,
        }),
    }
}

pub async fn read(State(app): State<Shared>, headers: HeaderMap) -> Result<Json<Snapshot>> {
    let user = auth::require_user(&app, &headers).await?;
    let mut connection = app.db.acquire().await?;
    Ok(Json(snapshot(&mut connection, &user.id).await?))
}

fn valid(data: &Value) -> bool {
    data["version"].as_u64() == Some(5)
        && data["val"]["dict"]["version"].as_u64().is_some()
        && data["val"]["dict"]["val"]["word"]["bookList"].is_array()
        && data["val"]["dict"]["val"]["article"]["bookList"].is_array()
        && data["val"]["setting"]["version"].as_u64().is_some()
        && data["val"]["setting"]["val"].is_object()
        && ["PracticeSaveWord", "PracticeSaveArticle"]
            .iter()
            .all(|key| {
                data["val"][*key]["version"].as_u64().is_some()
                    && data["val"][*key]["val"].is_object()
            })
}

pub async fn write(
    State(app): State<Shared>,
    headers: HeaderMap,
    Json(request): Json<Write>,
) -> Result<Response> {
    let user = auth::require_user(&app, &headers).await?;
    if request.revision < 0 || !valid(&request.data) {
        return Err(Error(StatusCode::BAD_REQUEST, "invalid_snapshot"));
    }
    let payload = serde_json::to_string(&request.data)?;
    if payload.len() > MAX_SNAPSHOT {
        return Err(Error(StatusCode::PAYLOAD_TOO_LARGE, "snapshot_too_large"));
    }

    let mut tx = app.db.begin().await?;
    let previous = snapshot(&mut tx, &user.id).await?;
    if previous.data.as_ref() == Some(&request.data) {
        return Ok(Json(previous).into_response());
    }
    if previous.revision != request.revision {
        return Ok((StatusCode::CONFLICT, Json(previous)).into_response());
    }
    let revision = previous.revision + 1;
    sqlx::query("INSERT INTO snapshots (user_id, revision, payload) VALUES (?, ?, ?)
        ON CONFLICT(user_id) DO UPDATE SET revision = excluded.revision, payload = excluded.payload")
        .bind(user.id).bind(revision).bind(payload).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(Snapshot {
        revision,
        data: Some(request.data),
    })
    .into_response())
}
