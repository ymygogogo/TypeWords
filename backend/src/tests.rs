use super::*;
use serde_json::Value;
use std::future::IntoFuture;

#[tokio::test]
async fn password_registration_login_and_recovery_on_ip() {
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::migrate!().run(&db).await.unwrap();
    let origin = Url::parse("https://192.0.2.1:20443").unwrap();
    let app = Arc::new(App {
        origin,
        db,
        passwords: Some(password::Passwords::new().unwrap()),
        webauthn: None,
        ceremonies: Pending::new(),
        wechat_flows: Pending::new(),
        wechat: None,
        http: reqwest::Client::new(),
    });
    let invite = auth::issue_code(&app.db, "invite", None, 600)
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!("http://{}{API}", listener.local_addr().unwrap());
    let server = tokio::spawn(axum::serve(listener, router(app.clone())).into_future());
    let client = reqwest::Client::new();
    let request = |body: Value| {
        client
            .post(format!("{api}/auth/password"))
            .header(header::ORIGIN, "https://192.0.2.1:20443")
            .json(&body)
    };
    let password = "test8pwd";
    let signup = json!({"action": "invite", "name": "demo", "code": invite, "password": password});
    let mut short_signup = signup.clone();
    short_signup["password"] = json!("testpwd");
    let rejected = request(short_signup).send().await.unwrap();
    assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        rejected.json::<Value>().await.unwrap()["error"],
        "invalid_password_length"
    );
    let response = request(signup.clone()).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(cookie.contains("HttpOnly") && cookie.contains("Secure"));
    let cookie = cookie.split(';').next().unwrap().to_owned();
    let body: Value = response.json().await.unwrap();
    let recovery = body["recoveryCode"].as_str().unwrap();
    let hash: String = sqlx::query_scalar("SELECT hash FROM passwords")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert!(hash.starts_with("$argon2id$") && !hash.contains(password));
    assert_eq!(
        request(signup).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let login = json!({"action": "login", "name": "demo", "password": password});
    assert_eq!(
        request(login.clone()).send().await.unwrap().status(),
        StatusCode::OK
    );
    let reset = json!({"action": "recovery", "code": recovery, "password": "new8pass"});
    let response = request(reset.clone()).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_ne!(
        response.json::<Value>().await.unwrap()["recoveryCode"],
        recovery
    );
    assert_eq!(
        request(reset).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        request(login).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let current = client
        .get(format!("{api}/session"))
        .header(header::COOKIE, cookie)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(current["user"].is_null());
    assert_eq!(current["passwordLogin"], true);
    server.abort();
}

#[tokio::test]
async fn isolated_snapshots_conflict_and_unauthenticated_requests() {
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::migrate!().run(&db).await.unwrap();
    let origin = Url::parse("http://localhost:19553").unwrap();
    let app = Arc::new(App {
        db,
        webauthn: Some(
            WebauthnBuilder::new("localhost", &origin)
                .unwrap()
                .build()
                .unwrap(),
        ),
        passwords: None,
        origin,
        ceremonies: Pending::new(),
        wechat_flows: Pending::new(),
        wechat: None,
        http: reqwest::Client::new(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let api = format!("http://{address}{API}");
    let server = tokio::spawn(axum::serve(listener, router(app.clone())).into_future());
    let client = reqwest::Client::new();
    let mut cookies = Vec::new();
    for name in ["alpha", "bravo"] {
        let user = auth::User {
            id: Uuid::new_v4().to_string(),
            name: name.into(),
        };
        sqlx::query("INSERT INTO users (id, name) VALUES (?, ?)")
            .bind(&user.id)
            .bind(&user.name)
            .execute(&app.db)
            .await
            .unwrap();
        let session = auth::new_session(&app, &user).await.unwrap();
        cookies.push(session.split(';').next().unwrap().to_string());
    }
    let path = format!("{api}/snapshot");
    let payload = |word| {
        json!({
            "version": 5,
            "val": {
                "dict": { "version": 4, "val": {
                    "word": { "bookList": [word] },
                    "article": { "bookList": [] }
                }},
                "setting": { "version": 23, "val": {} },
                "PracticeSaveWord": { "version": 1, "val": {} },
                "PracticeSaveArticle": { "version": 1, "val": {} }
            }
        })
    };
    let save = |revision, data| {
        client
            .put(&path)
            .header(header::ORIGIN, "http://localhost:19553")
            .header(header::COOKIE, &cookies[0])
            .json(&json!({ "revision": revision, "data": data }))
    };
    assert_eq!(
        client.get(&path).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .put(&path)
            .header(header::COOKIE, &cookies[0])
            .json(&json!({"revision": 0, "data": payload("wrong-origin")}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        save(0, json!({"invalid": true}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    let first = save(0, payload("apple")).send().await.unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(first.json::<Value>().await.unwrap()["revision"], 1);
    let identical = save(0, payload("apple")).send().await.unwrap();
    assert_eq!(identical.json::<Value>().await.unwrap()["revision"], 1);
    let (one, two) = tokio::join!(
        save(1, payload("banana")).send(),
        save(1, payload("pear")).send()
    );
    let statuses = [one.unwrap().status(), two.unwrap().status()];
    assert!(statuses.contains(&StatusCode::OK));
    assert!(statuses.contains(&StatusCode::CONFLICT));
    let other = client
        .get(&path)
        .header(header::COOKIE, &cookies[1])
        .send()
        .await
        .unwrap();
    assert_eq!(
        other.json::<Value>().await.unwrap(),
        json!({"revision": 0, "data": null})
    );
    let wechat = client
        .post(format!("{api}/auth/wechat/start"))
        .header(header::ORIGIN, "http://localhost:19553")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(wechat.status(), StatusCode::NOT_FOUND);
    server.abort();
}

#[test]
fn challenges_are_single_use() {
    let pending = Pending::new();
    let key = pending.insert(42).unwrap();
    assert_eq!(pending.take(&key).unwrap(), 42);
    assert!(pending.take(&key).is_err());
}
