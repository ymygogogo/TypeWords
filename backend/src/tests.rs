use super::*;
use serde_json::Value;
use std::future::IntoFuture;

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
        webauthn: WebauthnBuilder::new("localhost", &origin)
            .unwrap()
            .build()
            .unwrap(),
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
