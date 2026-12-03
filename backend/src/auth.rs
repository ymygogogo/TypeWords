use crate::{digest, now, secret, Error, Result, Shared};
use axum::{
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{FromRow, SqlitePool};
use uuid::Uuid;
use webauthn_rs::prelude::*;

pub(crate) const SESSION: &str = "tw_session";
pub(crate) const SESSION_AGE: i64 = 30 * 86400;
pub(crate) const RECOVERY_AGE: i64 = 20 * 365 * 86400;

#[derive(Clone, FromRow, Serialize)]
pub struct User {
    pub id: String,
    pub name: String,
}

pub enum Ceremony {
    Register {
        user: User,
        kind: String,
        code: String,
        state: PasskeyRegistration,
    },
    Login {
        user: User,
        state: PasskeyAuthentication,
    },
}

#[derive(Deserialize)]
pub struct Start {
    action: String,
    name: Option<String>,
    code: Option<String>,
}

#[derive(Deserialize)]
pub struct Finish {
    challenge: String,
    credential: Value,
}

pub async fn issue_code(
    db: &SqlitePool,
    kind: &str,
    user: Option<&str>,
    age: i64,
) -> Result<String> {
    let token = secret();
    sqlx::query("INSERT INTO codes (token, kind, user_id, expires) VALUES (?, ?, ?, ?)")
        .bind(digest(&token))
        .bind(kind)
        .bind(user)
        .bind(now() + age)
        .execute(db)
        .await?;
    Ok(token)
}

pub fn cookie(headers: &HeaderMap, key: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|part| part.trim().split_once('='))
        .find(|(name, _)| *name == key)
        .and_then(|(_, token)| {
            (token.len() == 43
                && token
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-'))
            .then(|| token.to_owned())
        })
}

pub fn set_cookie(app: &crate::App, key: &str, token: &str, age: i64) -> String {
    let secure = if app.origin.scheme() == "https" {
        "; Secure"
    } else {
        ""
    };
    format!("{key}={token}; Path=/typewords/api; HttpOnly; SameSite=Lax; Max-Age={age}{secure}")
}

pub async fn user(app: &crate::App, headers: &HeaderMap) -> Result<Option<User>> {
    let Some(token) = cookie(headers, SESSION) else {
        return Ok(None);
    };
    Ok(sqlx::query_as(
        "SELECT u.id, u.name FROM users u JOIN sessions s ON s.user_id = u.id
        WHERE s.token = ? AND s.expires > ?",
    )
    .bind(digest(&token))
    .bind(now())
    .fetch_optional(&app.db)
    .await?)
}

pub async fn require_user(app: &crate::App, headers: &HeaderMap) -> Result<User> {
    user(app, headers)
        .await?
        .ok_or(Error(StatusCode::UNAUTHORIZED, "sign_in_required"))
}

pub async fn new_session(app: &crate::App, user: &User) -> Result<String> {
    let token = secret();
    sqlx::query("INSERT INTO sessions (token, user_id, expires) VALUES (?, ?, ?)")
        .bind(digest(&token))
        .bind(&user.id)
        .bind(now() + SESSION_AGE)
        .execute(&app.db)
        .await?;
    Ok(set_cookie(app, SESSION, &token, SESSION_AGE))
}

pub async fn viewer(State(app): State<Shared>, headers: HeaderMap) -> Result<Json<Value>> {
    Ok(Json(
        json!({ "user": user(&app, &headers).await?, "wechatEnabled": app.wechat.is_some(), "passwordLogin": app.passwords.is_some() }),
    ))
}

pub async fn logout(State(app): State<Shared>, headers: HeaderMap) -> Result<Response> {
    if let Some(token) = cookie(&headers, SESSION) {
        sqlx::query("DELETE FROM sessions WHERE token = ?")
            .bind(digest(&token))
            .execute(&app.db)
            .await?;
    }
    Ok((
        [(header::SET_COOKIE, set_cookie(&app, SESSION, "", 0))],
        StatusCode::NO_CONTENT,
    )
        .into_response())
}

pub async fn device(State(app): State<Shared>, headers: HeaderMap) -> Result<Json<Value>> {
    passkeys(&app)?;
    let user = require_user(&app, &headers).await?;
    Ok(Json(
        json!({ "code": issue_code(&app.db, "device", Some(&user.id), 600).await? }),
    ))
}

pub(crate) fn name(value: Option<String>) -> Result<String> {
    let name = value.unwrap_or_default().trim().to_ascii_lowercase();
    if !(3..=32).contains(&name.len())
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
    {
        return Err(Error(StatusCode::BAD_REQUEST, "invalid_account_name"));
    }
    Ok(name)
}

fn passkeys(app: &crate::App) -> Result<&Webauthn> {
    app.webauthn
        .as_ref()
        .ok_or(Error(StatusCode::NOT_FOUND, "passkey_unavailable"))
}

async fn credentials(db: &SqlitePool, user: &User) -> Result<Vec<Passkey>> {
    let values: Vec<String> =
        sqlx::query_scalar("SELECT credential FROM credentials WHERE user_id = ?")
            .bind(&user.id)
            .fetch_all(db)
            .await?;
    Ok(values
        .iter()
        .map(|value| serde_json::from_str(value))
        .collect::<serde_json::Result<_>>()?)
}

pub async fn start(State(app): State<Shared>, Json(request): Json<Start>) -> Result<Json<Value>> {
    let webauthn = passkeys(&app)?;
    let unavailable = || Error(StatusCode::BAD_REQUEST, "invalid_auth_request");
    let rejected = || Error(StatusCode::UNAUTHORIZED, "invalid_credentials");
    let (options, ceremony) = if request.action == "login" {
        let user: User = sqlx::query_as("SELECT id, name FROM users WHERE name = ?")
            .bind(name(request.name)?)
            .fetch_optional(&app.db)
            .await?
            .ok_or_else(rejected)?;
        let passkeys = credentials(&app.db, &user).await?;
        let (options, state) = webauthn
            .start_passkey_authentication(&passkeys)
            .map_err(|_| rejected())?;
        (
            serde_json::to_value(options)?,
            Ceremony::Login { user, state },
        )
    } else {
        let kind = request.action;
        if !matches!(kind.as_str(), "invite" | "device" | "recovery") {
            return Err(unavailable());
        }
        let code = digest(request.code.as_deref().ok_or_else(unavailable)?.trim());
        let owner: Option<String> = sqlx::query_scalar::<_, Option<String>>(
            "SELECT user_id FROM codes WHERE token = ? AND kind = ? AND expires > ?",
        )
        .bind(&code)
        .bind(&kind)
        .bind(now())
        .fetch_optional(&app.db)
        .await?
        .ok_or_else(rejected)?;
        let user: User = if kind == "invite" {
            User {
                id: Uuid::new_v4().to_string(),
                name: name(request.name)?,
            }
        } else {
            sqlx::query_as("SELECT id, name FROM users WHERE id = ?")
                .bind(owner)
                .fetch_optional(&app.db)
                .await?
                .ok_or_else(rejected)?
        };
        let exclude = credentials(&app.db, &user)
            .await?
            .iter()
            .map(|key| key.cred_id().clone())
            .collect();
        let (options, state) = webauthn
            .start_passkey_registration(
                Uuid::parse_str(&user.id)
                    .map_err(|_| Error(StatusCode::INTERNAL_SERVER_ERROR, "storage_error"))?,
                &user.name,
                &user.name,
                Some(exclude),
            )
            .map_err(|_| unavailable())?;
        (
            serde_json::to_value(options)?,
            Ceremony::Register {
                user,
                kind,
                code,
                state,
            },
        )
    };
    Ok(Json(
        json!({ "challenge": app.ceremonies.insert(ceremony)?, "options": options }),
    ))
}

pub async fn finish(State(app): State<Shared>, Json(request): Json<Finish>) -> Result<Response> {
    let webauthn = passkeys(&app)?;
    let rejected = || Error(StatusCode::UNAUTHORIZED, "invalid_credentials");
    let mut recovery_code = None;
    let user = match app.ceremonies.take(&request.challenge)? {
        Ceremony::Register {
            user,
            kind,
            code,
            state,
        } => {
            let credential: RegisterPublicKeyCredential =
                serde_json::from_value(request.credential).map_err(|_| rejected())?;
            let key = webauthn
                .finish_passkey_registration(&credential, &state)
                .map_err(|_| rejected())?;
            let mut tx = app.db.begin().await?;
            let deleted =
                sqlx::query("DELETE FROM codes WHERE token = ? AND kind = ? AND expires > ?")
                    .bind(&code)
                    .bind(&kind)
                    .bind(now())
                    .execute(&mut *tx)
                    .await?;
            if deleted.rows_affected() != 1 {
                return Err(rejected());
            }
            if kind == "invite" {
                sqlx::query("INSERT INTO users (id, name) VALUES (?, ?)")
                    .bind(&user.id)
                    .bind(&user.name)
                    .execute(&mut *tx)
                    .await?;
            }
            if kind == "recovery" {
                for query in [
                    "DELETE FROM credentials WHERE user_id = ?",
                    "DELETE FROM sessions WHERE user_id = ?",
                    "DELETE FROM codes WHERE user_id = ?",
                ] {
                    sqlx::query(query).bind(&user.id).execute(&mut *tx).await?;
                }
            }
            sqlx::query("INSERT INTO credentials (id, user_id, credential) VALUES (?, ?, ?)")
                .bind(URL_SAFE_NO_PAD.encode(key.cred_id().as_ref()))
                .bind(&user.id)
                .bind(serde_json::to_string(&key)?)
                .execute(&mut *tx)
                .await?;
            if kind != "device" {
                let code = secret();
                sqlx::query("INSERT INTO codes (token, kind, user_id, expires) VALUES (?, 'recovery', ?, ?)")
                    .bind(digest(&code)).bind(&user.id).bind(now() + RECOVERY_AGE).execute(&mut *tx).await?;
                recovery_code = Some(code);
            }
            tx.commit().await?;
            user
        }
        Ceremony::Login { user, state } => {
            let credential: PublicKeyCredential =
                serde_json::from_value(request.credential).map_err(|_| rejected())?;
            let result = webauthn
                .finish_passkey_authentication(&credential, &state)
                .map_err(|_| rejected())?;
            let id = URL_SAFE_NO_PAD.encode(result.cred_id().as_ref());
            let mut tx = app.db.begin().await?;
            let previous: String = sqlx::query_scalar(
                "SELECT credential FROM credentials WHERE id = ? AND user_id = ?",
            )
            .bind(&id)
            .bind(&user.id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(rejected)?;
            let mut key: Passkey = serde_json::from_str(&previous)?;
            // A concurrent login must not move the stored authenticator counter backwards.
            key.update_credential(&result);
            sqlx::query("UPDATE credentials SET credential = ? WHERE id = ? AND user_id = ?")
                .bind(serde_json::to_string(&key)?)
                .bind(id)
                .bind(&user.id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            user
        }
    };
    let session = new_session(&app, &user).await?;
    Ok((
        [(header::SET_COOKIE, session)],
        Json(json!({ "user": user, "recoveryCode": recovery_code })),
    )
        .into_response())
}
