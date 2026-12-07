//! End-to-end: HTTP auth plus the realtime socket, against a real Postgres.
//! Skipped unless DATABASE_URL is set (CI sets it).

use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use doctree_proto::sync::{CollabKind, Hello, SyncRequest, Update};
use doctree_proto::{Body as Frame, Envelope};
use doctree_server::auth::Keys;
use doctree_server::{AppState, router};
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use prost::Message as _;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;
use uuid::Uuid;
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{GetString, Map, ReadTxn, StateVector, Text, Transact};

type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct Server {
    app: axum::Router,
    addr: std::net::SocketAddr,
    db: doctree_db::PgPool,
}

async fn start() -> Option<Server> {
    let url = std::env::var("DATABASE_URL").ok()?;
    let db = doctree_db::connect_and_migrate(&url).await.expect("database");
    let app = router(AppState::new(Some(db.clone()), Keys::random()), None);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let served = app.clone();
    tokio::spawn(async move { axum::serve(listener, served).await.unwrap() });
    Some(Server { app, addr, db })
}

impl Server {
    async fn call(&self, method: &str, path: &str, token: Option<&str>, body: Value) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if let Some(token) = token {
            req = req.header("authorization", format!("Bearer {token}"));
        }
        let res = self.app.clone().oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn sign_up(&self) -> Value {
        let email = format!("{}@test.doctree", Uuid::new_v4());
        let (status, body) = self.call("POST", "/api/auth/signup", None, json!({"email": email, "password": "long enough"})).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body
    }

    async fn socket(&self, workspace: &str, token: &str) -> Socket {
        let url = format!("ws://{}/api/workspaces/{workspace}/sync", self.addr);
        let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        send(&mut ws, Frame::Hello(Hello { access_token: token.into() })).await;
        ws
    }
}

async fn send(ws: &mut Socket, body: Frame) {
    ws.send(Message::Binary(Envelope { body: Some(body) }.encode_to_vec().into())).await.unwrap();
}

/// The next protocol frame (skipping pings), or the close code.
async fn next(ws: &mut Socket) -> Result<Frame, u16> {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.expect("timed out").expect("socket ended");
        match msg.unwrap() {
            Message::Binary(bytes) => return Ok(Envelope::decode(bytes).unwrap().body.unwrap()),
            Message::Close(frame) => return Err(frame.map_or(0, |f| f.code.into())),
            _ => {}
        }
    }
}

async fn ready(ws: &mut Socket) {
    match next(ws).await {
        Ok(Frame::Notice(n)) if n.code == "ready" => {}
        other => panic!("expected ready, got {other:?}"),
    }
}

/// Attach a doc with an empty state vector; returns the server's update.
async fn attach(ws: &mut Socket, oid: Uuid, kind: CollabKind, doc: &yrs::Doc) -> Vec<u8> {
    let sv = doc.transact().state_vector().encode_v1();
    send(ws, Frame::SyncRequest(SyncRequest { oid: oid.as_bytes().to_vec(), kind: kind as i32, state_vector: sv })).await;
    let Ok(Frame::Update(update)) = next(ws).await else { panic!("expected update") };
    let Ok(Frame::SyncRequest(_)) = next(ws).await else { panic!("expected the server's sync request") };
    update.update
}

fn apply(doc: &yrs::Doc, update: &[u8]) {
    doc.transact_mut().apply_update(yrs::Update::decode_v1(update).unwrap()).unwrap();
}

#[tokio::test]
async fn sign_up_sync_and_collaborate() {
    let Some(server) = start().await else { return eprintln!("DATABASE_URL not set: skipped") };

    // Sign up: the server creates a workspace with two spaces in its folder doc.
    let session = server.sign_up().await;
    let token = session["access_token"].as_str().unwrap().to_owned();
    let workspace = session["new_workspace"].as_str().unwrap().to_owned();
    let ws_id = Uuid::parse_str(&workspace).unwrap();
    let (status, me) = server.call("GET", "/api/me", Some(&token), Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["workspaces"][0]["id"], workspace);
    assert_eq!(me["workspaces"][0]["role"], "owner");

    let mut a = server.socket(&workspace, &token).await;
    ready(&mut a).await;
    let folder = yrs::Doc::new();
    apply(&folder, &attach(&mut a, ws_id, CollabKind::Folder, &folder).await);
    let pages = folder.get_or_insert_map("pages");
    assert_eq!(pages.len(&folder.transact()), 2, "General and Private");

    // Only the workspace's own id may be a folder doc.
    send(&mut a, Frame::SyncRequest(SyncRequest { oid: Uuid::new_v4().as_bytes().to_vec(), kind: CollabKind::Folder as i32, state_vector: vec![0] })).await;
    let Ok(Frame::Notice(n)) = next(&mut a).await else { panic!() };
    assert_eq!(n.code, "bad_kind");

    // Two sockets on one page: an edit on A is stored, acknowledged and reaches B.
    let page = Uuid::new_v4();
    let doc_a = yrs::Doc::new();
    attach(&mut a, page, CollabKind::Document, &doc_a).await;
    let mut b = server.socket(&workspace, &token).await;
    ready(&mut b).await;
    let doc_b = yrs::Doc::new();
    attach(&mut b, page, CollabKind::Document, &doc_b).await;

    let text = doc_a.get_or_insert_text("t");
    let update = {
        let mut txn = doc_a.transact_mut();
        text.insert(&mut txn, 0, "hello");
        txn.encode_update_v1()
    };
    send(&mut a, Frame::Update(Update { oid: page.as_bytes().to_vec(), kind: CollabKind::Document as i32, seq: 0, update })).await;
    let Ok(Frame::Ack(ack)) = next(&mut a).await else { panic!("expected ack") };
    assert!(ack.seq > 0);
    let Ok(Frame::Update(relayed)) = next(&mut b).await else { panic!("expected relayed update") };
    assert_eq!(relayed.seq, ack.seq);
    apply(&doc_b, &relayed.update);
    let text_b = doc_b.get_or_insert_text("t");
    assert_eq!(text_b.get_string(&doc_b.transact()), "hello");

    // After compaction a fresh device still gets everything.
    let compacted = doctree_server::compactor::run_once(&server.db, 1, 0.0).await.unwrap();
    assert!(compacted >= 1);
    let mut c = server.socket(&workspace, &token).await;
    ready(&mut c).await;
    let doc_c = yrs::Doc::new();
    apply(&doc_c, &attach(&mut c, page, CollabKind::Document, &doc_c).await);
    let text_c = doc_c.get_or_insert_text("t");
    assert_eq!(text_c.get_string(&doc_c.transact()), "hello");
    // ...and a device that already has it gets nothing new.
    let again = attach(&mut c, page, CollabKind::Document, &doc_c).await;
    let empty = yrs::Doc::new().transact().encode_state_as_update_v1(&StateVector::default());
    assert_eq!(again, empty);

    // Someone else cannot open this workspace, and a page id cannot be reused across workspaces.
    let other = server.sign_up().await;
    let other_token = other["access_token"].as_str().unwrap();
    let mut x = server.socket(&workspace, other_token).await;
    assert_eq!(next(&mut x).await.unwrap_err(), 4403);
    let mut y = server.socket(other["new_workspace"].as_str().unwrap(), other_token).await;
    ready(&mut y).await;
    send(&mut y, Frame::SyncRequest(SyncRequest { oid: page.as_bytes().to_vec(), kind: CollabKind::Document as i32, state_vector: vec![0] })).await;
    let Ok(Frame::Notice(n)) = next(&mut y).await else { panic!() };
    assert_eq!(n.code, "forbidden");

    // A bad token is refused.
    let mut z = server.socket(&workspace, "nope").await;
    assert_eq!(next(&mut z).await.unwrap_err(), 4401);
}

#[tokio::test]
async fn accounts_and_refresh_tokens() {
    let Some(server) = start().await else { return eprintln!("DATABASE_URL not set: skipped") };
    let session = server.sign_up().await;
    let email = session["user"]["email"].as_str().unwrap().to_owned();

    let (status, body) = server.call("POST", "/api/auth/signup", None, json!({"email": email.to_uppercase(), "password": "long enough"})).await;
    assert_eq!((status, body["error"].as_str()), (StatusCode::CONFLICT, Some("email_taken")));
    let (status, _) = server.call("POST", "/api/auth/login", None, json!({"email": email, "password": "wrong one"})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, login) = server.call("POST", "/api/auth/login", None, json!({"email": email, "password": "long enough"})).await;
    assert_eq!(status, StatusCode::OK);

    // Refreshing rotates the token. The old one still works briefly, for a
    // client that lost the response; signing out ends a token at once.
    let refresh = login["refresh_token"].clone();
    let (status, renewed) = server.call("POST", "/api/auth/refresh", None, json!({"refresh_token": refresh})).await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(renewed["refresh_token"], refresh);
    let (status, _) = server.call("POST", "/api/auth/refresh", None, json!({"refresh_token": refresh})).await;
    assert_eq!(status, StatusCode::OK, "retry within the grace period");
    let (status, _) = server.call("POST", "/api/auth/logout", None, json!({"refresh_token": refresh})).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = server.call("POST", "/api/auth/refresh", None, json!({"refresh_token": refresh})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // Long-used tokens are dead too.
    let renewed_token = renewed["refresh_token"].as_str().unwrap();
    sqlx_age_token(&server, renewed_token).await;
    let (status, _) = server.call("POST", "/api/auth/refresh", None, json!({"refresh_token": renewed_token})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Owners add members; members then see the workspace.
    let other = server.sign_up().await;
    let workspace = session["new_workspace"].as_str().unwrap();
    let path = format!("/api/workspaces/{workspace}/members");
    let owner_token = session["access_token"].as_str().unwrap();
    let (status, _) = server.call("POST", &path, Some(owner_token), json!({"email": other["user"]["email"]})).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, me) = server.call("GET", "/api/me", Some(other["access_token"].as_str().unwrap()), Value::Null).await;
    let ids: Vec<&str> = me["workspaces"].as_array().unwrap().iter().filter_map(|w| w["id"].as_str()).collect();
    assert!(ids.contains(&workspace));
    // ...but members cannot add people.
    let (status, _) = server.call("POST", &path, Some(other["access_token"].as_str().unwrap()), json!({"email": email})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// Mark a refresh token as used a minute ago.
async fn sqlx_age_token(server: &Server, token: &str) {
    use sha2::Digest;
    let hash: String = sha2::Sha256::digest(token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    doctree_db::sqlx::query("UPDATE refresh_token SET revoked_at = now() - interval '1 minute' WHERE token_hash = $1")
        .bind(hash)
        .execute(&server.db)
        .await
        .unwrap();
}
