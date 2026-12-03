mod auth;
mod password;
mod sync;
mod wechat;

use axum::{
    extract::{DefaultBodyLimit, Request, State},
    http::{header, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rand::{rngs::OsRng, RngCore};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
    SqlitePool,
};
use std::{
    collections::HashMap,
    env,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use url::Url;
use webauthn_rs::prelude::*;

const API: &str = "/typewords/api";
const MAX_SNAPSHOT: usize = 8 * 1024 * 1024;

struct App {
    db: SqlitePool,
    origin: Url,
    webauthn: Option<Webauthn>,
    passwords: Option<password::Passwords>,
    ceremonies: Pending<auth::Ceremony>,
    wechat_flows: Pending<wechat::Flow>,
    wechat: Option<wechat::Config>,
    http: reqwest::Client,
}

type Shared = Arc<App>;
type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
struct Error(StatusCode, &'static str);

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        if let sqlx::Error::Database(database) = &error {
            if database.is_unique_violation() {
                return Error(StatusCode::CONFLICT, "already_exists");
            }
        }
        eprintln!("Database operation failed: {error}");
        Error(StatusCode::INTERNAL_SERVER_ERROR, "storage_error")
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        eprintln!("Stored data format error: {error}");
        Error(StatusCode::INTERNAL_SERVER_ERROR, "storage_error")
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_secs() as i64
}

fn secret() -> String {
    let mut bytes = [0; 32];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn digest(value: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(value.as_bytes()))
}

struct Pending<T>(Mutex<HashMap<String, (i64, T)>>);

impl<T> Pending<T> {
    fn new() -> Self {
        Self(Mutex::new(HashMap::new()))
    }

    fn insert(&self, item: T) -> Result<String> {
        let mut entries = self.0.lock().expect("pending lock");
        let time = now();
        entries.retain(|_, (expiry, _)| *expiry > time);
        if entries.len() >= 512 {
            return Err(Error(StatusCode::TOO_MANY_REQUESTS, "try_again_later"));
        }
        let key = secret();
        entries.insert(key.clone(), (time + 300, item));
        Ok(key)
    }

    fn take(&self, key: &str) -> Result<T> {
        self.0
            .lock()
            .expect("pending lock")
            .remove(key)
            .filter(|(expiry, _)| *expiry > now())
            .map(|(_, entry)| entry)
            .ok_or(Error(StatusCode::BAD_REQUEST, "challenge_expired"))
    }
}

async fn headers(State(app): State<Shared>, request: Request, next: Next) -> Response {
    if !request.method().is_safe()
        && request
            .headers()
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok())
            != Some(app.origin.origin().ascii_serialization().as_str())
    {
        return Error(StatusCode::FORBIDDEN, "origin_mismatch").into_response();
    }
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    response
        .headers_mut()
        .insert(header::REFERRER_POLICY, "no-referrer".parse().unwrap());
    response
}

async fn health(State(app): State<Shared>) -> Result<&'static str> {
    sqlx::query("SELECT 1").execute(&app.db).await?;
    Ok("ok")
}

fn router(app: Shared) -> Router {
    let routes = Router::new()
        .route("/healthz", get(health))
        .route("/session", get(auth::viewer))
        .route(
            "/auth/password",
            post(password::authenticate).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/auth/start", post(auth::start))
        .route("/auth/finish", post(auth::finish))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/device", post(auth::device))
        .route("/auth/wechat/link-code", post(wechat::link_code))
        .route("/auth/wechat/start", post(wechat::start))
        .route("/auth/wechat/callback", get(wechat::callback))
        .route("/snapshot", get(sync::read).put(sync::write))
        .layer(DefaultBodyLimit::max(MAX_SNAPSHOT + 4096))
        .layer(middleware::from_fn_with_state(app.clone(), headers))
        .with_state(app);
    Router::new().nest(API, routes)
}

#[tokio::main(worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    let db_path = env::var("TW_DATABASE").unwrap_or_else(|_| "typewords.sqlite".into());
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(&db_path)
                .create_if_missing(true)
                .journal_mode(SqliteJournalMode::Wal)
                .foreign_keys(true)
                .busy_timeout(Duration::from_secs(5)),
        )
        .await?;
    sqlx::migrate!().run(&db).await?;

    match env::args().nth(1).as_deref() {
        Some("invite") => {
            println!(
                "{}",
                auth::issue_code(&db, "invite", None, 86400)
                    .await
                    .map_err(|e| anyhow::anyhow!("{e:?}"))?
            );
            return Ok(());
        }
        Some("backup") => {
            let destination = env::args()
                .nth(2)
                .ok_or_else(|| anyhow::anyhow!("backup destination required"))?;
            anyhow::ensure!(
                !std::path::Path::new(&destination).exists(),
                "backup destination already exists"
            );
            sqlx::query("VACUUM INTO ?")
                .bind(destination)
                .execute(&db)
                .await?;
            return Ok(());
        }
        Some("serve") | None => {}
        Some(_) => anyhow::bail!("expected serve, invite, or backup <file>"),
    }

    let origin = Url::parse(&env::var("TW_ORIGIN")?)?;
    anyhow::ensure!(
        origin.path() == "/"
            && origin.username().is_empty()
            && origin.password().is_none()
            && origin.query().is_none()
            && origin.fragment().is_none(),
        "TW_ORIGIN must be an origin"
    );
    anyhow::ensure!(
        origin.host().is_some()
            && (origin.scheme() == "https"
                || (origin.scheme() == "http" && origin.domain() == Some("localhost"))),
        "TW_ORIGIN requires HTTPS outside localhost"
    );
    let password_login =
        origin.domain().is_none() || env::var("TW_PASSWORD_LOGIN").as_deref() == Ok("true");
    let webauthn = if password_login {
        None
    } else {
        Some(
            WebauthnBuilder::new(origin.domain().expect("domain origin"), &origin)?
                .rp_name("TypeWords")
                .build()?,
        )
    };
    let passwords = password_login.then(password::Passwords::new).transpose()?;
    let wechat = wechat::Config::load()?;
    anyhow::ensure!(
        origin.domain().is_some() || wechat.is_none(),
        "WeChat requires a DNS hostname"
    );
    let app = Arc::new(App {
        db,
        origin,
        webauthn,
        passwords,
        ceremonies: Pending::new(),
        wechat_flows: Pending::new(),
        wechat,
        http: reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()?,
    });
    let addr = env::var("TW_LISTEN").unwrap_or_else(|_| "127.0.0.1:8092".into());
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    eprintln!("TypeWords API listening on {addr}");
    axum::serve(listener, router(app))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests;
