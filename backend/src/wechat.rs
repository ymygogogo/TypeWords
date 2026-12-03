use crate::{auth, digest, now, secret, Error, Result, Shared, API};
use axum::{
    extract::{Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::env;
use url::Url;

const COOKIE: &str = "tw_wechat";

pub struct Config {
    app_id: String,
    app_secret: String,
}

impl Config {
    pub fn load() -> anyhow::Result<Option<Self>> {
        let app_id = env::var("TW_WECHAT_APP_ID").unwrap_or_default();
        let app_secret = env::var("TW_WECHAT_APP_SECRET").unwrap_or_default();
        match (app_id.is_empty(), app_secret.is_empty()) {
            (true, true) => Ok(None),
            (false, false) => Ok(Some(Self { app_id, app_secret })),
            _ => anyhow::bail!("configure both WeChat fields or leave both empty"),
        }
    }
}

pub struct Flow {
    browser: String,
    link: Option<String>,
}

#[derive(Deserialize)]
pub struct Start {
    link_code: Option<String>,
}

#[derive(Deserialize)]
pub struct Callback {
    state: String,
    code: Option<String>,
}

#[derive(Deserialize)]
struct Token {
    openid: Option<String>,
    errcode: Option<i64>,
}

fn disabled() -> Error {
    Error(StatusCode::NOT_FOUND, "wechat_disabled")
}

pub async fn link_code(State(app): State<Shared>, headers: HeaderMap) -> Result<Json<Value>> {
    app.wechat.as_ref().ok_or_else(disabled)?;
    let user = auth::require_user(&app, &headers).await?;
    Ok(Json(
        json!({ "code": auth::issue_code(&app.db, "wechat", Some(&user.id), 600).await? }),
    ))
}

pub async fn start(State(app): State<Shared>, Json(request): Json<Start>) -> Result<Response> {
    let config = app.wechat.as_ref().ok_or_else(disabled)?;
    let callback = app
        .origin
        .join(&format!("{API}/auth/wechat/callback"))
        .expect("valid callback");
    let browser = secret();
    let state = app.wechat_flows.insert(Flow {
        browser: digest(&browser),
        link: request.link_code.map(|code| digest(code.trim())),
    })?;
    let mut url = Url::parse("https://open.weixin.qq.com/connect/oauth2/authorize").unwrap();
    url.query_pairs_mut()
        .append_pair("appid", &config.app_id)
        .append_pair("redirect_uri", callback.as_str())
        .append_pair("response_type", "code")
        .append_pair("scope", "snsapi_base")
        .append_pair("state", &state);
    url.set_fragment(Some("wechat_redirect"));
    Ok((
        [(
            header::SET_COOKIE,
            auth::set_cookie(&app, COOKIE, &browser, 300),
        )],
        Json(json!({ "url": url.as_str() })),
    )
        .into_response())
}

pub async fn callback(
    State(app): State<Shared>,
    headers: HeaderMap,
    Query(query): Query<Callback>,
) -> Result<Response> {
    app.wechat.as_ref().ok_or_else(disabled)?;
    let response = complete(&app, &headers, query).await;
    let cookie = auth::set_cookie(&app, COOKIE, "", 0);
    let location = if response.is_ok() {
        "/typewords/setting?index=10"
    } else {
        "/typewords/setting?index=10&wechat=failed"
    };
    let mut result = Redirect::to(location).into_response();
    result
        .headers_mut()
        .append(header::SET_COOKIE, cookie.parse().unwrap());
    if let Ok(session) = response {
        result
            .headers_mut()
            .append(header::SET_COOKIE, session.parse().unwrap());
    }
    Ok(result)
}

async fn complete(app: &crate::App, headers: &HeaderMap, query: Callback) -> Result<String> {
    let reject = || Error(StatusCode::UNAUTHORIZED, "wechat_authorization_failed");
    let config = app.wechat.as_ref().ok_or_else(disabled)?;
    let browser = auth::cookie(headers, COOKIE).ok_or_else(reject)?;
    let flow = app.wechat_flows.take(&query.state)?;
    if flow.browser != digest(&browser) {
        return Err(reject());
    }
    let code = query.code.ok_or_else(reject)?;
    let token: Token = app
        .http
        .get("https://api.weixin.qq.com/sns/oauth2/access_token")
        .query(&[
            ("appid", config.app_id.as_str()),
            ("secret", config.app_secret.as_str()),
            ("code", code.as_str()),
            ("grant_type", "authorization_code"),
        ])
        .send()
        .await
        .map_err(|_| reject())?
        .error_for_status()
        .map_err(|_| reject())?
        .json()
        .await
        .map_err(|_| reject())?;
    if token.errcode.unwrap_or(0) != 0 {
        return Err(reject());
    }
    let open_id = token
        .openid
        .filter(|id| !id.is_empty())
        .ok_or_else(reject)?;
    let user: auth::User = if let Some(link) = flow.link {
        let mut tx = app.db.begin().await?;
        let user_id: String = sqlx::query_scalar(
            "DELETE FROM codes WHERE token = ? AND kind = 'wechat' AND expires > ? RETURNING user_id"
        ).bind(link).bind(now()).fetch_optional(&mut *tx).await?.ok_or_else(reject)?;
        sqlx::query(
            "INSERT INTO wechat_identities (app_id, open_id, user_id) VALUES (?, ?, ?)
            ON CONFLICT (app_id, open_id) DO NOTHING",
        )
        .bind(&config.app_id)
        .bind(&open_id)
        .bind(&user_id)
        .execute(&mut *tx)
        .await?;
        let user: auth::User = sqlx::query_as(
            "SELECT u.id, u.name FROM users u JOIN wechat_identities w
            ON w.user_id = u.id WHERE w.app_id = ? AND w.open_id = ? AND w.user_id = ?",
        )
        .bind(&config.app_id)
        .bind(&open_id)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(reject)?;
        tx.commit().await?;
        user
    } else {
        sqlx::query_as(
            "SELECT u.id, u.name FROM users u JOIN wechat_identities w ON w.user_id = u.id
            WHERE w.app_id = ? AND w.open_id = ?",
        )
        .bind(&config.app_id)
        .bind(open_id)
        .fetch_optional(&app.db)
        .await?
        .ok_or_else(reject)?
    };
    auth::new_session(app, &user).await
}
