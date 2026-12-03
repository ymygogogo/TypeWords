use crate::{auth, digest, now, secret, Error, Result, Shared};
use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use axum::{
    extract::State,
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use rand::rngs::OsRng;
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;
use uuid::Uuid;

pub struct Passwords {
    slots: Arc<Semaphore>,
    dummy_hash: String,
    attempts: Mutex<HashMap<String, (Instant, u8)>>,
}

impl Passwords {
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self {
            slots: Arc::new(Semaphore::new(2)),
            dummy_hash: hash(&secret())
                .map_err(|_| anyhow::anyhow!("Argon2 initialization failed"))?,
            attempts: Mutex::new(HashMap::new()),
        })
    }

    fn attempt(&self, id: &str) -> Result<()> {
        let now = Instant::now();
        let mut attempts = self.attempts.lock().expect("password attempt lock");
        attempts.retain(|_, (expires, _)| *expires > now);
        let (_, count) = attempts
            .entry(id.to_owned())
            .or_insert((now + Duration::from_secs(300), 0));
        if *count >= 8 {
            return Err(too_many());
        }
        *count += 1;
        Ok(())
    }

    async fn work<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let permit = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| too_many())?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            job()
        })
        .await
        .map_err(|_| storage_error())?
    }
}

fn too_many() -> Error {
    Error(StatusCode::TOO_MANY_REQUESTS, "try_again_later")
}

fn storage_error() -> Error {
    Error(StatusCode::INTERNAL_SERVER_ERROR, "storage_error")
}

fn rejected() -> Error {
    Error(StatusCode::UNAUTHORIZED, "invalid_credentials")
}

fn hash(password: &str) -> Result<String> {
    Argon2::default()
        .hash_password(password.as_bytes(), &SaltString::generate(&mut OsRng))
        .map(|hash| hash.to_string())
        .map_err(|_| storage_error())
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Request {
    Login {
        name: String,
        password: String,
    },
    Invite {
        name: String,
        code: String,
        password: String,
    },
    Recovery {
        code: String,
        password: String,
    },
}

pub async fn authenticate(
    State(app): State<Shared>,
    Json(request): Json<Request>,
) -> Result<Response> {
    let passwords = app
        .passwords
        .as_ref()
        .ok_or(Error(StatusCode::NOT_FOUND, "password_unavailable"))?;
    let token = secret();
    let session_hash = digest(&token);
    let mut recovery_code = None;
    let user = match request {
        Request::Login { name, password } => {
            if password.len() > 512 {
                return Err(rejected());
            }
            let name = auth::name(Some(name))?;
            let credential: Option<(String, String)> = sqlx::query_as(
                "SELECT p.user_id, p.hash FROM passwords p JOIN users u ON u.id = p.user_id WHERE u.name = ?",
            ).bind(&name).fetch_optional(&app.db).await?;
            if let Some((id, _)) = &credential {
                passwords.attempt(id)?;
            }
            let stored = credential
                .as_ref()
                .map(|(_, hash)| hash)
                .unwrap_or(&passwords.dummy_hash)
                .clone();
            let verified = passwords
                .work(move || {
                    let hash = PasswordHash::new(&stored).map_err(|_| storage_error())?;
                    Ok(Argon2::default()
                        .verify_password(password.as_bytes(), &hash)
                        .is_ok())
                })
                .await?;
            let (id, hash) = credential.filter(|_| verified).ok_or_else(rejected)?;
            let inserted = sqlx::query("INSERT INTO sessions (token, user_id, expires) SELECT ?, user_id, ? FROM passwords WHERE user_id = ? AND hash = ?")
                .bind(&session_hash).bind(now() + auth::SESSION_AGE).bind(&id).bind(hash)
                .execute(&app.db).await?;
            if inserted.rows_affected() != 1 {
                return Err(rejected());
            }
            passwords
                .attempts
                .lock()
                .expect("password attempt lock")
                .remove(&id);
            auth::User { id, name }
        }
        request => {
            let (kind, invited, code, password) = match request {
                Request::Invite {
                    name,
                    code,
                    password,
                } => ("invite", Some(auth::name(Some(name))?), code, password),
                Request::Recovery { code, password } => ("recovery", None, code, password),
                Request::Login { .. } => unreachable!(),
            };
            if password.len() > 512 || !(12..=128).contains(&password.chars().count()) {
                return Err(Error(StatusCode::BAD_REQUEST, "invalid_password_length"));
            }
            let code = digest(code.trim());
            let available: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM codes WHERE token = ? AND kind = ? AND expires > ?)",
            )
            .bind(&code)
            .bind(kind)
            .bind(now())
            .fetch_one(&app.db)
            .await?;
            if !available {
                return Err(rejected());
            }
            let hash = passwords.work(move || hash(&password)).await?;
            let mut tx = app.db.begin().await?;
            let owner = sqlx::query_scalar::<_, Option<String>>(
                "DELETE FROM codes WHERE token = ? AND kind = ? AND expires > ? RETURNING user_id",
            )
            .bind(code)
            .bind(kind)
            .bind(now())
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(rejected)?;
            let user = if let Some(name) = invited {
                let id = Uuid::new_v4().to_string();
                sqlx::query("INSERT INTO users (id, name) VALUES (?, ?)")
                    .bind(&id)
                    .bind(&name)
                    .execute(&mut *tx)
                    .await?;
                auth::User { id, name }
            } else {
                let id = owner.ok_or_else(rejected)?;
                let user = sqlx::query_as("SELECT id, name FROM users WHERE id = ?")
                    .bind(&id)
                    .fetch_optional(&mut *tx)
                    .await?
                    .ok_or_else(rejected)?;
                for query in [
                    "DELETE FROM sessions WHERE user_id = ?",
                    "DELETE FROM credentials WHERE user_id = ?",
                    "DELETE FROM codes WHERE user_id = ?",
                ] {
                    sqlx::query(query).bind(&id).execute(&mut *tx).await?;
                }
                user
            };
            sqlx::query("INSERT INTO passwords (user_id, hash) VALUES (?, ?) ON CONFLICT (user_id) DO UPDATE SET hash = excluded.hash")
                .bind(&user.id).bind(hash).execute(&mut *tx).await?;
            let recovery = secret();
            sqlx::query(
                "INSERT INTO codes (token, kind, user_id, expires) VALUES (?, 'recovery', ?, ?)",
            )
            .bind(digest(&recovery))
            .bind(&user.id)
            .bind(now() + auth::RECOVERY_AGE)
            .execute(&mut *tx)
            .await?;
            sqlx::query("INSERT INTO sessions (token, user_id, expires) VALUES (?, ?, ?)")
                .bind(&session_hash)
                .bind(&user.id)
                .bind(now() + auth::SESSION_AGE)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            passwords
                .attempts
                .lock()
                .expect("password attempt lock")
                .remove(&user.id);
            recovery_code = Some(recovery);
            user
        }
    };
    Ok((
        [(
            header::SET_COOKIE,
            auth::set_cookie(&app, auth::SESSION, &token, auth::SESSION_AGE),
        )],
        Json(json!({ "user": user, "recoveryCode": recovery_code })),
    )
        .into_response())
}
