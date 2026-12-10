//! End-to-end: HTTP auth plus the realtime socket, against a real Postgres.
//! Skipped unless DATABASE_URL is set (CI sets it).

use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use doctree_proto::sync::{
    AccessChanged, Awareness, CollabKind, Hello, SyncBatch, SyncRequest, Update,
};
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

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct Server {
    app: axum::Router,
    addr: std::net::SocketAddr,
    db: doctree_db::PgPool,
    outbox: std::sync::Arc<std::sync::Mutex<Vec<doctree_server::mail::Email>>>,
}

async fn start() -> Option<Server> {
    start_with(None).await
}

async fn start_with(ai: Option<doctree_server::llm::Llm>) -> Option<Server> {
    start_with_setup(ai, doctree_server::ai_settings::AiSetup::default()).await
}

async fn start_with_setup(
    ai: Option<doctree_server::llm::Llm>,
    setup: doctree_server::ai_settings::AiSetup,
) -> Option<Server> {
    start_tweaked(move |s| s.with_ai(ai).with_ai_setup(setup)).await
}

/// A server whose state `tweak` adjusts first.
async fn start_tweaked(tweak: impl FnOnce(AppState) -> AppState) -> Option<Server> {
    let url = std::env::var("DATABASE_URL").ok()?;
    let db = doctree_db::connect_and_migrate(&url)
        .await
        .expect("database");
    let (mailer, outbox) = doctree_server::mail::Mailer::memory("http://app.test");
    let app = router(
        tweak(AppState::new(Some(db.clone()), Keys::random(), mailer)),
        None,
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let served = app.clone();
    tokio::spawn(async move { axum::serve(listener, served).await.unwrap() });
    Some(Server {
        app,
        addr,
        db,
        outbox,
    })
}

impl Server {
    async fn call(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Value,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json");
        if let Some(token) = token {
            req = req.header("authorization", format!("Bearer {token}"));
        }
        let res = self
            .app
            .clone()
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// A raw-bytes request; returns the status, content type and body.
    async fn raw(
        &self,
        method: &str,
        path: &str,
        token: &str,
        body: Vec<u8>,
    ) -> (StatusCode, String, Vec<u8>) {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/octet-stream")
            .body(Body::from(body))
            .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let ct = res
            .headers()
            .get("content-type")
            .map(|v| v.to_str().unwrap().to_owned())
            .unwrap_or_default();
        (
            status,
            ct,
            res.into_body().collect().await.unwrap().to_bytes().to_vec(),
        )
    }

    async fn sign_up(&self) -> Value {
        let email = format!("{}@test.doctree", Uuid::new_v4());
        let (status, body) = self
            .call(
                "POST",
                "/api/auth/signup",
                None,
                json!({"email": email, "password": "long enough"}),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body
    }

    /// How many emails have been sent so far; pass it to `token_from_email`.
    fn sent(&self) -> usize {
        self.outbox.lock().unwrap().len()
    }

    /// The token from the first email to `to` with `route` sent after `after` emails.
    async fn token_from_email(&self, after: usize, to: &str, route: &str) -> String {
        for _ in 0..100 {
            let found = self
                .outbox
                .lock()
                .unwrap()
                .iter()
                .skip(after)
                .find(|e| e.to == to && e.body.contains(route))
                .cloned();
            if let Some(email) = found {
                let at = email.body.find(route).unwrap() + route.len();
                return email.body[at..]
                    .chars()
                    .take_while(char::is_ascii_hexdigit)
                    .collect();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("no email to {to} with {route}");
    }

    async fn socket(&self, workspace: &str, token: &str) -> Socket {
        let url = format!("ws://{}/api/workspaces/{workspace}/sync", self.addr);
        let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        send(
            &mut ws,
            Frame::Hello(Hello {
                access_token: token.into(),
            }),
        )
        .await;
        ws
    }
}

async fn send(ws: &mut Socket, body: Frame) {
    ws.send(Message::Binary(
        Envelope { body: Some(body) }.encode_to_vec().into(),
    ))
    .await
    .unwrap();
}

/// The next protocol frame (skipping pings), or the close code.
async fn next(ws: &mut Socket) -> Result<Frame, u16> {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("timed out")
            .expect("socket ended");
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
    send(
        ws,
        Frame::SyncRequest(SyncRequest {
            oid: oid.as_bytes().to_vec(),
            kind: kind as i32,
            state_vector: sv,
        }),
    )
    .await;
    let Ok(Frame::Update(update)) = next(ws).await else {
        panic!("expected update")
    };
    let Ok(Frame::SyncRequest(_)) = next(ws).await else {
        panic!("expected the server's sync request")
    };
    update.update
}

/// Compaction and indexing work on every doc in the database, so tests running
/// them at the same time would skip each other's docs (locked) and index stale
/// text. One at a time.
static BACKGROUND: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Compact every doc with pending updates.
async fn compact(server: &Server) {
    let _one_at_a_time = BACKGROUND.lock().await;
    doctree_server::compactor::run_once(&server.db, 1, 0.0)
        .await
        .unwrap();
}

/// Compact, then index every page whose text is stale.
async fn compact_and_index(server: &Server) {
    let _one_at_a_time = BACKGROUND.lock().await;
    // A run takes at most 100 docs; other tests may have written many more.
    while doctree_server::compactor::run_once(&server.db, 1, 0.0)
        .await
        .unwrap()
        > 0
    {}
    while doctree_server::search::index_pass(&server.db)
        .await
        .unwrap()
        > 0
    {}
}

fn apply(doc: &yrs::Doc, update: &[u8]) {
    doc.transact_mut()
        .apply_update(yrs::Update::decode_v1(update).unwrap())
        .unwrap();
}

#[tokio::test]
async fn sign_up_sync_and_collaborate() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };

    // Sign up: the server creates a workspace with two spaces in its folder doc.
    let session = server.sign_up().await;
    let token = session["access_token"].as_str().unwrap().to_owned();
    let workspace = session["new_workspace"].as_str().unwrap().to_owned();
    let ws_id = Uuid::parse_str(&workspace).unwrap();
    let (status, me) = server
        .call("GET", "/api/me", Some(&token), Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["workspaces"][0]["id"], workspace);
    assert_eq!(me["workspaces"][0]["role"], "owner");

    let mut a = server.socket(&workspace, &token).await;
    ready(&mut a).await;
    let folder = yrs::Doc::new();
    apply(
        &folder,
        &attach(&mut a, ws_id, CollabKind::Folder, &folder).await,
    );
    let pages = folder.get_or_insert_map("pages");
    assert_eq!(
        pages.len(&folder.transact()),
        1,
        "General (private pages have their own folder)"
    );

    // Only the workspace's own id may be a folder doc.
    send(
        &mut a,
        Frame::SyncRequest(SyncRequest {
            oid: Uuid::new_v4().as_bytes().to_vec(),
            kind: CollabKind::Folder as i32,
            state_vector: vec![0],
        }),
    )
    .await;
    let Ok(Frame::Notice(n)) = next(&mut a).await else {
        panic!()
    };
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
    send(
        &mut a,
        Frame::Update(Update {
            oid: page.as_bytes().to_vec(),
            kind: CollabKind::Document as i32,
            seq: 0,
            update,
        }),
    )
    .await;
    let Ok(Frame::Ack(ack)) = next(&mut a).await else {
        panic!("expected ack")
    };
    assert!(ack.seq > 0);
    let Ok(Frame::Update(relayed)) = next(&mut b).await else {
        panic!("expected relayed update")
    };
    assert_eq!(relayed.seq, ack.seq);
    apply(&doc_b, &relayed.update);
    let text_b = doc_b.get_or_insert_text("t");
    assert_eq!(text_b.get_string(&doc_b.transact()), "hello");

    // After compaction a fresh device still gets everything.
    compact(&server).await;
    assert!(
        doctree_db::pending_updates(&server.db, page)
            .await
            .unwrap()
            .is_empty()
    );
    let mut c = server.socket(&workspace, &token).await;
    ready(&mut c).await;
    let doc_c = yrs::Doc::new();
    apply(
        &doc_c,
        &attach(&mut c, page, CollabKind::Document, &doc_c).await,
    );
    let text_c = doc_c.get_or_insert_text("t");
    assert_eq!(text_c.get_string(&doc_c.transact()), "hello");
    // ...and a device that already has it gets nothing new.
    let again = attach(&mut c, page, CollabKind::Document, &doc_c).await;
    let empty = yrs::Doc::new()
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    assert_eq!(again, empty);

    // Someone else cannot open this workspace, and a page id cannot be reused across workspaces.
    let other = server.sign_up().await;
    let other_token = other["access_token"].as_str().unwrap();
    let mut x = server.socket(&workspace, other_token).await;
    assert_eq!(next(&mut x).await.unwrap_err(), 4403);
    let mut y = server
        .socket(other["new_workspace"].as_str().unwrap(), other_token)
        .await;
    ready(&mut y).await;
    send(
        &mut y,
        Frame::SyncRequest(SyncRequest {
            oid: page.as_bytes().to_vec(),
            kind: CollabKind::Document as i32,
            state_vector: vec![0],
        }),
    )
    .await;
    let Ok(Frame::Notice(n)) = next(&mut y).await else {
        panic!()
    };
    assert_eq!(n.code, "forbidden");
    closed_frame(&mut y).await;

    // A bad token is refused.
    let mut z = server.socket(&workspace, "nope").await;
    assert_eq!(next(&mut z).await.unwrap_err(), 4401);
}

#[tokio::test]
async fn accounts_and_refresh_tokens() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let session = server.sign_up().await;
    let email = session["user"]["email"].as_str().unwrap().to_owned();

    let (status, body) = server
        .call(
            "POST",
            "/api/auth/signup",
            None,
            json!({"email": email.to_uppercase(), "password": "long enough"}),
        )
        .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::CONFLICT, Some("email_taken"))
    );
    let (status, _) = server
        .call(
            "POST",
            "/api/auth/login",
            None,
            json!({"email": email, "password": "wrong one"}),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, login) = server
        .call(
            "POST",
            "/api/auth/login",
            None,
            json!({"email": email, "password": "long enough"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    // Refreshing rotates the token. The old one still works briefly, for a
    // client that lost the response; signing out ends a token at once.
    let refresh = login["refresh_token"].clone();
    let (status, renewed) = server
        .call(
            "POST",
            "/api/auth/refresh",
            None,
            json!({"refresh_token": refresh}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(renewed["refresh_token"], refresh);
    let (status, _) = server
        .call(
            "POST",
            "/api/auth/refresh",
            None,
            json!({"refresh_token": refresh}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "retry within the grace period");
    let (status, _) = server
        .call(
            "POST",
            "/api/auth/logout",
            None,
            json!({"refresh_token": refresh}),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = server
        .call(
            "POST",
            "/api/auth/refresh",
            None,
            json!({"refresh_token": refresh}),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // Long-used tokens are dead too.
    let renewed_token = renewed["refresh_token"].as_str().unwrap();
    sqlx_age_token(&server, renewed_token).await;
    let (status, _) = server
        .call(
            "POST",
            "/api/auth/refresh",
            None,
            json!({"refresh_token": renewed_token}),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Renaming, and changing the password (which ends every other session).
    let token = login["access_token"].as_str().unwrap();
    let (status, user) = server
        .call(
            "PATCH",
            "/api/me",
            Some(token),
            json!({"name": "  Ann Lee  "}),
        )
        .await;
    assert_eq!(
        (status, user["name"].as_str()),
        (StatusCode::OK, Some("Ann Lee"))
    );
    let (status, _) = server
        .call(
            "POST",
            "/api/me/password",
            Some(token),
            json!({"current_password": "nope nope", "new_password": "brand new pass"}),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, changed) = server
        .call(
            "POST",
            "/api/me/password",
            Some(token),
            json!({"current_password": "long enough", "new_password": "brand new pass"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = server
        .call(
            "POST",
            "/api/auth/refresh",
            None,
            json!({"refresh_token": session["refresh_token"]}),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "other sessions end");
    let (status, _) = server
        .call(
            "POST",
            "/api/auth/refresh",
            None,
            json!({"refresh_token": changed["refresh_token"]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "this one carries on");
    let (status, _) = server
        .call(
            "POST",
            "/api/auth/login",
            None,
            json!({"email": email, "password": "brand new pass"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    // Wrong passwords are limited per address.
    let mut limited = false;
    for _ in 0..12 {
        let (status, _) = server
            .call(
                "POST",
                "/api/auth/login",
                None,
                json!({"email": email, "password": "nope nope"}),
            )
            .await;
        limited |= status == StatusCode::TOO_MANY_REQUESTS;
    }
    assert!(limited);
}

/// Mark a refresh token as used a minute ago.
async fn sqlx_age_token(server: &Server, token: &str) {
    use sha2::Digest;
    let hash: String = sha2::Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    doctree_db::sqlx::query(
        "UPDATE refresh_token SET revoked_at = now() - interval '1 minute' WHERE token_hash = $1",
    )
    .bind(hash)
    .execute(&server.db)
    .await
    .unwrap();
}

fn new_email(prefix: &str) -> String {
    format!("{prefix}-{}@test.doctree", Uuid::new_v4())
}

#[tokio::test]
async fn magic_links_sign_in_and_create_accounts() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let email = new_email("magic");
    let mark = server.sent();
    let (status, _) = server
        .call("POST", "/api/auth/magic", None, json!({"email": email}))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let token = server.token_from_email(mark, &email, "/#/auth/link/").await;
    assert_eq!(token.len(), 64);

    // Following the link creates the account and its workspace...
    let (status, session) = server
        .call("POST", "/api/auth/link", None, json!({"token": token}))
        .await;
    assert_eq!(status, StatusCode::OK, "{session}");
    assert_eq!(session["user"]["email"], email.as_str());
    assert!(session["new_workspace"].is_string());
    // ...and works once.
    let (status, body) = server
        .call("POST", "/api/auth/link", None, json!({"token": token}))
        .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::GONE, Some("link_expired"))
    );
    // A second link signs in to the same account.
    let mark = server.sent();
    server
        .call(
            "POST",
            "/api/auth/magic",
            None,
            json!({"email": email.to_uppercase()}),
        )
        .await;
    let again = server.token_from_email(mark, &email, "/#/auth/link/").await;
    assert_ne!(again, token);
    let (_, second) = server
        .call("POST", "/api/auth/link", None, json!({"token": again}))
        .await;
    assert_eq!(second["user"]["id"], session["user"]["id"]);
    assert!(second["new_workspace"].is_null());

    // At most five emails an hour to one address.
    let mut statuses = vec![];
    for _ in 0..5 {
        statuses.push(
            server
                .call("POST", "/api/auth/magic", None, json!({"email": email}))
                .await
                .0,
        );
    }
    assert!(statuses.contains(&StatusCode::TOO_MANY_REQUESTS));
}

#[tokio::test]
async fn an_email_link_evicts_a_squatter_but_a_confirmation_does_not() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };

    // Someone registers an address that is not theirs.
    let victim = new_email("victim");
    let (status, squat) = server
        .call(
            "POST",
            "/api/auth/signup",
            None,
            json!({"email": victim, "password": "squatter pass"}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    // The real owner signs in by email: the squatter's password and session die.
    let mark = server.sent();
    server
        .call("POST", "/api/auth/magic", None, json!({"email": victim}))
        .await;
    let token = server
        .token_from_email(mark, &victim, "/#/auth/link/")
        .await;
    let (status, _) = server
        .call("POST", "/api/auth/link", None, json!({"token": token}))
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = server
        .call(
            "POST",
            "/api/auth/login",
            None,
            json!({"email": victim, "password": "squatter pass"}),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = server
        .call(
            "POST",
            "/api/auth/refresh",
            None,
            json!({"refresh_token": squat["refresh_token"]}),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // An honest sign-up confirms its address with the link it was sent, keeping its password.
    let honest = new_email("honest");
    let mark = server.sent();
    server
        .call(
            "POST",
            "/api/auth/signup",
            None,
            json!({"email": honest, "password": "my own pass"}),
        )
        .await;
    let confirm = server
        .token_from_email(mark, &honest, "/#/auth/link/")
        .await;
    let (status, _) = server
        .call("POST", "/api/auth/link", None, json!({"token": confirm}))
        .await;
    assert_eq!(status, StatusCode::OK);
    // Verified once, later magic links change nothing.
    let mark = server.sent();
    server
        .call("POST", "/api/auth/magic", None, json!({"email": honest}))
        .await;
    let magic = server
        .token_from_email(mark, &honest, "/#/auth/link/")
        .await;
    server
        .call("POST", "/api/auth/link", None, json!({"token": magic}))
        .await;
    let (status, _) = server
        .call(
            "POST",
            "/api/auth/login",
            None,
            json!({"email": honest, "password": "my own pass"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn invitations_and_deleting_docs() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let owner_token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let invites = format!("/api/workspaces/{workspace}/invites");

    // Invite someone with no account yet.
    let guest = new_email("invitee");
    let mark = server.sent();
    let (status, _) = server
        .call("POST", &invites, Some(owner_token), json!({"email": guest}))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, pending) = server
        .call("GET", &invites, Some(owner_token), Value::Null)
        .await;
    assert_eq!(pending[0]["email"], guest.as_str());
    let token = server.token_from_email(mark, &guest, "/#/invite/").await;

    // The link creates their account, signs them in and opens the workspace.
    let (status, joined) = server
        .call("POST", "/api/invites/accept", None, json!({"token": token}))
        .await;
    assert_eq!(status, StatusCode::OK, "{joined}");
    assert_eq!(joined["open_workspace"], workspace);
    let member_token = joined["access_token"].as_str().unwrap();
    let (_, me) = server
        .call("GET", "/api/me", Some(member_token), Value::Null)
        .await;
    let roles: Vec<(&str, &str)> = me["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| (w["id"].as_str().unwrap(), w["role"].as_str().unwrap()))
        .collect();
    assert!(roles.contains(&(workspace, "member")));
    let (_, pending) = server
        .call("GET", &invites, Some(owner_token), Value::Null)
        .await;
    assert_eq!(pending.as_array().unwrap().len(), 0);
    // Used invitations do not work twice; members cannot invite; members are not re-invited.
    let (status, _) = server
        .call("POST", "/api/invites/accept", None, json!({"token": token}))
        .await;
    assert_eq!(status, StatusCode::GONE);
    let (status, _) = server
        .call(
            "POST",
            &invites,
            Some(member_token),
            json!({"email": new_email("x")}),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = server
        .call("POST", &invites, Some(owner_token), json!({"email": guest}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // A revoked invitation stops working.
    let other = new_email("revoked");
    let mark = server.sent();
    server
        .call("POST", &invites, Some(owner_token), json!({"email": other}))
        .await;
    let revoked = server.token_from_email(mark, &other, "/#/invite/").await;
    let (status, _) = server
        .call(
            "DELETE",
            &format!("{invites}?email={other}"),
            Some(owner_token),
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = server
        .call(
            "POST",
            "/api/invites/accept",
            None,
            json!({"token": revoked}),
        )
        .await;
    assert_eq!(status, StatusCode::GONE);

    // Deleting a page for good wipes it on the server, and a device with a
    // copy cannot bring it back.
    let ws_id = Uuid::parse_str(workspace).unwrap();
    let page = Uuid::new_v4();
    let mut a = server.socket(workspace, member_token).await;
    ready(&mut a).await;
    let doc = yrs::Doc::new();
    attach(&mut a, page, CollabKind::Document, &doc).await;
    let text = doc.get_or_insert_text("t");
    let update = {
        let mut txn = doc.transact_mut();
        text.insert(&mut txn, 0, "secret");
        txn.encode_update_v1()
    };
    send(
        &mut a,
        Frame::Update(Update {
            oid: page.as_bytes().to_vec(),
            kind: CollabKind::Document as i32,
            seq: 0,
            update,
        }),
    )
    .await;
    let Ok(Frame::Ack(_)) = next(&mut a).await else {
        panic!("expected ack")
    };
    let path = format!("/api/workspaces/{workspace}/docs/delete");
    let (status, _) = server
        .call(
            "POST",
            &path,
            Some(member_token),
            json!({"oids": [page, ws_id]}),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let head = doctree_db::collab_head(&server.db, page).await.unwrap();
    assert!(head.is_none(), "the page is gone");
    assert!(
        doctree_db::collab_head(&server.db, ws_id)
            .await
            .unwrap()
            .is_some(),
        "the folder doc is never deleted"
    );
    send(
        &mut a,
        Frame::SyncRequest(SyncRequest {
            oid: page.as_bytes().to_vec(),
            kind: CollabKind::Document as i32,
            state_vector: vec![0],
        }),
    )
    .await;
    let Ok(Frame::Notice(n)) = next(&mut a).await else {
        panic!()
    };
    assert_eq!(n.code, "gone");
}

#[tokio::test]
async fn members_upload_and_read_images() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let files = format!("/api/workspaces/{workspace}/files");

    let png = b"\x89PNG\r\n\x1a\n-pretend-pixels".to_vec();
    let (status, _, body) = server.raw("POST", &files, token, png.clone()).await;
    assert_eq!(status, StatusCode::CREATED);
    let up: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(up["content_type"], "image/png");
    let url = format!("{files}/{}", up["id"].as_str().unwrap());
    let (status, ct, bytes) = server.raw("GET", &url, token, vec![]).await;
    assert_eq!(
        (status, ct.as_str(), bytes),
        (StatusCode::OK, "image/png", png)
    );

    // Scripts dressed up as images are refused.
    let (status, _, _) = server
        .raw("POST", &files, token, b"<svg onload=alert(1)>".to_vec())
        .await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    // Outsiders can neither read nor upload; a file is not reachable through another workspace.
    let outsider = server.sign_up().await;
    let other_token = outsider["access_token"].as_str().unwrap();
    let (status, _, _) = server.raw("GET", &url, other_token, vec![]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = server
        .raw("POST", &files, other_token, b"\xff\xd8\xff".to_vec())
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let elsewhere = format!(
        "/api/workspaces/{}/files/{}",
        outsider["new_workspace"].as_str().unwrap(),
        up["id"].as_str().unwrap()
    );
    let (status, _, _) = server.raw("GET", &elsewhere, other_token, vec![]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn files_of_any_kind_keep_their_names_and_download() {
    let Some(server) = start_tweaked(|mut s| {
        s.max_upload_bytes = 1024 * 1024;
        s
    })
    .await
    else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let files = format!("/api/workspaces/{workspace}/files");

    // With a name, anything goes; the name loses any path.
    let pdf = b"%PDF-1.7 pretend pages".to_vec();
    let (status, _, body) = server
        .raw(
            "POST",
            &format!("{files}?name=..%2FQ1%20plan.pdf"),
            token,
            pdf.clone(),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let up: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(up["name"], "Q1 plan.pdf");
    assert_eq!(up["content_type"], "application/pdf");
    assert_eq!(up["size"], pdf.len());
    // It comes back as a download, never shown in place.
    let req = Request::builder()
        .uri(format!("{files}/{}", up["id"].as_str().unwrap()))
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let res = server.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let h = res.headers();
    assert_eq!(h["content-type"], "application/octet-stream");
    assert_eq!(
        h["content-disposition"],
        "attachment; filename=\"Q1 plan.pdf\"; filename*=UTF-8''Q1%20plan.pdf"
    );
    assert_eq!(
        res.into_body().collect().await.unwrap().to_bytes().to_vec(),
        pdf
    );

    // A script with a name is just a file to download.
    let (status, _, body) = server
        .raw(
            "POST",
            &format!("{files}?name=x.svg"),
            token,
            b"<svg onload=alert(1)>".to_vec(),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let up: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(up["content_type"], "application/octet-stream");

    // An id the app chose: sending it again (a retry) gets the same file back.
    let mine = Uuid::new_v4();
    let at = format!("{files}?name=notes.txt&id={mine}");
    let (status, _, body) = server.raw("POST", &at, token, b"first".to_vec()).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["id"],
        mine.to_string()
    );
    let (status, _, body) = server.raw("POST", &at, token, b"first".to_vec()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["size"], 5);
    // Another workspace cannot take it.
    let other = server.sign_up().await;
    let (status, _, _) = server
        .raw(
            "POST",
            &format!(
                "/api/workspaces/{}/files?name=x&id={mine}",
                other["new_workspace"].as_str().unwrap()
            ),
            other["access_token"].as_str().unwrap(),
            b"second".to_vec(),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Past the limit, the upload stops and nothing is kept.
    let big = vec![7u8; 1024 * 1024 + 1];
    let (status, _, body) = server
        .raw("POST", &format!("{files}?name=big.bin"), token, big)
        .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    let err: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(err["message"], "Files can be at most 1 MB.");
}

#[tokio::test]
async fn unused_files_go_after_their_grace() {
    let store = doctree_server::files::memory_store();
    let kept = store.clone();
    let Some(server) = start_tweaked(move |s| s.with_files(kept)).await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let token = owner["access_token"].as_str().unwrap();
    let workspace: Uuid = owner["new_workspace"].as_str().unwrap().parse().unwrap();
    let files = format!("/api/workspaces/{workspace}/files");
    let mut ids = Vec::new();
    for name in ["used.txt", "unused.txt", "new.txt"] {
        let (status, _, body) = server
            .raw(
                "POST",
                &format!("{files}?name={name}"),
                token,
                b"bytes".to_vec(),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED);
        let up: Value = serde_json::from_slice(&body).unwrap();
        ids.push(up["id"].as_str().unwrap().parse::<Uuid>().unwrap());
    }
    let (used, unused, new) = (ids[0], ids[1], ids[2]);
    // A page that shows the first file; the first two are old, the third new.
    doctree_db::sqlx::query(
        "INSERT INTO collab (oid, workspace_id, kind, state, state_vector) VALUES ($1, $2, 'document', $3, '')",
    )
    .bind(Uuid::new_v4())
    .bind(workspace)
    .bind(format!("..doctree-file:{workspace}/{used}..").into_bytes())
    .execute(&server.db)
    .await
    .unwrap();
    doctree_db::sqlx::query(
        "UPDATE file_object SET created_at = now() - interval '40 days' WHERE id = ANY($1)",
    )
    .bind(vec![used, unused])
    .execute(&server.db)
    .await
    .unwrap();

    let grace = std::time::Duration::from_secs(30 * 24 * 3600);
    // Other workspaces' old files may go in the same pass: count only ours.
    doctree_server::files::sweep(&server.db, store.as_ref(), grace)
        .await
        .unwrap();
    for (id, alive) in [(used, true), (unused, false), (new, true)] {
        let (status, _, _) = server
            .raw("GET", &format!("{files}/{id}"), token, vec![])
            .await;
        assert_eq!(status == StatusCode::OK, alive, "{id}");
        let stored = store
            .head(&object_store::path::Path::from(format!("{workspace}/{id}")))
            .await
            .is_ok();
        assert_eq!(stored, alive, "{id} in the store");
    }
}

#[tokio::test]
async fn cursors_vanish_when_their_connection_closes() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let session = server.sign_up().await;
    let token = session["access_token"].as_str().unwrap();
    let workspace = session["new_workspace"].as_str().unwrap();
    let page = Uuid::new_v4();
    let (mut a, mut b) = (
        server.socket(workspace, token).await,
        server.socket(workspace, token).await,
    );
    ready(&mut a).await;
    ready(&mut b).await;
    attach(&mut a, page, CollabKind::Document, &yrs::Doc::new()).await;
    attach(&mut b, page, CollabKind::Document, &yrs::Doc::new()).await;

    // Connection A shows two cursors (two tabs behind one leader), clocks 3 and 1.
    let mut state = vec![2];
    for (client, clock, json) in [
        (9u8, 3u8, &br#"{"user":"ann"}"#[..]),
        (12, 1, &br#"{"user":"ann2"}"#[..]),
    ] {
        state.extend([client, clock, json.len() as u8]);
        state.extend_from_slice(json);
    }
    send(
        &mut a,
        Frame::Awareness(Awareness {
            oid: page.as_bytes().to_vec(),
            state: state.clone(),
        }),
    )
    .await;
    let Ok(Frame::Awareness(seen)) = next(&mut b).await else {
        panic!("expected awareness")
    };
    assert_eq!(seen.state, state);

    // A goes away without a word: B is told both cursors left.
    drop(a);
    let Ok(Frame::Awareness(gone)) = next(&mut b).await else {
        panic!("expected the removal")
    };
    let mut entries = doctree_collab::awareness_entries(&gone.state).unwrap();
    entries.sort_by_key(|e| e.client);
    assert_eq!(
        entries,
        vec![
            doctree_collab::AwarenessEntry {
                client: 9,
                clock: 4,
                removed: true
            },
            doctree_collab::AwarenessEntry {
                client: 12,
                clock: 2,
                removed: true
            },
        ]
    );
}

/// The next frame that is not an informational notice.
/// What follows a refusal: the doc is closed to us.
async fn closed_frame(ws: &mut Socket) {
    match next(ws).await {
        Ok(Frame::AccessChanged(c)) if !c.can_read && !c.can_write => {}
        other => panic!("expected the doc closed, got {other:?}"),
    }
}

async fn next_real(ws: &mut Socket) -> Frame {
    loop {
        match next(ws).await {
            Ok(Frame::Notice(n)) if n.code == "tree_changed" || n.code == "ready" => continue,
            Ok(frame) => return frame,
            Err(code) => panic!("closed with {code}"),
        }
    }
}

#[tokio::test]
async fn guests_see_and_edit_only_what_is_shared_with_them() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let owner_token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let ws_id = Uuid::parse_str(workspace).unwrap();

    // The owner adds pages: root ─ shared ─ child, and root ─ secret.
    let (shared, child, secret) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let mut a = server.socket(workspace, owner_token).await;
    ready(&mut a).await;
    let folder = yrs::Doc::new();
    let initial = attach(&mut a, ws_id, CollabKind::Folder, &folder).await;
    apply(&folder, &initial);
    let update = {
        use yrs::{Array, ArrayPrelim, MapPrelim, WriteTxn};
        let mut txn = folder.transact_mut();
        let pages = txn.get_or_insert_map("pages");
        for (id, name) in [(shared, "Plans"), (child, "Details"), (secret, "Salaries")] {
            pages.insert(
                &mut txn,
                id.to_string(),
                MapPrelim::from([
                    ("name", yrs::Any::from(name)),
                    ("kind", yrs::Any::from("document")),
                ]),
            );
        }
        let children = txn.get_or_insert_map("children");
        let yrs::Out::YArray(top) = children.get(&txn, workspace).unwrap() else {
            panic!("root list")
        };
        top.push_back(&mut txn, shared.to_string());
        top.push_back(&mut txn, secret.to_string());
        children.insert(
            &mut txn,
            shared.to_string(),
            ArrayPrelim::from([child.to_string()]),
        );
        txn.encode_update_v1()
    };
    send(
        &mut a,
        Frame::Update(Update {
            oid: ws_id.as_bytes().to_vec(),
            kind: CollabKind::Folder as i32,
            seq: 0,
            update,
        }),
    )
    .await;
    let Ok(Frame::Ack(_)) = next(&mut a).await else {
        panic!("expected ack")
    };

    // Members cannot be invited to a single page; anyone else can.
    let invites = format!("/api/workspaces/{workspace}/pages/{shared}/invites");
    let (status, _) = server
        .call(
            "POST",
            &invites,
            Some(owner_token),
            json!({"email": owner["user"]["email"]}),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = server
        .call(
            "POST",
            &format!(
                "/api/workspaces/{workspace}/pages/{}/invites",
                Uuid::new_v4()
            ),
            Some(owner_token),
            json!({"email": "x@test.doctree"}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "no such page");
    let guest_email = new_email("guest");
    let mark = server.sent();
    let (status, _) = server
        .call(
            "POST",
            &invites,
            Some(owner_token),
            json!({"email": guest_email, "can_write": false}),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let token = server
        .token_from_email(mark, &guest_email, "/#/invite/")
        .await;
    let (status, joined) = server
        .call("POST", "/api/invites/accept", None, json!({"token": token}))
        .await;
    assert_eq!(status, StatusCode::OK, "{joined}");
    assert_eq!(joined["open_workspace"], workspace);
    assert_eq!(joined["open_page"], shared.to_string());
    let guest_token = joined["access_token"].as_str().unwrap();
    let guest_id = joined["user"]["id"].as_str().unwrap();

    // REST: the guest sees the shared tree only, and nothing member-only.
    let (status, tree) = server
        .call(
            "GET",
            &format!("/api/workspaces/{workspace}/shared"),
            Some(guest_token),
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tree.as_array().unwrap().len(), 1);
    assert_eq!(tree[0]["name"], "Plans");
    assert_eq!(tree[0]["can_write"], false);
    assert_eq!(tree[0]["children"][0]["id"], child.to_string());
    assert!(!tree.to_string().contains("Salaries"));
    for path in [
        format!("/api/workspaces/{workspace}/members"),
        format!("/api/workspaces/{workspace}/invites"),
    ] {
        let (status, _) = server
            .call("GET", &path, Some(guest_token), Value::Null)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }
    let (status, _) = server
        .call(
            "POST",
            &format!("/api/workspaces/{workspace}/docs/delete"),
            Some(guest_token),
            json!({"oids": [child]}),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = server
        .raw(
            "POST",
            &format!("/api/workspaces/{workspace}/files"),
            guest_token,
            b"\xff\xd8\xff".to_vec(),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "view-only guests cannot upload"
    );
    let (_, access) = server
        .call(
            "GET",
            &format!("/api/workspaces/{workspace}/pages/{shared}/access"),
            Some(owner_token),
            Value::Null,
        )
        .await;
    assert_eq!(access["guests"][0]["email"], guest_email.as_str());

    // Sync: no folder, no unshared pages; the shared subtree opens read-only.
    let mut g = server.socket(workspace, guest_token).await;
    ready(&mut g).await;
    for (oid, kind) in [(ws_id, CollabKind::Folder), (secret, CollabKind::Document)] {
        send(
            &mut g,
            Frame::SyncRequest(SyncRequest {
                oid: oid.as_bytes().to_vec(),
                kind: kind as i32,
                state_vector: vec![0],
            }),
        )
        .await;
        let Frame::Notice(n) = next_real(&mut g).await else {
            panic!("expected a refusal")
        };
        assert_eq!(n.code, "forbidden");
        closed_frame(&mut g).await;
    }
    let doc = yrs::Doc::new();
    attach(&mut g, child, CollabKind::Document, &doc).await;
    let edit = {
        let text = doc.get_or_insert_text("t");
        let mut txn = doc.transact_mut();
        text.insert(&mut txn, 0, "guest was here");
        txn.encode_update_v1()
    };
    send(
        &mut g,
        Frame::Update(Update {
            oid: child.as_bytes().to_vec(),
            kind: CollabKind::Document as i32,
            seq: 0,
            update: edit.clone(),
        }),
    )
    .await;
    let Frame::Notice(n) = next_real(&mut g).await else {
        panic!("expected a refusal")
    };
    assert_eq!(n.code, "read_only");

    // Sharing again for editing upgrades the grant; the open socket notices.
    let mark = server.sent();
    server
        .call(
            "POST",
            &invites,
            Some(owner_token),
            json!({"email": guest_email, "can_write": true}),
        )
        .await;
    let token = server
        .token_from_email(mark, &guest_email, "/#/invite/")
        .await;
    let (status, _) = server
        .call("POST", "/api/invites/accept", None, json!({"token": token}))
        .await;
    assert_eq!(status, StatusCode::OK);
    let Frame::AccessChanged(AccessChanged {
        can_read: true,
        can_write: true,
        ..
    }) = next_real(&mut g).await
    else {
        panic!("expected write access")
    };
    send(
        &mut g,
        Frame::Update(Update {
            oid: child.as_bytes().to_vec(),
            kind: CollabKind::Document as i32,
            seq: 0,
            update: edit,
        }),
    )
    .await;
    let Frame::Ack(_) = next_real(&mut g).await else {
        panic!("expected ack")
    };

    // Revoking closes the page for the guest at once.
    let path = format!("/api/workspaces/{workspace}/pages/{shared}/access?user={guest_id}");
    let (status, _) = server
        .call("DELETE", &path, Some(owner_token), Value::Null)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let Frame::AccessChanged(AccessChanged {
        can_read: false,
        oid,
        ..
    }) = next_real(&mut g).await
    else {
        panic!("expected the page to close")
    };
    assert_eq!(oid, child.as_bytes().to_vec());
    let (_, tree) = server
        .call(
            "GET",
            &format!("/api/workspaces/{workspace}/shared"),
            Some(guest_token),
            Value::Null,
        )
        .await;
    assert_eq!(tree, json!([]));

    // Inviting the guest to the whole workspace makes them a member.
    let mark = server.sent();
    let (status, _) = server
        .call(
            "POST",
            &format!("/api/workspaces/{workspace}/invites"),
            Some(owner_token),
            json!({"email": guest_email}),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let token = server
        .token_from_email(mark, &guest_email, "/#/invite/")
        .await;
    server
        .call("POST", "/api/invites/accept", None, json!({"token": token}))
        .await;
    let (status, _) = server
        .call(
            "GET",
            &format!("/api/workspaces/{workspace}/members"),
            Some(guest_token),
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn guests_open_the_rows_of_a_shared_database() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let owner_token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let ws_id = Uuid::parse_str(workspace).unwrap();
    let (tasks, other) = (Uuid::new_v4(), Uuid::new_v4());
    let (row, other_row) = (Uuid::new_v4(), Uuid::new_v4());

    // Two database pages in the folder; each database doc lists one row.
    let mut a = server.socket(workspace, owner_token).await;
    ready(&mut a).await;
    let folder = yrs::Doc::new();
    apply(
        &folder,
        &attach(&mut a, ws_id, CollabKind::Folder, &folder).await,
    );
    let update = {
        use yrs::{Array, MapPrelim, WriteTxn};
        let mut txn = folder.transact_mut();
        let pages = txn.get_or_insert_map("pages");
        for (id, name) in [(tasks, "Tasks"), (other, "Payroll")] {
            pages.insert(
                &mut txn,
                id.to_string(),
                MapPrelim::from([
                    ("name", yrs::Any::from(name)),
                    ("kind", yrs::Any::from("database")),
                ]),
            );
        }
        let children = txn.get_or_insert_map("children");
        let yrs::Out::YArray(top) = children.get(&txn, workspace).unwrap() else {
            panic!("root list")
        };
        top.push_back(&mut txn, tasks.to_string());
        top.push_back(&mut txn, other.to_string());
        txn.encode_update_v1()
    };
    send(
        &mut a,
        Frame::Update(Update {
            oid: ws_id.as_bytes().to_vec(),
            kind: CollabKind::Folder as i32,
            seq: 0,
            update,
        }),
    )
    .await;
    let Ok(Frame::Ack(_)) = next(&mut a).await else {
        panic!("expected ack")
    };
    for (db_id, row_id) in [(tasks, row), (other, other_row)] {
        let doc = yrs::Doc::new();
        attach(&mut a, db_id, CollabKind::Database, &doc).await;
        let update = {
            use yrs::{MapPrelim, WriteTxn};
            let mut txn = doc.transact_mut();
            txn.get_or_insert_map("rows").insert(
                &mut txn,
                row_id.to_string(),
                MapPrelim::from([("createdBy", yrs::Any::from("owner"))]),
            );
            txn.encode_update_v1()
        };
        send(
            &mut a,
            Frame::Update(Update {
                oid: db_id.as_bytes().to_vec(),
                kind: CollabKind::Database as i32,
                seq: 0,
                update,
            }),
        )
        .await;
        let Ok(Frame::Ack(_)) = next(&mut a).await else {
            panic!("expected ack")
        };
    }

    // Share Tasks with a guest, for editing.
    let guest_email = new_email("dbguest");
    let mark = server.sent();
    let invites = format!("/api/workspaces/{workspace}/pages/{tasks}/invites");
    server
        .call(
            "POST",
            &invites,
            Some(owner_token),
            json!({"email": guest_email, "can_write": true}),
        )
        .await;
    let token = server
        .token_from_email(mark, &guest_email, "/#/invite/")
        .await;
    let (_, joined) = server
        .call("POST", "/api/invites/accept", None, json!({"token": token}))
        .await;
    let guest_token = joined["access_token"].as_str().unwrap();

    let mut g = server.socket(workspace, guest_token).await;
    ready(&mut g).await;
    let body = Uuid::new_v5(&row, b"body");
    for (oid, kind) in [
        (tasks, CollabKind::Database),
        (row, CollabKind::Row),
        (body, CollabKind::Document),
    ] {
        send(
            &mut g,
            Frame::SyncRequest(SyncRequest {
                oid: oid.as_bytes().to_vec(),
                kind: kind as i32,
                state_vector: vec![0],
            }),
        )
        .await;
        match next_real(&mut g).await {
            Frame::Update(_) => {}
            other => panic!("{kind:?} {oid}: {other:?}"),
        }
        let Frame::SyncRequest(_) = next_real(&mut g).await else {
            panic!("expected the server's sync request")
        };
    }
    for (oid, kind) in [(other, CollabKind::Database), (other_row, CollabKind::Row)] {
        send(
            &mut g,
            Frame::SyncRequest(SyncRequest {
                oid: oid.as_bytes().to_vec(),
                kind: kind as i32,
                state_vector: vec![0],
            }),
        )
        .await;
        let Frame::Notice(n) = next_real(&mut g).await else {
            panic!("expected a refusal")
        };
        assert_eq!(n.code, "forbidden", "{oid}");
        closed_frame(&mut g).await;
    }
}

#[tokio::test]
async fn private_pages_are_their_owners_only() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let owner_token = owner["access_token"].as_str().unwrap();
    let owner_id = Uuid::parse_str(owner["user"]["id"].as_str().unwrap()).unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let ws_id = Uuid::parse_str(workspace).unwrap();
    let email = new_email("member");
    let mark = server.sent();
    server
        .call(
            "POST",
            &format!("/api/workspaces/{workspace}/invites"),
            Some(owner_token),
            json!({"email": email}),
        )
        .await;
    let token = server.token_from_email(mark, &email, "/#/invite/").await;
    let (_, joined) = server
        .call("POST", "/api/invites/accept", None, json!({"token": token}))
        .await;
    let member_token = joined["access_token"].as_str().unwrap();
    let member_id = Uuid::parse_str(joined["user"]["id"].as_str().unwrap()).unwrap();
    let private_folder = |user: Uuid| Uuid::new_v5(&ws_id, format!("private:{user}").as_bytes());

    // The member cannot squat the owner's private folder before the owner opens it.
    let mut b = server.socket(workspace, member_token).await;
    ready(&mut b).await;
    let refused = |oid: Uuid, kind: CollabKind| {
        Frame::SyncRequest(SyncRequest {
            oid: oid.as_bytes().to_vec(),
            kind: kind as i32,
            state_vector: vec![0],
        })
    };
    send(
        &mut b,
        refused(private_folder(owner_id), CollabKind::Document),
    )
    .await;
    let Frame::Notice(n) = next_real(&mut b).await else {
        panic!("expected a refusal")
    };
    assert_eq!(n.code, "forbidden");
    closed_frame(&mut b).await;

    // The owner opens their private folder, and writes a page that starts private.
    let mut a = server.socket(workspace, owner_token).await;
    ready(&mut a).await;
    attach(
        &mut a,
        private_folder(owner_id),
        CollabKind::Folder,
        &yrs::Doc::new(),
    )
    .await;
    let (secret, shared) = (Uuid::new_v4(), Uuid::new_v4());
    let privacy = format!("/api/workspaces/{workspace}/docs/privacy");
    let (status, body) = server
        .call(
            "POST",
            &privacy,
            Some(owner_token),
            json!({"docs": [{"oid": secret, "kind": "document"}], "private": true}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["changed"], 1);
    attach(&mut a, secret, CollabKind::Document, &yrs::Doc::new()).await;

    // The member can open neither the folder (as anything) nor the page, nor delete the page.
    send(
        &mut b,
        refused(private_folder(owner_id), CollabKind::Folder),
    )
    .await;
    let Frame::Notice(n) = next_real(&mut b).await else {
        panic!("expected a refusal")
    };
    assert_eq!(n.code, "bad_kind");
    for oid in [private_folder(owner_id), secret] {
        send(&mut b, refused(oid, CollabKind::Document)).await;
        let Frame::Notice(n) = next_real(&mut b).await else {
            panic!("expected a refusal")
        };
        assert_eq!(n.code, "forbidden", "{oid}");
        closed_frame(&mut b).await;
    }
    server
        .call(
            "POST",
            &format!("/api/workspaces/{workspace}/docs/delete"),
            Some(member_token),
            json!({"oids": [secret]}),
        )
        .await;
    attach(&mut a, secret, CollabKind::Document, &yrs::Doc::new()).await; // still there
    // Nor can they take it over.
    let (_, body) = server
        .call(
            "POST",
            &privacy,
            Some(member_token),
            json!({"docs": [{"oid": secret, "kind": "document"}], "private": false}),
        )
        .await;
    assert_eq!(body["changed"], 0);
    // But the member has a private folder of their own.
    attach(
        &mut b,
        private_folder(member_id),
        CollabKind::Folder,
        &yrs::Doc::new(),
    )
    .await;

    // A shared page the member has open closes for them when the owner makes it private…
    attach(&mut a, shared, CollabKind::Document, &yrs::Doc::new()).await;
    attach(&mut b, shared, CollabKind::Document, &yrs::Doc::new()).await;
    server
        .call(
            "POST",
            &privacy,
            Some(owner_token),
            json!({"docs": [{"oid": shared, "kind": "document"}], "private": true}),
        )
        .await;
    let Frame::AccessChanged(c) = next_real(&mut b).await else {
        panic!("expected the page to close")
    };
    assert_eq!(
        (c.oid.as_slice(), c.can_read),
        (shared.as_bytes().as_slice(), false)
    );
    // …and opens again when it is shared back.
    server
        .call(
            "POST",
            &privacy,
            Some(owner_token),
            json!({"docs": [{"oid": shared, "kind": "document"}], "private": false}),
        )
        .await;
    attach(&mut b, shared, CollabKind::Document, &yrs::Doc::new()).await;
}

/// Write a paragraph into a page over the socket and wait for the ack.
async fn write_paragraph(ws: &mut Socket, page: Uuid, doc: &yrs::Doc, words: &str) {
    use yrs::{XmlElementPrelim, XmlFragment as _, XmlTextPrelim};
    let content = doc.get_or_insert_xml_fragment("content");
    let update = {
        let mut txn = doc.transact_mut();
        let p = content.push_back(&mut txn, XmlElementPrelim::empty("paragraph"));
        p.push_back(&mut txn, XmlTextPrelim::new(words));
        txn.encode_update_v1()
    };
    send(
        ws,
        Frame::Update(Update {
            oid: page.as_bytes().to_vec(),
            kind: CollabKind::Document as i32,
            seq: 0,
            update,
        }),
    )
    .await;
    let Frame::Ack(_) = next_real(ws).await else {
        panic!("expected ack")
    };
}

#[tokio::test]
async fn full_text_search_finds_pages_but_not_others_private_ones() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let owner_token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let email = new_email("searcher");
    let mark = server.sent();
    server
        .call(
            "POST",
            &format!("/api/workspaces/{workspace}/invites"),
            Some(owner_token),
            json!({"email": email}),
        )
        .await;
    let token = server.token_from_email(mark, &email, "/#/invite/").await;
    let (_, joined) = server
        .call("POST", "/api/invites/accept", None, json!({"token": token}))
        .await;
    let member_token = joined["access_token"].as_str().unwrap();

    let word = format!("zebra{}", Uuid::new_v4().simple());
    let (shared, secret) = (Uuid::new_v4(), Uuid::new_v4());
    let mut a = server.socket(workspace, owner_token).await;
    ready(&mut a).await;
    let shared_doc = yrs::Doc::new();
    attach(&mut a, shared, CollabKind::Document, &shared_doc).await;
    write_paragraph(
        &mut a,
        shared,
        &shared_doc,
        &format!("The {word} crossed the road."),
    )
    .await;
    // The member writes a private page with the same word.
    server
        .call(
            "POST",
            &format!("/api/workspaces/{workspace}/docs/privacy"),
            Some(member_token),
            json!({"docs": [{"oid": secret, "kind": "document"}], "private": true}),
        )
        .await;
    let mut b = server.socket(workspace, member_token).await;
    ready(&mut b).await;
    let secret_doc = yrs::Doc::new();
    attach(&mut b, secret, CollabKind::Document, &secret_doc).await;
    write_paragraph(&mut b, secret, &secret_doc, &format!("My {word} diary.")).await;

    compact_and_index(&server).await;

    async fn search(
        server: &Server,
        workspace: &str,
        token: &str,
        q: &str,
    ) -> Vec<(String, String)> {
        let (status, body) = server
            .call(
                "GET",
                &format!("/api/workspaces/{workspace}/search?q={q}"),
                Some(token),
                Value::Null,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| {
                (
                    h["oid"].as_str().unwrap().to_owned(),
                    h["snippet"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }
    // A prefix of the word finds it; the owner does not see the member's private page.
    let hits = search(&server, workspace, owner_token, &word[..12]).await;
    assert_eq!(
        hits.iter().map(|h| h.0.as_str()).collect::<Vec<_>>(),
        [shared.to_string()]
    );
    assert!(
        hits[0].1.contains(&format!("\u{2}{word}\u{3}")),
        "{}",
        hits[0].1
    );
    let mut mine: Vec<String> = search(&server, workspace, member_token, &word)
        .await
        .into_iter()
        .map(|h| h.0)
        .collect();
    mine.sort();
    let mut both = vec![shared.to_string(), secret.to_string()];
    both.sort();
    assert_eq!(mine, both);
    // Every word must match; nothing to search for is no hits.
    assert!(
        search(&server, workspace, owner_token, &format!("{word}%20road"))
            .await
            .len()
            == 1
    );
    assert!(
        search(&server, workspace, owner_token, &format!("{word}%20ocean"))
            .await
            .is_empty()
    );
    assert!(
        search(&server, workspace, owner_token, "%26%7C!")
            .await
            .is_empty()
    );
}

/// Send one update of `doc` (made by `edit`) over the socket and wait for the ack.
async fn push(
    ws: &mut Socket,
    oid: Uuid,
    kind: CollabKind,
    doc: &yrs::Doc,
    edit: impl FnOnce(&mut yrs::TransactionMut),
) {
    let update = {
        let mut txn = doc.transact_mut();
        edit(&mut txn);
        txn.encode_update_v1()
    };
    send(
        ws,
        Frame::Update(Update {
            oid: oid.as_bytes().to_vec(),
            kind: kind as i32,
            seq: 0,
            update,
        }),
    )
    .await;
    let Frame::Ack(_) = next_real(ws).await else {
        panic!("expected ack")
    };
}

#[tokio::test]
async fn published_pages_are_public_until_unpublished_or_trashed() {
    use yrs::{Map as _, MapPrelim, WriteTxn as _};
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let ws_id = Uuid::parse_str(workspace).unwrap();
    let page = Uuid::new_v4();

    let mut a = server.socket(workspace, token).await;
    ready(&mut a).await;
    let folder = yrs::Doc::new();
    apply(
        &folder,
        &attach(&mut a, ws_id, CollabKind::Folder, &folder).await,
    );
    push(&mut a, ws_id, CollabKind::Folder, &folder, |txn| {
        let pages = txn.get_or_insert_map("pages");
        pages.insert(
            txn,
            page.to_string(),
            MapPrelim::from([
                ("name".to_owned(), yrs::Any::from("Launch notes")),
                ("kind".to_owned(), yrs::Any::from("document")),
                ("icon".to_owned(), yrs::Any::from("🚀")),
            ]),
        );
    })
    .await;
    let doc = yrs::Doc::new();
    attach(&mut a, page, CollabKind::Document, &doc).await;
    write_paragraph(&mut a, page, &doc, "We ship on Friday.").await;

    let publish = format!("/api/workspaces/{workspace}/pages/{page}/publish");
    let (status, body) = server
        .call("POST", &publish, Some(token), Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let slug = body["slug"].as_str().unwrap().to_owned();
    // Publishing again keeps the link.
    let (_, again) = server
        .call("POST", &publish, Some(token), Value::Null)
        .await;
    assert_eq!(again["slug"], slug.as_str());

    // Anyone can read it, with no account: the content as it is now.
    let public = format!("/api/public/{slug}");
    let (status, body) = server.call("GET", &public, None, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (body["name"].as_str(), body["icon"].as_str()),
        (Some("Launch notes"), Some("🚀"))
    );
    assert_eq!(
        body["doc"]["content"][0]["content"][0]["text"],
        "We ship on Friday."
    );
    let (status, _) = server
        .call("GET", "/api/public/nope", None, Value::Null)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // A picture the page does not show is not served.
    let (status, _) = server
        .call(
            "GET",
            &format!("{public}/files/{}", Uuid::new_v4()),
            None,
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, list) = server
        .call(
            "GET",
            &format!("/api/workspaces/{workspace}/published"),
            Some(token),
            Value::Null,
        )
        .await;
    assert_eq!(list[0]["slug"], slug.as_str());

    // In the trash, it is not shown; restored, it is again.
    push(&mut a, ws_id, CollabKind::Folder, &folder, |txn| {
        txn.get_or_insert_map("trash").insert(
            txn,
            page.to_string(),
            MapPrelim::from([("deletedAt".to_owned(), yrs::Any::from(1.0))]),
        );
    })
    .await;
    assert_eq!(
        server.call("GET", &public, None, Value::Null).await.0,
        StatusCode::NOT_FOUND
    );
    push(&mut a, ws_id, CollabKind::Folder, &folder, |txn| {
        txn.get_or_insert_map("trash")
            .remove(txn, &page.to_string());
    })
    .await;
    assert_eq!(
        server.call("GET", &public, None, Value::Null).await.0,
        StatusCode::OK
    );

    // Unpublished, the link stops working.
    let (status, _) = server
        .call("DELETE", &publish, Some(token), Value::Null)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        server.call("GET", &public, None, Value::Null).await.0,
        StatusCode::NOT_FOUND
    );
    // And nobody else's page can be published from here.
    let (status, _) = server
        .call(
            "POST",
            &format!(
                "/api/workspaces/{workspace}/pages/{}/publish",
                Uuid::new_v4()
            ),
            Some(token),
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// A stand-in for the Messages API: checks the request, streams a fixed answer.
async fn fake_claude() -> (String, std::sync::Arc<std::sync::Mutex<Vec<Value>>>) {
    use axum::http::HeaderMap;
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let log = seen.clone();
    let app = axum::Router::new().route(
        "/v1/messages",
        axum::routing::post(move |headers: HeaderMap, body: String| {
            let log = log.clone();
            async move {
                let h = |k: &str| headers.get(k).map(|v| v.to_str().unwrap().to_owned());
                let body: Value = serde_json::from_str(&body).unwrap();
                log.lock().unwrap().push(json!({
                    "key": h("x-api-key"), "version": h("anthropic-version"), "beta": h("anthropic-beta"), "body": body,
                }));
                let delta = |t: &str| {
                    format!(
                        "event: content_block_delta\ndata: {}\n\n",
                        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": t}})
                    )
                };
                let sse = format!(
                    "event: message_start\ndata: {{\"type\":\"message_start\",\"message\":{{}}}}\n\n{}{}\
event: message_delta\ndata: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"end_turn\"}}}}\n\n\
event: message_stop\ndata: {{\"type\":\"message_stop\"}}\n\n",
                    delta("Better "),
                    delta("words.")
                );
                ([("content-type", "text/event-stream")], sse)
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), seen)
}

#[tokio::test]
async fn writer_actions_stream_from_claude_for_members_only() {
    let (url, seen) = fake_claude().await;
    let ai = doctree_server::llm::Llm::new(
        doctree_server::llm::Provider::Anthropic,
        "test-key".into(),
        "claude-opus-5-5".into(),
        url,
    );
    let Some(server) = start_with(Some(ai)).await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let (status, body) = server.call("GET", "/api/ai", None, Value::Null).await;
    assert_eq!(
        (status, body["enabled"].as_bool()),
        (StatusCode::OK, Some(true))
    );

    let owner = server.sign_up().await;
    let token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let path = format!("/api/workspaces/{workspace}/ai/write");
    let ask = |body: Value, token: String| {
        let req = Request::builder()
            .method("POST")
            .uri(&path)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let app = server.app.clone();
        async move {
            let res = app.oneshot(req).await.unwrap();
            let status = res.status();
            let bytes = res.into_body().collect().await.unwrap().to_bytes();
            (status, String::from_utf8(bytes.to_vec()).unwrap())
        }
    };

    let (status, text) = ask(
        json!({"action": "improve", "text": "Some wrds."}),
        token.into(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(text, "Better words.");
    let call = seen.lock().unwrap()[0].clone();
    assert_eq!(call["key"], "test-key");
    assert_eq!(call["version"], "2026-10-21");
    assert_eq!(call["beta"], "server-side-fallback-2026-07-01");
    assert_eq!(call["body"]["model"], "claude-opus-5-5");
    assert_eq!(call["body"]["fallbacks"], "default");
    assert!(
        call["body"]["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("<text>\nSome wrds.\n</text>")
    );

    // Nothing to work on, or a custom action without an instruction.
    let (status, _) = ask(json!({"action": "improve", "text": "  "}), token.into()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = ask(json!({"action": "custom", "text": "Hi"}), token.into()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Someone else's workspace.
    let stranger = server.sign_up().await;
    let (status, _) = ask(
        json!({"action": "improve", "text": "Hi"}),
        stranger["access_token"].as_str().unwrap().into(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        seen.lock().unwrap().len(),
        1,
        "refused requests never reach Claude"
    );

    // Without a key, AI is off.
    let off = start().await.unwrap();
    let (_, body) = off.call("GET", "/api/ai", None, Value::Null).await;
    assert_eq!(body["enabled"], false);
}

#[tokio::test]
async fn rows_added_to_a_private_database_are_private() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let owner_token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let email = new_email("rows");
    let mark = server.sent();
    server
        .call(
            "POST",
            &format!("/api/workspaces/{workspace}/invites"),
            Some(owner_token),
            json!({"email": email}),
        )
        .await;
    let token = server.token_from_email(mark, &email, "/#/invite/").await;
    let (_, joined) = server
        .call("POST", "/api/invites/accept", None, json!({"token": token}))
        .await;
    let member_token = joined["access_token"].as_str().unwrap();

    let (secret_db, shared_db) = (Uuid::new_v4(), Uuid::new_v4());
    let (fresh, squatted, open_row) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let body = |row: Uuid| Uuid::new_v5(&row, b"body");
    server
        .call(
            "POST",
            &format!("/api/workspaces/{workspace}/docs/privacy"),
            Some(owner_token),
            json!({"docs": [{"oid": secret_db, "kind": "database"}], "private": true}),
        )
        .await;
    let mut a = server.socket(workspace, owner_token).await;
    ready(&mut a).await;
    let mut b = server.socket(workspace, member_token).await;
    ready(&mut b).await;
    // The member happens to have a row doc open before the owner adds it.
    attach(&mut b, squatted, CollabKind::Row, &yrs::Doc::new()).await;

    let (secret, shared) = (yrs::Doc::new(), yrs::Doc::new());
    attach(&mut a, secret_db, CollabKind::Database, &secret).await;
    attach(&mut a, shared_db, CollabKind::Database, &shared).await;
    let add_row = |row: Uuid| {
        move |txn: &mut yrs::TransactionMut| {
            use yrs::{MapPrelim, WriteTxn};
            let rows = txn.get_or_insert_map("rows");
            rows.insert(
                txn,
                row.to_string(),
                MapPrelim::from([("createdBy", yrs::Any::from("owner"))]),
            );
        }
    };
    push(
        &mut a,
        secret_db,
        CollabKind::Database,
        &secret,
        add_row(fresh),
    )
    .await;
    push(
        &mut a,
        secret_db,
        CollabKind::Database,
        &secret,
        add_row(squatted),
    )
    .await;
    push(
        &mut a,
        shared_db,
        CollabKind::Database,
        &shared,
        add_row(open_row),
    )
    .await;

    // The open row closes for the member…
    let Frame::AccessChanged(c) = next_real(&mut b).await else {
        panic!("expected the row to close")
    };
    assert_eq!(
        (c.oid.as_slice(), c.can_read),
        (squatted.as_bytes().as_slice(), false)
    );
    // …who can open none of the private database's rows or their bodies.
    for (oid, kind) in [
        (fresh, CollabKind::Row),
        (body(fresh), CollabKind::Document),
        (squatted, CollabKind::Row),
        (body(squatted), CollabKind::Document),
    ] {
        send(
            &mut b,
            Frame::SyncRequest(SyncRequest {
                oid: oid.as_bytes().to_vec(),
                kind: kind as i32,
                state_vector: vec![0],
            }),
        )
        .await;
        let Frame::Notice(n) = next_real(&mut b).await else {
            panic!("expected a refusal for {oid}")
        };
        assert_eq!(n.code, "forbidden", "{oid}");
        closed_frame(&mut b).await;
    }
    // The owner can; and rows of a shared database stay everyone's.
    attach(&mut a, fresh, CollabKind::Row, &yrs::Doc::new()).await;
    attach(&mut a, body(fresh), CollabKind::Document, &yrs::Doc::new()).await;
    attach(&mut b, open_row, CollabKind::Row, &yrs::Doc::new()).await;
    attach(
        &mut b,
        body(open_row),
        CollabKind::Document,
        &yrs::Doc::new(),
    )
    .await;
}

/// A stand-in for the Messages API that plays a script: each request gets the
/// next answer, given as content blocks and a stop reason. A tool call's
/// `"$FOUND"` becomes the first page id in the last tool result it was sent.
async fn scripted_claude(
    script: Vec<(Vec<Value>, &'static str)>,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<Value>>>) {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let log = seen.clone();
    let script = std::sync::Arc::new(script);
    let app = axum::Router::new().route(
        "/v1/messages",
        axum::routing::post(move |body: String| {
            let (log, script) = (log.clone(), script.clone());
            async move {
                let body: Value = serde_json::from_str(&body).unwrap();
                let found = body["messages"]
                    .as_array()
                    .unwrap()
                    .last()
                    .and_then(|m| m["content"].as_array().cloned())
                    .into_iter()
                    .flatten()
                    .filter_map(|b| b["content"].as_str().map(str::to_owned))
                    .find_map(|c| c.split("id: ").nth(1).map(|r| r[..36].to_owned()))
                    .unwrap_or_default();
                let n = {
                    let mut log = log.lock().unwrap();
                    log.push(body);
                    log.len() - 1
                };
                let (blocks, stop) = &script[n];
                let mut sse = String::from("data: {\"type\":\"message_start\",\"message\":{}}\n\n");
                let event = |v: Value| format!("data: {v}\n\n");
                for (i, b) in blocks.iter().enumerate() {
                    if b["type"] == "text" {
                        sse += &event(json!({"type": "content_block_start", "index": i, "content_block": {"type": "text", "text": ""}}));
                        sse += &event(json!({"type": "content_block_delta", "index": i, "delta": {"type": "text_delta", "text": b["text"]}}));
                    } else {
                        let input = b["input"].to_string().replace("$FOUND", &found);
                        sse += &event(json!({"type": "content_block_start", "index": i, "content_block": {"type": "tool_use", "id": format!("call{n}{i}"), "name": b["name"], "input": {}}}));
                        sse += &event(json!({"type": "content_block_delta", "index": i, "delta": {"type": "input_json_delta", "partial_json": input}}));
                    }
                    sse += &event(json!({"type": "content_block_stop", "index": i}));
                }
                sse += &event(json!({"type": "message_delta", "delta": {"stop_reason": stop}}));
                sse += &event(json!({"type": "message_stop"}));
                ([("content-type", "text/event-stream")], sse)
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), seen)
}

#[tokio::test]
async fn ask_searches_and_reads_only_what_the_user_may_see() {
    let word = format!("budget{}", Uuid::new_v4().simple());
    let (secret, table, row) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let tool = |name: &str, input: Value| json!({"type": "tool_use", "name": name, "input": input});
    let (url, seen) = scripted_claude(vec![
        (
            vec![
                json!({"type": "text", "text": "Let me look."}),
                tool("search_pages", json!({"query": format!("travel {word}")})),
                tool("search_pages", json!({"query": "spots"})),
            ],
            "tool_use",
        ),
        (
            vec![
                tool("read_page", json!({"page_id": "$FOUND"})),
                tool("read_page", json!({"page_id": secret.to_string()})),
                tool("read_page", json!({"nope": 1})),
                tool("read_page", json!({"page_id": table.to_string()})),
            ],
            "tool_use",
        ),
        (
            vec![json!({"type": "text", "text": "It is 40 euros."})],
            "end_turn",
        ),
    ])
    .await;
    let ai = doctree_server::llm::Llm::new(
        doctree_server::llm::Provider::Anthropic,
        "k".into(),
        "claude-opus-5-5".into(),
        url,
    );
    let Some(server) = start_with(Some(ai)).await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let ws_id = Uuid::parse_str(workspace).unwrap();

    // A page in the workspace's folder, with text the index has picked up.
    let page = Uuid::new_v4();
    let mut a = server.socket(workspace, token).await;
    ready(&mut a).await;
    let folder = yrs::Doc::new();
    let state = attach(&mut a, ws_id, CollabKind::Folder, &folder).await;
    apply(&folder, &state);
    push(&mut a, ws_id, CollabKind::Folder, &folder, |txn| {
        use yrs::{MapPrelim, WriteTxn};
        let pages = txn.get_or_insert_map("pages");
        pages.insert(
            txn,
            page.to_string(),
            MapPrelim::from([
                ("name", yrs::Any::from("Budget notes")),
                ("kind", yrs::Any::from("document")),
            ]),
        );
    })
    .await;
    // And a database page, with one row.
    push(&mut a, ws_id, CollabKind::Folder, &folder, |txn| {
        use yrs::{MapPrelim, WriteTxn};
        let pages = txn.get_or_insert_map("pages");
        pages.insert(
            txn,
            table.to_string(),
            MapPrelim::from([
                ("name", yrs::Any::from("Lunch spots")),
                ("kind", yrs::Any::from("database")),
            ]),
        );
    })
    .await;
    let database = yrs::Doc::new();
    attach(&mut a, table, CollabKind::Database, &database).await;
    push(&mut a, table, CollabKind::Database, &database, |txn| {
        use yrs::{ArrayPrelim, MapPrelim, WriteTxn};
        let fields = txn.get_or_insert_map("fields");
        fields.insert(
            txn,
            "f1",
            MapPrelim::from([
                ("name", yrs::Any::from("Place")),
                ("type", yrs::Any::from("text")),
                ("primary", yrs::Any::from(true)),
            ]),
        );
        fields.insert(
            txn,
            "f2",
            MapPrelim::from([
                ("name", yrs::Any::from("Price")),
                ("type", yrs::Any::from("number")),
            ]),
        );
        let rows = txn.get_or_insert_map("rows");
        rows.insert(
            txn,
            row.to_string(),
            MapPrelim::from([("createdAt", yrs::Any::from(1.0))]),
        );
        let views = txn.get_or_insert_map("views");
        let v = views.insert(txn, "v", MapPrelim::default());
        v.insert(txn, "fieldOrder", ArrayPrelim::from(["f1", "f2"]));
    })
    .await;
    let row_doc = yrs::Doc::new();
    attach(&mut a, row, CollabKind::Row, &row_doc).await;
    push(&mut a, row, CollabKind::Row, &row_doc, |txn| {
        use yrs::WriteTxn;
        let cells = txn.get_or_insert_map("cells");
        cells.insert(txn, "f1", "Café | Bar");
        cells.insert(txn, "f2", 12.5);
    })
    .await;
    let doc = yrs::Doc::new();
    attach(&mut a, page, CollabKind::Document, &doc).await;
    write_paragraph(
        &mut a,
        page,
        &doc,
        &format!("The {word} for lunch is 40 euros."),
    )
    .await;
    // A private page that is in neither folder the asker sees: not readable by id.
    server
        .call(
            "POST",
            &format!("/api/workspaces/{workspace}/docs/privacy"),
            Some(token),
            json!({"docs": [{"oid": secret, "kind": "document"}], "private": true}),
        )
        .await;
    compact_and_index(&server).await;

    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/workspaces/{workspace}/ai/ask"))
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"messages": [{"role": "user", "text": "How much is lunch?"}]}).to_string(),
        ))
        .unwrap();
    let res = server.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let events: Vec<Value> = String::from_utf8(bytes.to_vec())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let kinds: Vec<&str> = events.iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        [
            "text", "break", "search", "search", "break", "read", "read", "text", "done"
        ]
    );
    assert_eq!(events[2]["query"], format!("travel {word}"));
    assert_eq!(
        (events[5]["id"].as_str(), events[5]["name"].as_str()),
        (Some(page.to_string().as_str()), Some("Budget notes"))
    );
    assert_eq!(events[6]["name"], "Lunch spots");
    assert_eq!(events[7]["text"], "It is 40 euros.");

    let calls = seen.lock().unwrap().clone();
    assert_eq!(calls.len(), 3);
    assert!(
        calls[0]["system"]
            .as_str()
            .unwrap()
            .contains(&format!("{page}\tBudget notes\tdocument"))
    );
    assert_eq!(calls[0]["tools"].as_array().unwrap().len(), 2);
    // Claude's own tool calls go back to it, then the results.
    let last = calls[2]["messages"].as_array().unwrap();
    assert_eq!(last.len(), 5);
    assert_eq!(last[3]["content"][0]["input"]["page_id"], page.to_string());
    let results: Vec<&str> = last[4]["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["content"].as_str().unwrap())
        .collect();
    assert!(results[0].contains("40 euros"), "{}", results[0]);
    assert_eq!(results[1], "There is no page with that id.");
    assert!(results[2].starts_with("Error"));
    assert_eq!(
        results[3],
        "# Lunch spots (a database)\n\n| Place | Price |\n| --- | --- |\n| Café \\| Bar | 12.5 |\n"
    );
    // A page is found by its name too.
    let by_name = calls[1]["messages"][2]["content"][1]["content"]
        .as_str()
        .unwrap();
    assert!(
        by_name.contains(&format!(
            "id: {table}\nname: Lunch spots\nkind: database\nmatched: the name"
        )),
        "{by_name}"
    );
    // The search ran with any of the words, and found the page.
    let found = calls[1]["messages"][2]["content"][0]["content"]
        .as_str()
        .unwrap();
    assert!(
        found.contains(&page.to_string()) && found.contains("Budget notes"),
        "{found}"
    );
}

#[tokio::test]
async fn pages_keep_versions() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let page = Uuid::new_v4();
    let mut a = server.socket(workspace, token).await;
    ready(&mut a).await;
    let doc = yrs::Doc::new();
    attach(&mut a, page, CollabKind::Document, &doc).await;
    let compact = || compact(&server);
    let path = format!("/api/workspaces/{workspace}/docs/{page}/versions");
    let list = |token: String| {
        let path = path.clone();
        let server = &server;
        async move { server.call("GET", &path, Some(&token), Value::Null).await }
    };

    // The first compaction saves a version; another soon after does not.
    write_paragraph(&mut a, page, &doc, "First draft.").await;
    compact().await;
    write_paragraph(&mut a, page, &doc, "Second thoughts.").await;
    compact().await;
    let (status, body) = list(token.into()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let versions = body["versions"].as_array().unwrap().clone();
    assert_eq!(versions.len(), 1);
    let first = versions[0]["id"].as_i64().unwrap();
    assert!(versions[0]["createdAt"].as_str().unwrap().contains('T'));

    // Saving now always makes one, with what is there now, pending updates included.
    write_paragraph(&mut a, page, &doc, "Not compacted yet.").await;
    let (status, body) = server.call("POST", &path, Some(token), Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let now = body["id"].as_i64().unwrap();
    let (_, body) = list(token.into()).await;
    let ids: Vec<i64> = body["versions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, [now, first], "newest first");

    let text = |v: &Value| v.to_string();
    let (status, old) = server
        .call("GET", &format!("{path}/{first}"), Some(token), Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(old["doc"]["type"], "doc");
    assert!(text(&old).contains("First draft.") && !text(&old).contains("Second"));
    let (_, latest) = server
        .call("GET", &format!("{path}/{now}"), Some(token), Value::Null)
        .await;
    assert!(
        text(&latest).contains("Second thoughts.") && text(&latest).contains("Not compacted yet.")
    );
    let (status, _) = server
        .call(
            "GET",
            &format!("{path}/{}", now + 1000),
            Some(token),
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Not for someone outside the workspace, nor for a page of another workspace.
    let stranger = server.sign_up().await;
    let (status, _) = list(stranger["access_token"].as_str().unwrap().into()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let elsewhere = stranger["new_workspace"].as_str().unwrap();
    let (status, _) = server
        .call(
            "GET",
            &format!("/api/workspaces/{elsewhere}/docs/{page}/versions"),
            Some(stranger["access_token"].as_str().unwrap()),
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// Join `workspace` through an emailed invitation (to the workspace, or with `page` to one page).
async fn join(server: &Server, workspace: &str, inviter: &str, page: Option<Uuid>) -> Value {
    let email = new_email(if page.is_some() { "guest" } else { "member" });
    let mark = server.sent();
    let path = match page {
        Some(p) => format!("/api/workspaces/{workspace}/pages/{p}/invites"),
        None => format!("/api/workspaces/{workspace}/invites"),
    };
    let (status, body) = server
        .call("POST", &path, Some(inviter), json!({"email": email}))
        .await;
    assert!(status.is_success(), "{status} {body}");
    let token = server.token_from_email(mark, &email, "/#/invite/").await;
    let (status, joined) = server
        .call("POST", "/api/invites/accept", None, json!({"token": token}))
        .await;
    assert_eq!(status, StatusCode::OK, "{joined}");
    joined
}

#[tokio::test]
async fn comments_mentions_and_the_inbox() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let owner_token = owner["access_token"].as_str().unwrap();
    let owner_id = owner["user"]["id"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let ws_id = Uuid::parse_str(workspace).unwrap();

    // Two pages: "Plans" (to be shared with a guest) and "Salaries".
    let (plans, salaries) = (Uuid::new_v4(), Uuid::new_v4());
    let mut a = server.socket(workspace, owner_token).await;
    ready(&mut a).await;
    let folder = yrs::Doc::new();
    apply(
        &folder,
        &attach(&mut a, ws_id, CollabKind::Folder, &folder).await,
    );
    push(&mut a, ws_id, CollabKind::Folder, &folder, |txn| {
        use yrs::{Array, MapPrelim, WriteTxn};
        let pages = txn.get_or_insert_map("pages");
        for (id, name) in [(plans, "Plans"), (salaries, "Salaries")] {
            pages.insert(
                txn,
                id.to_string(),
                MapPrelim::from([
                    ("name", yrs::Any::from(name)),
                    ("kind", yrs::Any::from("document")),
                ]),
            );
        }
        let children = txn.get_or_insert_map("children");
        let yrs::Out::YArray(top) = children.get(txn, workspace).unwrap() else {
            panic!("root list")
        };
        top.push_back(txn, plans.to_string());
        top.push_back(txn, salaries.to_string());
    })
    .await;
    for page in [plans, salaries] {
        let doc = yrs::Doc::new();
        attach(&mut a, page, CollabKind::Document, &doc).await;
        write_paragraph(&mut a, page, &doc, "Ship it in March").await;
    }

    let member = join(&server, workspace, owner_token, None).await;
    let member_token = member["access_token"].as_str().unwrap();
    let member_id = member["user"]["id"].as_str().unwrap();
    let guest = join(&server, workspace, owner_token, Some(plans)).await;
    let guest_token = guest["access_token"].as_str().unwrap();
    let guest_id = guest["user"]["id"].as_str().unwrap();

    let comments = |page: Uuid| format!("/api/workspaces/{workspace}/docs/{page}/comments");

    // The owner comments on Plans, mentioning the member (and a stranger, who is dropped).
    let mark = server.sent();
    let (status, created) = server
        .call(
            "POST",
            &comments(plans),
            Some(owner_token),
            json!({
                "anchorStart": "0a0b", "anchorEnd": "0c0d", "quote": "March",
                "body": "Can we make it?", "mentions": [member_id, Uuid::new_v4()],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let thread = created["thread"].as_str().unwrap().to_owned();
    let first = created["comment"].as_str().unwrap().to_owned();
    let (status, _) = server
        .call(
            "POST",
            &comments(plans),
            Some(owner_token),
            json!({"anchorStart": "zz", "anchorEnd": "0c", "body": "x"}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "bad anchor");
    let (status, _) = server
        .call(
            "POST",
            &comments(plans),
            Some(owner_token),
            json!({"anchorStart": "0a", "anchorEnd": "0c", "body": "   "}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "empty comment");

    // The member is emailed a link to the thread.
    let member_email = member["user"]["email"].as_str().unwrap();
    let mut mail = None;
    for _ in 0..100 {
        mail = server
            .outbox
            .lock()
            .unwrap()
            .iter()
            .skip(mark)
            .find(|e| e.to == member_email)
            .cloned();
        if mail.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mail = mail.expect("a mention email");
    assert!(mail.subject.contains("\"Plans\""), "{}", mail.subject);
    assert!(mail.body.contains("> Can we make it?"));
    assert!(
        mail.body
            .contains(&format!("/#/w/{workspace}/p/{plans}?thread={thread}"))
    );

    // The guest reads the thread, with names, and replies.
    let (status, list) = server
        .call("GET", &comments(plans), Some(guest_token), Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["threads"][0]["anchorStart"], "0a0b");
    assert_eq!(list["threads"][0]["quote"], "March");
    assert_eq!(
        list["threads"][0]["comments"][0]["mentions"],
        json!([member_id])
    );
    assert!(list["people"][owner_id].is_string());
    assert!(list["people"][member_id].is_string());
    let reply_path = format!("/api/workspaces/{workspace}/comments/{thread}");
    let (status, reply) = server
        .call(
            "POST",
            &reply_path,
            Some(guest_token),
            json!({"body": "Yes!"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let reply_id = reply["comment"].as_str().unwrap().to_owned();

    // The guest sees nothing of Salaries, and cannot be mentioned there.
    let (status, _) = server
        .call("GET", &comments(salaries), Some(guest_token), Value::Null)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = server
        .call(
            "POST",
            &comments(salaries),
            Some(owner_token),
            json!({"anchorStart": "01", "anchorEnd": "02", "body": "Hm", "mentions": [guest_id]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, list) = server
        .call("GET", &comments(salaries), Some(owner_token), Value::Null)
        .await;
    assert_eq!(list["threads"][0]["comments"][0]["mentions"], json!([]));

    // Inboxes: the member has the mention and the reply; the owner the reply.
    let inbox = format!("/api/workspaces/{workspace}/inbox");
    let (_, member_inbox) = server
        .call("GET", &inbox, Some(member_token), Value::Null)
        .await;
    assert_eq!(member_inbox["unread"], 2, "{member_inbox}");
    let kinds: Vec<&str> = member_inbox["notifications"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["reply", "mention"]);
    assert_eq!(member_inbox["notifications"][0]["body"], "Yes!");
    assert_eq!(member_inbox["notifications"][0]["quote"], "March");
    let (_, owner_inbox) = server
        .call(
            "GET",
            &format!("{inbox}?count=true"),
            Some(owner_token),
            Value::Null,
        )
        .await;
    assert_eq!(owner_inbox["unread"], 1);
    let (_, guest_inbox) = server
        .call("GET", &inbox, Some(guest_token), Value::Null)
        .await;
    assert_eq!(guest_inbox["unread"], 0, "nothing about Salaries");
    let (status, _) = server
        .call(
            "POST",
            &format!("{inbox}/read"),
            Some(member_token),
            json!({"thread": thread}),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, member_inbox) = server
        .call("GET", &inbox, Some(member_token), Value::Null)
        .await;
    assert_eq!(member_inbox["unread"], 0);
    assert_eq!(member_inbox["notifications"][0]["read"], true);

    // Only authors change their comments.
    let first_path = format!("{reply_path}/{first}");
    let (status, _) = server
        .call(
            "PATCH",
            &first_path,
            Some(guest_token),
            json!({"body": "mine now"}),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = server
        .call(
            "PATCH",
            &first_path,
            Some(owner_token),
            json!({"body": "Can we make it, really?"}),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Resolving, and a reply opening the thread again.
    let (status, _) = server
        .call(
            "PATCH",
            &reply_path,
            Some(member_token),
            json!({"resolved": true}),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, list) = server
        .call("GET", &comments(plans), Some(owner_token), Value::Null)
        .await;
    assert!(list["threads"][0]["resolvedAt"].is_string());
    assert_eq!(list["threads"][0]["resolvedBy"], member_id);
    assert!(list["threads"][0]["comments"][0]["editedAt"].is_string());
    server
        .call(
            "POST",
            &reply_path,
            Some(owner_token),
            json!({"body": "One more thing"}),
        )
        .await;
    let (_, list) = server
        .call("GET", &comments(plans), Some(owner_token), Value::Null)
        .await;
    assert!(list["threads"][0]["resolvedAt"].is_null());
    assert_eq!(list["threads"][0]["comments"].as_array().unwrap().len(), 3);

    // A thread goes with its last comment.
    for (path, token) in [
        (first_path.clone(), owner_token),
        (format!("{reply_path}/{reply_id}"), guest_token),
    ] {
        let (status, _) = server.call("DELETE", &path, Some(token), Value::Null).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    let (_, list) = server
        .call("GET", &comments(plans), Some(owner_token), Value::Null)
        .await;
    assert_eq!(list["threads"][0]["comments"].as_array().unwrap().len(), 1);
    let last = list["threads"][0]["comments"][0]["id"].as_str().unwrap();
    server
        .call(
            "DELETE",
            &format!("{reply_path}/{last}"),
            Some(owner_token),
            Value::Null,
        )
        .await;
    let (_, list) = server
        .call("GET", &comments(plans), Some(owner_token), Value::Null)
        .await;
    assert_eq!(list["threads"], json!([]));
}

/// The pages linking to `page`, as `token` sees them, sorted.
async fn backlinks(server: &Server, workspace: &str, page: Uuid, token: &str) -> Vec<String> {
    let (status, body) = server
        .call(
            "GET",
            &format!("/api/workspaces/{workspace}/docs/{page}/backlinks"),
            Some(token),
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut pages: Vec<String> = body["pages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap().to_owned())
        .collect();
    pages.sort();
    pages
}

/// A paragraph with a mention of `target` page.
async fn write_link(ws: &mut Socket, page: Uuid, doc: &yrs::Doc, target: Uuid) {
    use yrs::{Xml as _, XmlElementPrelim, XmlFragment as _, XmlTextPrelim};
    let content = doc.get_or_insert_xml_fragment("content");
    let update = {
        let mut txn = doc.transact_mut();
        let p = content.push_back(&mut txn, XmlElementPrelim::empty("paragraph"));
        p.push_back(&mut txn, XmlTextPrelim::new("See "));
        let m = p.push_back(&mut txn, XmlElementPrelim::empty("mention"));
        m.insert_attribute(&mut txn, "kind", yrs::Any::from("page"));
        m.insert_attribute(&mut txn, "id", yrs::Any::from(target.to_string()));
        m.insert_attribute(&mut txn, "label", yrs::Any::from("Target"));
        txn.encode_update_v1()
    };
    send(
        ws,
        Frame::Update(Update {
            oid: page.as_bytes().to_vec(),
            kind: CollabKind::Document as i32,
            seq: 0,
            update,
        }),
    )
    .await;
    let Frame::Ack(_) = next_real(ws).await else {
        panic!("expected ack")
    };
}

#[tokio::test]
async fn backlinks_show_only_pages_the_reader_may_open() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let owner_token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let ws_id = Uuid::parse_str(workspace).unwrap();

    // "Target", and "Notes" which links to it.
    let (target, notes) = (Uuid::new_v4(), Uuid::new_v4());
    let mut a = server.socket(workspace, owner_token).await;
    ready(&mut a).await;
    let folder = yrs::Doc::new();
    apply(
        &folder,
        &attach(&mut a, ws_id, CollabKind::Folder, &folder).await,
    );
    push(&mut a, ws_id, CollabKind::Folder, &folder, |txn| {
        use yrs::{Array, MapPrelim, WriteTxn};
        let pages = txn.get_or_insert_map("pages");
        for (id, name) in [(target, "Target"), (notes, "Notes")] {
            pages.insert(
                txn,
                id.to_string(),
                MapPrelim::from([
                    ("name", yrs::Any::from(name)),
                    ("kind", yrs::Any::from("document")),
                ]),
            );
        }
        let children = txn.get_or_insert_map("children");
        let yrs::Out::YArray(top) = children.get(txn, workspace).unwrap() else {
            panic!("root list")
        };
        top.push_back(txn, target.to_string());
        top.push_back(txn, notes.to_string());
    })
    .await;
    let target_doc = yrs::Doc::new();
    attach(&mut a, target, CollabKind::Document, &target_doc).await;
    write_paragraph(&mut a, target, &target_doc, "The target").await;
    let notes_doc = yrs::Doc::new();
    attach(&mut a, notes, CollabKind::Document, &notes_doc).await;
    write_link(&mut a, notes, &notes_doc, target).await;

    // A member links to it from a private page.
    let member = join(&server, workspace, owner_token, None).await;
    let member_token = member["access_token"].as_str().unwrap();
    let diary = Uuid::new_v4();
    server
        .call(
            "POST",
            &format!("/api/workspaces/{workspace}/docs/privacy"),
            Some(member_token),
            json!({"docs": [{"oid": diary, "kind": "document"}], "private": true}),
        )
        .await;
    let mut b = server.socket(workspace, member_token).await;
    ready(&mut b).await;
    let diary_doc = yrs::Doc::new();
    attach(&mut b, diary, CollabKind::Document, &diary_doc).await;
    write_link(&mut b, diary, &diary_doc, target).await;

    // A guest sees "Target" only.
    let guest = join(&server, workspace, owner_token, Some(target)).await;
    let guest_token = guest["access_token"].as_str().unwrap();

    compact_and_index(&server).await;

    assert_eq!(
        backlinks(&server, workspace, target, owner_token).await,
        vec![notes.to_string()]
    );
    let mut both = vec![notes.to_string(), diary.to_string()];
    both.sort();
    assert_eq!(
        backlinks(&server, workspace, target, member_token).await,
        both
    );
    assert!(
        backlinks(&server, workspace, target, guest_token)
            .await
            .is_empty()
    );

    // Removing the link removes the backlink.
    let update = {
        use yrs::XmlFragment as _;
        let content = notes_doc.get_or_insert_xml_fragment("content");
        let mut txn = notes_doc.transact_mut();
        content.remove_range(&mut txn, 0, 1);
        txn.encode_update_v1()
    };
    send(
        &mut a,
        Frame::Update(Update {
            oid: notes.as_bytes().to_vec(),
            kind: CollabKind::Document as i32,
            seq: 0,
            update,
        }),
    )
    .await;
    let Frame::Ack(_) = next_real(&mut a).await else {
        panic!("expected ack")
    };
    compact_and_index(&server).await;
    assert!(
        backlinks(&server, workspace, target, owner_token)
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn a_sync_batch_answers_each_doc_and_refuses_private_ones() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let owner_token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let member = join(&server, workspace, owner_token, None).await;
    let member_token = member["access_token"].as_str().unwrap();

    // The owner writes two pages, and a private one.
    let (one, two, secret, fresh) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    server
        .call(
            "POST",
            &format!("/api/workspaces/{workspace}/docs/privacy"),
            Some(owner_token),
            json!({"docs": [{"oid": secret, "kind": "document"}], "private": true}),
        )
        .await;
    let mut a = server.socket(workspace, owner_token).await;
    ready(&mut a).await;
    for (page, words) in [(one, "First"), (two, "Second"), (secret, "Mine")] {
        let doc = yrs::Doc::new();
        attach(&mut a, page, CollabKind::Document, &doc).await;
        write_paragraph(&mut a, page, &doc, words).await;
    }
    // Compact one of them, so the batch reads both a state and a log.
    compact(&server).await;
    let doc = yrs::Doc::new();
    write_paragraph(&mut a, one, &doc, "More").await;

    // The member asks for all four at once (one of them new).
    let mut b = server.socket(workspace, member_token).await;
    ready(&mut b).await;
    let empty = yrs::StateVector::default().encode_v1();
    let request = |oid: Uuid| SyncRequest {
        oid: oid.as_bytes().to_vec(),
        kind: CollabKind::Document as i32,
        state_vector: empty.clone(),
    };
    send(
        &mut b,
        Frame::SyncBatch(SyncBatch {
            requests: vec![request(one), request(secret), request(two), request(fresh)],
        }),
    )
    .await;
    let mut texts = std::collections::HashMap::new();
    let mut synced = Vec::new();
    let mut refused = 0;
    while synced.len() < 3 || refused < 1 {
        match next(&mut b).await.unwrap() {
            Frame::Update(u) => {
                let oid = Uuid::from_slice(&u.oid).unwrap();
                let d = yrs::Doc::new();
                apply(&d, &u.update);
                let content = d.get_or_insert_xml_fragment("content");
                let txn = d.transact();
                texts.insert(oid, content.get_string(&txn));
            }
            Frame::SyncRequest(r) => synced.push(Uuid::from_slice(&r.oid).unwrap()),
            Frame::Notice(n) if n.code == "forbidden" => refused += 1,
            Frame::AccessChanged(c) if !c.can_read => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    synced.sort();
    let mut want = vec![one, two, fresh];
    want.sort();
    assert_eq!(synced, want);
    assert!(texts[&one].contains("First") && texts[&one].contains("More"));
    assert!(texts[&two].contains("Second"));
    assert!(!texts.contains_key(&secret));

    // Attached: edits from the owner now reach the member.
    write_paragraph(&mut a, two, &yrs::Doc::new(), "Live").await;
    let Frame::Update(live) = next_real(&mut b).await else {
        panic!("expected the owner's edit")
    };
    assert_eq!(Uuid::from_slice(&live.oid).unwrap(), two);

    // Too many requests at once are refused.
    send(
        &mut b,
        Frame::SyncBatch(SyncBatch {
            requests: (0..1001).map(|_| request(Uuid::new_v4())).collect(),
        }),
    )
    .await;
    let Frame::Notice(n) = next_real(&mut b).await else {
        panic!("expected a notice")
    };
    assert_eq!(n.code, "batch_too_large");
}

#[tokio::test]
async fn comment_changes_reach_open_sockets_live() {
    use doctree_proto::sync::changed::Topic;
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let owner_token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let member = join(&server, workspace, owner_token, None).await;
    let member_token = member["access_token"].as_str().unwrap();
    let member_id = member["user"]["id"].as_str().unwrap();

    let (page, other) = (Uuid::new_v4(), Uuid::new_v4());
    let mut a = server.socket(workspace, owner_token).await;
    ready(&mut a).await;
    for p in [page, other] {
        let doc = yrs::Doc::new();
        attach(&mut a, p, CollabKind::Document, &doc).await;
        write_paragraph(&mut a, p, &doc, "Text").await;
    }
    // The member has the other page open, not this one.
    let mut b = server.socket(workspace, member_token).await;
    ready(&mut b).await;
    attach(&mut b, other, CollabKind::Document, &yrs::Doc::new()).await;

    // The member comments on the page, mentioning nobody: the owner's socket,
    // which has the page attached, hears of it.
    let (status, created) = server
        .call(
            "POST",
            &format!("/api/workspaces/{workspace}/docs/{page}/comments"),
            Some(member_token),
            json!({"anchorStart": "0a", "anchorEnd": "0c", "quote": "Text", "body": "Hi"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let Frame::Changed(c) = next_real(&mut a).await else {
        panic!("expected a change")
    };
    assert_eq!(
        (c.oid.as_slice(), c.topic),
        (page.as_bytes().as_slice(), Topic::Comments as i32)
    );

    // The owner replies, mentioning the member: the member's inbox changed (it
    // does not have the page open, so it hears nothing about the comments).
    let thread = created["thread"].as_str().unwrap();
    let (status, _) = server
        .call(
            "POST",
            &format!("/api/workspaces/{workspace}/comments/{thread}"),
            Some(owner_token),
            json!({"body": "Hello", "mentions": [member_id]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let Frame::Changed(c) = next_real(&mut b).await else {
        panic!("expected a change")
    };
    assert_eq!((c.oid.len(), c.topic), (0, Topic::Inbox as i32));
    // Its own reply reaches the owner's socket too (another tab of theirs may show the page).
    let Frame::Changed(c) = next_real(&mut a).await else {
        panic!("expected a change")
    };
    assert_eq!(c.topic, Topic::Comments as i32);
    // Nothing else is waiting for the member.
    assert!(
        tokio::time::timeout(Duration::from_millis(300), b.next())
            .await
            .is_err()
    );
}

/// A fake OpenAI or Gemini: the first request gets a search call, the second
/// (which must carry the result) a short answer. Every request body is kept.
async fn scripted_provider(
    provider: doctree_server::llm::Provider,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<Value>>>) {
    use doctree_server::llm::Provider;
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let log = seen.clone();
    let event = |v: Value| format!("data: {v}\n\n");
    let handler = move |body: String| {
        let log = log.clone();
        async move {
            let body: Value = serde_json::from_str(&body).unwrap();
            let round = {
                let mut log = log.lock().unwrap();
                log.push(body);
                log.len()
            };
            let sse = match (provider, round) {
                (Provider::OpenAi, 1) => event(
                    json!({"type": "response.completed", "response": {"output": [
                        {"type": "reasoning", "id": "rs_1", "encrypted_content": "SECRET", "summary": []},
                        {"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "search_pages",
                         "arguments": "{\"query\":\"zzqx\"}"},
                    ]}}),
                ),
                (Provider::OpenAi, _) => {
                    event(json!({"type": "response.output_text.delta", "delta": "Nothing "}))
                        + &event(json!({"type": "response.output_text.delta", "delta": "found."}))
                        + &event(
                            json!({"type": "response.completed", "response": {"output": [
                            {"type": "message", "role": "assistant",
                             "content": [{"type": "output_text", "text": "Nothing found."}]}]}}),
                        )
                }
                (_, 1) => event(
                    json!({"candidates": [{"content": {"role": "model", "parts": [
                    {"functionCall": {"name": "search_pages", "args": {"query": "zzqx"}},
                     "thoughtSignature": "SIG"}]}, "finishReason": "STOP"}]}),
                ),
                (_, _) => {
                    event(json!({"candidates": [{"content": {"parts": [{"text": "Nothing "}]}}]}))
                        + &event(
                            json!({"candidates": [{"content": {"parts": [{"text": "found."}]},
                            "finishReason": "STOP"}]}),
                        )
                }
            };
            ([("content-type", "text/event-stream")], sse)
        }
    };
    let app = axum::Router::new()
        .route("/v1/responses", axum::routing::post(handler.clone()))
        .route("/v1beta/models/{call}", axum::routing::post(handler));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), seen)
}

#[tokio::test]
async fn ask_runs_tool_rounds_with_openai_and_gemini() {
    use doctree_server::llm::{Llm, Provider};
    let Some(_) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    for provider in [Provider::OpenAi, Provider::Gemini] {
        let (url, seen) = scripted_provider(provider).await;
        let ai = Llm::new(provider, "k".into(), provider.default_model().into(), url);
        let server = start_with(Some(ai)).await.unwrap();
        let owner = server.sign_up().await;
        let token = owner["access_token"].as_str().unwrap();
        let workspace = owner["new_workspace"].as_str().unwrap();
        let req = Request::builder()
            .method("POST")
            .uri(format!("/api/workspaces/{workspace}/ai/ask"))
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"messages": [{"role": "user", "text": "Where is zzqx?"}]}).to_string(),
            ))
            .unwrap();
        let res = server.app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let events: Vec<Value> = String::from_utf8(bytes.to_vec())
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let text: String = events
            .iter()
            .filter(|e| e["type"] == "text")
            .map(|e| e["text"].as_str().unwrap())
            .collect();
        assert_eq!(text, "Nothing found.", "{provider:?}: {events:?}");
        assert!(
            events
                .iter()
                .any(|e| e["type"] == "search" && e["query"] == "zzqx")
        );
        assert_eq!(events.last().unwrap()["type"], "done");

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2, "{provider:?}");
        let second = &seen[1];
        match provider {
            Provider::OpenAi => {
                let input = second["input"].as_array().unwrap();
                // The question, the reasoning (as it came), the call, its output.
                assert_eq!(input[0]["content"], "Where is zzqx?");
                assert_eq!(input[1]["encrypted_content"], "SECRET");
                assert_eq!(input[2]["call_id"], "call_1");
                assert!(input[2].get("id").is_none());
                assert_eq!(input[3]["type"], "function_call_output");
                assert_eq!(input[3]["call_id"], "call_1");
                assert!(
                    input[3]["output"]
                        .as_str()
                        .unwrap()
                        .contains("No pages match")
                );
                assert_eq!(second["tools"][0]["name"], "search_pages");
            }
            _ => {
                let contents = second["contents"].as_array().unwrap();
                assert_eq!(contents[1]["parts"][0]["thoughtSignature"], "SIG");
                let answer = &contents[2]["parts"][0]["functionResponse"];
                assert_eq!(answer["name"], "search_pages");
                assert!(
                    answer["response"]["result"]
                        .as_str()
                        .unwrap()
                        .contains("No pages match")
                );
                assert_eq!(
                    second["generationConfig"]["thinkingConfig"]["thinkingLevel"],
                    "MEDIUM"
                );
            }
        }
    }
}

/// A fake OpenAI that takes only `good-key-1234`, and answers "Hello." to anything.
async fn fake_openai() -> (
    String,
    std::sync::Arc<std::sync::Mutex<Vec<(String, Value)>>>,
) {
    use axum::http::HeaderMap;
    use axum::response::IntoResponse;
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, Value)>::new()));
    let log = seen.clone();
    let app = axum::Router::new().route(
        "/v1/responses",
        axum::routing::post(move |headers: HeaderMap, body: String| {
            let log = log.clone();
            async move {
                let auth = headers["authorization"].to_str().unwrap().to_owned();
                let body: Value = serde_json::from_str(&body).unwrap();
                log.lock().unwrap().push((auth.clone(), body.clone()));
                if auth != "Bearer good-key-1234" {
                    return (StatusCode::UNAUTHORIZED, "{}".to_owned()).into_response();
                }
                if body["model"] == "no-such-model" {
                    return (StatusCode::NOT_FOUND, "{}".to_owned()).into_response();
                }
                let sse = format!(
                    "data: {}\n\ndata: {}\n\n",
                    json!({"type": "response.output_text.delta", "delta": "Hello."}),
                    json!({"type": "response.completed", "response": {"output": []}})
                );
                ([("content-type", "text/event-stream")], sse).into_response()
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), seen)
}

#[tokio::test]
async fn a_workspace_can_bring_its_own_ai_key() {
    use doctree_server::ai_settings::AiSetup;
    use doctree_server::llm::Provider;
    use doctree_server::vault::Vault;
    let (url, seen) = fake_openai().await;
    // The server itself has no AI.
    let setup =
        AiSetup::new(true, Vault::from_secret(b"test-secret")).with_url(Provider::OpenAi, url);
    let Some(server) = start_with_setup(None, setup).await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let member = join(&server, workspace, token, None).await;
    let member_token = member["access_token"].as_str().unwrap();
    let settings = format!("/api/workspaces/{workspace}/ai");
    let write = format!("/api/workspaces/{workspace}/ai/write");
    let fix = json!({"action": "fix", "text": "helo"});

    let (status, s) = server
        .call("GET", &settings, Some(token), Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK, "{s}");
    assert_eq!(
        (s["enabled"].as_bool(), s["canManage"].as_bool()),
        (Some(false), Some(true))
    );
    let (status, _) = server.call("POST", &write, Some(token), fix.clone()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A key the provider turns down, a model it does not know, no key at all: nothing saved.
    let (status, e) = server
        .call(
            "PUT",
            &settings,
            Some(token),
            json!({"provider": "openai", "key": "bad-key"}),
        )
        .await;
    assert_eq!(
        (status, e["error"].as_str()),
        (StatusCode::BAD_GATEWAY, Some("ai_key"))
    );
    let (status, e) = server
        .call(
            "PUT",
            &settings,
            Some(token),
            json!({"provider": "openai", "key": "good-key-1234", "model": "no-such-model"}),
        )
        .await;
    assert_eq!(
        (status, e["error"].as_str()),
        (StatusCode::BAD_GATEWAY, Some("ai_model"))
    );
    let (status, _) = server
        .call("PUT", &settings, Some(token), json!({"provider": "openai"}))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // Members may not change it.
    let (status, _) = server
        .call(
            "PUT",
            &settings,
            Some(member_token),
            json!({"provider": "openai", "key": "good-key-1234"}),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, s) = server
        .call(
            "PUT",
            &settings,
            Some(token),
            json!({"provider": "openai", "key": " good-key-1234 "}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{s}");
    assert_eq!(s["source"], "workspace");
    assert_eq!(s["model"], Provider::OpenAi.default_model());
    assert_eq!(s["keyHint"], "1234");
    assert!(
        s.to_string().find("good-key").is_none(),
        "the key never comes back"
    );

    // Stored sealed, not as text.
    let saved = doctree_db::workspace_ai(&server.db, Uuid::parse_str(workspace).unwrap())
        .await
        .unwrap()
        .unwrap();
    assert!(!saved.key_sealed.windows(8).any(|w| w == b"good-key"));

    // Members use it, and see which AI answers but not the key.
    let (status, s) = server
        .call("GET", &settings, Some(member_token), Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (s["enabled"].as_bool(), s["canManage"].as_bool()),
        (Some(true), Some(false))
    );
    assert!(s.get("keyHint").is_none());
    let req = Request::builder()
        .method("POST")
        .uri(&write)
        .header("authorization", format!("Bearer {member_token}"))
        .header("content-type", "application/json")
        .body(Body::from(fix.to_string()))
        .unwrap();
    let res = server.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let text = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&text[..], b"Hello.");
    assert_eq!(
        seen.lock().unwrap().last().unwrap().0,
        "Bearer good-key-1234"
    );

    // Another model, keeping the saved key.
    let (status, s) = server
        .call(
            "PUT",
            &settings,
            Some(token),
            json!({"provider": "openai", "model": "gpt-6-luna"}),
        )
        .await;
    assert_eq!(
        (status, s["model"].as_str()),
        (StatusCode::OK, Some("gpt-6-luna"))
    );
    // A new provider needs its own key.
    let (status, _) = server
        .call("PUT", &settings, Some(token), json!({"provider": "gemini"}))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, s) = server
        .call("DELETE", &settings, Some(token), Value::Null)
        .await;
    assert_eq!(
        (status, s["enabled"].as_bool()),
        (StatusCode::OK, Some(false))
    );
    let (status, _) = server.call("POST", &write, Some(token), fix).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn updates_sent_back_to_back_are_stored_together_and_acked_in_order() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let user = server.sign_up().await;
    let token = user["access_token"].as_str().unwrap();
    let workspace = user["new_workspace"].as_str().unwrap();
    let mut a = server.socket(workspace, token).await;
    ready(&mut a).await;
    let mut b = server.socket(workspace, token).await;
    ready(&mut b).await;

    // Many new rows, as an import writes them.
    let rows: Vec<(Uuid, yrs::Doc)> = (0..300)
        .map(|_| (Uuid::new_v4(), yrs::Doc::new()))
        .collect();
    // New docs in a batch are created together; one id is someone's private
    // folder (as a row) and is refused, the rest are created.
    let user_id: Uuid = user["user"]["id"].as_str().unwrap().parse().unwrap();
    let workspace_id: Uuid = workspace.parse().unwrap();
    let folder = doctree_server::private::private_folder_id(workspace_id, user_id);
    let mut requests: Vec<Uuid> = rows.iter().map(|(oid, _)| *oid).collect();
    requests.insert(100, folder);
    send(
        &mut a,
        Frame::SyncBatch(SyncBatch {
            requests: requests
                .iter()
                .map(|oid| SyncRequest {
                    oid: oid.as_bytes().to_vec(),
                    kind: CollabKind::Row as i32,
                    state_vector: StateVector::default().encode_v1(),
                })
                .collect(),
        }),
    )
    .await;
    let (mut answered, mut refused) = (0, 0);
    while answered < rows.len() * 2 || refused < 1 {
        // An update and the server's sync request for each new row.
        match next(&mut a).await.unwrap() {
            Frame::Update(_) | Frame::SyncRequest(_) => answered += 1,
            Frame::Notice(_) => refused += 1,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!((answered, refused), (rows.len() * 2, 1));
    let taken: Option<(String,)> =
        doctree_db::sqlx::query_as("SELECT kind::text FROM collab WHERE oid = $1")
            .bind(folder)
            .fetch_optional(&server.db)
            .await
            .unwrap();
    assert!(
        taken.as_ref().is_none_or(|(k,)| k == "folder"),
        "a private folder id became a {taken:?}"
    );
    // Another socket has one of them open.
    let watched = yrs::Doc::new();
    attach(&mut b, rows[7].0, CollabKind::Row, &watched).await;

    let stranger = Uuid::new_v4(); // never attached: refused, the rest go on
    let mut sent = Vec::new();
    for (i, (oid, doc)) in rows.iter().enumerate() {
        let update = {
            let cells = doc.get_or_insert_map("cells");
            let mut txn = doc.transact_mut();
            cells.insert(&mut txn, "name", format!("row {i}"));
            txn.encode_update_v1()
        };
        let target = if i == 150 { stranger } else { *oid };
        send(
            &mut a,
            Frame::Update(Update {
                oid: target.as_bytes().to_vec(),
                kind: CollabKind::Row as i32,
                seq: 0,
                update,
            }),
        )
        .await;
        if i != 150 {
            sent.push(target);
        }
    }

    let mut acked = Vec::new();
    let mut refused = 0;
    let mut last_seq = 0;
    while acked.len() < sent.len() {
        match next(&mut a).await.unwrap() {
            Frame::Ack(ack) => {
                assert!(ack.seq > last_seq, "acks come in order");
                last_seq = ack.seq;
                acked.push(Uuid::from_slice(&ack.oid).unwrap());
            }
            Frame::Notice(n) if n.code == "not_attached" => refused += 1,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(acked, sent);
    assert_eq!(refused, 1);

    // The other socket got the update of the row it has open.
    let Frame::Update(relayed) = next_real(&mut b).await else {
        panic!("expected the relayed update")
    };
    assert_eq!(Uuid::from_slice(&relayed.oid).unwrap(), rows[7].0);
    apply(&watched, &relayed.update);
    let cells = watched.get_or_insert_map("cells");
    let name = cells.get(&watched.transact(), "name").unwrap();
    assert_eq!(name.to_string(&watched.transact()), "row 7");

    // What the server holds, read back fresh. (Not by counting stored updates:
    // other tests compact every doc, which merges them.)
    let mut c = server.socket(workspace, token).await;
    ready(&mut c).await;
    for i in [0usize, 149, 299] {
        let fresh = yrs::Doc::new();
        let state = attach(&mut c, rows[i].0, CollabKind::Row, &fresh).await;
        apply(&fresh, &state);
        let cells = fresh.get_or_insert_map("cells");
        let name = cells.get(&fresh.transact(), "name").unwrap();
        assert_eq!(name.to_string(&fresh.transact()), format!("row {i}"));
    }
}

#[tokio::test]
async fn synced_blocks_go_with_the_pages_that_show_them() {
    use yrs::{
        Map as _, MapPrelim, WriteTxn as _, Xml as _, XmlElementPrelim, XmlFragment as _,
        XmlTextPrelim,
    };
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let ws_id = Uuid::parse_str(workspace).unwrap();
    // A page, a page that is not shared, a synced block, and a synced block nobody opened yet.
    let (page, secret, block, unborn) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );

    let mut a = server.socket(workspace, token).await;
    ready(&mut a).await;
    let folder = yrs::Doc::new();
    apply(
        &folder,
        &attach(&mut a, ws_id, CollabKind::Folder, &folder).await,
    );
    push(&mut a, ws_id, CollabKind::Folder, &folder, |txn| {
        let pages = txn.get_or_insert_map("pages");
        for (id, name) in [(page, "Team"), (secret, "Salaries")] {
            pages.insert(
                txn,
                id.to_string(),
                MapPrelim::from([
                    ("name".to_owned(), yrs::Any::from(name)),
                    ("kind".to_owned(), yrs::Any::from("document")),
                ]),
            );
        }
    })
    .await;
    let paragraph = |txn: &mut yrs::TransactionMut, words: &str| {
        let content = txn.get_or_insert_xml_fragment("content");
        let p = content.push_back(txn, XmlElementPrelim::empty("paragraph"));
        p.push_back(txn, XmlTextPrelim::new(words));
    };
    let block_doc = yrs::Doc::new();
    attach(&mut a, block, CollabKind::Block, &block_doc).await;
    push(&mut a, block, CollabKind::Block, &block_doc, |txn| {
        paragraph(txn, "Office hours: Tuesdays")
    })
    .await;
    let secret_doc = yrs::Doc::new();
    attach(&mut a, secret, CollabKind::Document, &secret_doc).await;
    push(&mut a, secret, CollabKind::Document, &secret_doc, |txn| {
        paragraph(txn, "Everyone's pay")
    })
    .await;
    let page_doc = yrs::Doc::new();
    attach(&mut a, page, CollabKind::Document, &page_doc).await;
    push(&mut a, page, CollabKind::Document, &page_doc, |txn| {
        paragraph(txn, "Welcome.");
        let content = txn.get_or_insert_xml_fragment("content");
        // Another page's id in a synced block's place must give nothing away.
        for id in [block, secret, unborn] {
            let e = content.push_back(txn, XmlElementPrelim::empty("embed"));
            e.insert_attribute(txn, "kind", "synced");
            e.insert_attribute(txn, "ref", id.to_string());
        }
    })
    .await;

    // The API's Markdown has the synced block's content in its place.
    let (status, body) = server
        .call(
            "GET",
            &format!("/api/v1/workspaces/{workspace}/pages/{page}"),
            Some(token),
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["markdown"], "Welcome.\n\nOffice hours: Tuesdays\n");

    // So does the published page; the other page stays out.
    let (_, published) = server
        .call(
            "POST",
            &format!("/api/workspaces/{workspace}/pages/{page}/publish"),
            Some(token),
            Value::Null,
        )
        .await;
    let slug = published["slug"].as_str().unwrap();
    let (_, public) = server
        .call("GET", &format!("/api/public/{slug}"), None, Value::Null)
        .await;
    let synced = public["synced"].as_object().unwrap();
    assert_eq!(synced.keys().collect::<Vec<_>>(), vec![&block.to_string()]);
    assert_eq!(
        synced[&block.to_string()]["content"][0]["content"][0]["text"],
        "Office hours: Tuesdays"
    );

    // A guest of the page opens its synced blocks, and a new one is made as a synced block; never the other page.
    let joined = join(&server, workspace, token, Some(page)).await;
    let mut g = server
        .socket(workspace, joined["access_token"].as_str().unwrap())
        .await;
    ready(&mut g).await;
    for (oid, kind, allowed) in [
        (block, CollabKind::Block, true),
        (unborn, CollabKind::Block, true),
        (secret, CollabKind::Document, false),
        (secret, CollabKind::Block, false),
    ] {
        send(
            &mut g,
            Frame::SyncRequest(SyncRequest {
                oid: oid.as_bytes().to_vec(),
                kind: kind as i32,
                state_vector: vec![0],
            }),
        )
        .await;
        match (next_real(&mut g).await, allowed) {
            (Frame::Update(_), true) => {
                let Frame::SyncRequest(_) = next_real(&mut g).await else {
                    panic!("expected the server's sync request")
                };
            }
            (Frame::Notice(n), false) => {
                assert_eq!(n.code, "forbidden", "{oid}");
                closed_frame(&mut g).await;
            }
            (other, _) => panic!("{oid} {kind:?}: {other:?}"),
        }
    }
    let kinds = doctree_db::collab_kinds(&server.db, &[unborn, secret])
        .await
        .unwrap();
    assert_eq!(
        (kinds[&unborn].1.as_str(), kinds[&secret].1.as_str()),
        ("block", "document")
    );
}

#[tokio::test]
async fn backups_restore_a_workspace_on_a_server_without_it() {
    use std::io::Read as _;
    use yrs::{Map as _, MapPrelim, WriteTxn as _};
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let token = owner["access_token"].as_str().unwrap();
    let owner_id = Uuid::parse_str(owner["user"]["id"].as_str().unwrap()).unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let ws_id = Uuid::parse_str(workspace).unwrap();
    let (page, secret, theirs) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());

    // A page, a picture, the owner's private page, and a member's private page.
    let mut a = server.socket(workspace, token).await;
    ready(&mut a).await;
    let folder = yrs::Doc::new();
    apply(
        &folder,
        &attach(&mut a, ws_id, CollabKind::Folder, &folder).await,
    );
    push(&mut a, ws_id, CollabKind::Folder, &folder, |txn| {
        txn.get_or_insert_map("pages").insert(
            txn,
            page.to_string(),
            MapPrelim::from([
                ("name".to_owned(), yrs::Any::from("Handbook")),
                ("kind".to_owned(), yrs::Any::from("document")),
            ]),
        );
    })
    .await;
    let doc = yrs::Doc::new();
    attach(&mut a, page, CollabKind::Document, &doc).await;
    write_paragraph(&mut a, page, &doc, "Hello from the backup.").await;
    let png = b"\x89PNG\r\n\x1a\n-pretend-pixels".to_vec();
    let (_, _, up) = server
        .raw(
            "POST",
            &format!("/api/workspaces/{workspace}/files"),
            token,
            png.clone(),
        )
        .await;
    let file_id = serde_json::from_slice::<Value>(&up).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let privacy = format!("/api/workspaces/{workspace}/docs/privacy");
    server
        .call(
            "POST",
            &privacy,
            Some(token),
            json!({"docs": [{"oid": secret, "kind": "document"}], "private": true}),
        )
        .await;
    let member = join(&server, workspace, token, None).await;
    let member_token = member["access_token"].as_str().unwrap();
    server
        .call(
            "POST",
            &privacy,
            Some(member_token),
            json!({"docs": [{"oid": theirs, "kind": "document"}], "private": true}),
        )
        .await;

    // Comments by the owner and the member, a saved version, a published page and a reminder.
    let member_id = Uuid::parse_str(member["user"]["id"].as_str().unwrap()).unwrap();
    let member_email = member["user"]["email"].as_str().unwrap().to_owned();
    let thread = Uuid::new_v4();
    let slug = format!("handbook-{}", &Uuid::new_v4().simple().to_string()[..8]);
    for sql in [
        "INSERT INTO comment_thread (id, workspace_id, oid, anchor_start, anchor_end, quote, created_by)
         VALUES ($1, $2, $3, '\\x01', '\\x02', 'Hello', $4)",
        "INSERT INTO comment (id, thread_id, author_id, body, mentions) VALUES (gen_random_uuid(), $1, $4, 'Owner says', ARRAY[$5::uuid])",
        "INSERT INTO comment (id, thread_id, author_id, body) VALUES (gen_random_uuid(), $1, $5, 'Member says')",
        "INSERT INTO collab_version (oid, workspace_id, state) VALUES ($3, $2, '\\x0000')",
        "INSERT INTO published_page (oid, workspace_id, slug, published_by) VALUES ($3, $2, $6, $4)",
        "INSERT INTO reminder (id, workspace_id, user_id, page_id, oid, time_zone, note) VALUES (gen_random_uuid(), $2, $4, $3, $3, 'UTC', 'Read it')",
        "INSERT INTO reminder (id, workspace_id, user_id, page_id, oid, time_zone, note) VALUES (gen_random_uuid(), $2, $5, $3, $3, 'UTC', 'Theirs')",
    ] {
        doctree_db::sqlx::query(sql)
            .bind(thread)
            .bind(ws_id)
            .bind(page)
            .bind(owner_id)
            .bind(member_id)
            .bind(&slug)
            .execute(&server.db)
            .await
            .unwrap();
    }

    // A group with the member, and the page restricted to it.
    let v1 = format!("/api/v1/workspaces/{workspace}");
    let (status, group) = server
        .call(
            "POST",
            &format!("{v1}/groups"),
            Some(token),
            json!({"name": "Editors", "members": [member_email]}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{group}");
    let group_id = Uuid::parse_str(group["id"].as_str().unwrap()).unwrap();
    let (status, got) = server
        .call(
            "PUT",
            &format!("{v1}/pages/{page}/permissions"),
            Some(token),
            json!({"restricted": true, "inherit": true, "access": [{"group_id": group_id, "level": "edit"}]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");

    // Only the owner makes backups; theirs has everything but the member's private page.
    let backup = format!("/api/v1/workspaces/{workspace}/backup");
    assert_eq!(
        server.raw("GET", &backup, member_token, vec![]).await.0,
        StatusCode::FORBIDDEN
    );
    let (status, ct, zip_bytes) = server.raw("GET", &backup, token, vec![]).await;
    assert_eq!((status, ct.as_str()), (StatusCode::OK, "application/zip"));
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes.clone())).unwrap();
    let mut manifest = String::new();
    archive
        .by_name("manifest.json")
        .unwrap()
        .read_to_string(&mut manifest)
        .unwrap();
    let manifest: Value = serde_json::from_str(&manifest).unwrap();
    let oids: Vec<&str> = manifest["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["oid"].as_str().unwrap())
        .collect();
    assert!(
        oids.contains(&workspace)
            && oids.contains(&page.to_string().as_str())
            && oids.contains(&secret.to_string().as_str())
    );
    assert!(
        !oids.contains(&theirs.to_string().as_str()),
        "another member's private page"
    );
    assert_eq!(manifest["files"][0]["id"], file_id.as_str());

    // Not where it still is.
    let restore = "/api/v1/workspaces/restore";
    let (status, _, body) = server.raw("POST", restore, token, zip_bytes.clone()).await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "{}",
        String::from_utf8_lossy(&body)
    );
    assert_eq!(
        server
            .raw("POST", restore, token, b"not a zip".to_vec())
            .await
            .0,
        StatusCode::BAD_REQUEST
    );

    // The database is lost; the backup brings it back, pages, picture and private page alike.
    let lose = |s: &Server| {
        let db = s.db.clone();
        async move {
            doctree_db::sqlx::query("DELETE FROM workspace WHERE id = $1")
                .bind(ws_id)
                .execute(&db)
                .await
                .unwrap()
        }
    };
    lose(&server).await;
    let (status, _, body) = server.raw("POST", restore, token, zip_bytes.clone()).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&body)
    );
    let restored: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        (
            restored["workspace_id"].as_str(),
            restored["private_left_out"].as_u64()
        ),
        (Some(workspace), Some(0))
    );
    let (status, got) = server
        .call(
            "GET",
            &format!("/api/v1/workspaces/{workspace}/pages/{page}"),
            Some(token),
            Value::Null,
        )
        .await;
    assert_eq!(
        (status, got["markdown"].as_str()),
        (StatusCode::OK, Some("Hello from the backup.\n"))
    );
    let (_, ct, bytes) = server
        .raw(
            "GET",
            &format!("/api/workspaces/{workspace}/files/{file_id}"),
            token,
            vec![],
        )
        .await;
    assert_eq!((ct.as_str(), bytes), ("image/png", png));
    let head = doctree_db::collab_head(&server.db, secret)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(head.owner_id, Some(owner_id));
    // Comments (the owner's still theirs; the member's without an author until they are back),
    // the version, the published page and the owner's reminder. Nobody else is a member.
    assert_eq!(
        restored["records"],
        json!({"comments": 2, "versions": 1, "published": 1, "published_left_out": 0, "reminders": 1,
               "restricted": 1, "groups": 1})
    );
    // The page is restricted still: to its group (back, but empty) and the owner.
    let head = doctree_db::collab_head(&server.db, page)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(head.scope_id, Some(page));
    assert!(doctree_db::scope_inherits(&server.db, page).await.unwrap());
    let entries: Vec<(Option<Uuid>, Option<Uuid>, String)> = doctree_db::sqlx::query_as(
        "SELECT user_id, group_id, level::text FROM scope_access WHERE scope_id = $1
         ORDER BY group_id NULLS LAST",
    )
    .bind(page)
    .fetch_all(&server.db)
    .await
    .unwrap();
    assert_eq!(
        entries,
        vec![
            (None, Some(group_id), "edit".into()),
            (Some(owner_id), None, "edit".into()),
        ]
    );
    let in_groups: i64 = doctree_db::sqlx::query_scalar(
        "SELECT count(*) FROM group_member gm JOIN user_group g ON g.id = gm.group_id
         WHERE g.workspace_id = $1",
    )
    .bind(ws_id)
    .fetch_one(&server.db)
    .await
    .unwrap();
    assert_eq!(in_groups, 0);
    assert_eq!(
        restored["former_members"],
        json!([{"email": member_email, "name": member["user"]["name"], "role": "member"}])
    );
    let authors: Vec<(String, Option<Uuid>, Vec<Uuid>)> = doctree_db::sqlx::query_as(
        "SELECT body, author_id, mentions FROM comment WHERE thread_id = $1 ORDER BY body",
    )
    .bind(thread)
    .fetch_all(&server.db)
    .await
    .unwrap();
    assert_eq!(
        authors,
        vec![
            ("Member says".into(), None, vec![]),
            ("Owner says".into(), Some(owner_id), vec![member_id]),
        ]
    );
    let members: i64 = doctree_db::sqlx::query_scalar(
        "SELECT count(*) FROM workspace_member WHERE workspace_id = $1",
    )
    .bind(ws_id)
    .fetch_one(&server.db)
    .await
    .unwrap();
    assert_eq!(members, 1);
    let (status, _) = server
        .call("GET", &format!("/api/public/{slug}"), None, Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK, "the page is published again");

    // Someone else restoring it does not get the owner's private pages.
    lose(&server).await;
    let other = server.sign_up().await;
    let (status, _, body) = server
        .raw(
            "POST",
            restore,
            other["access_token"].as_str().unwrap(),
            zip_bytes,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let restored: Value = serde_json::from_slice(&body).unwrap();
    assert!(restored["private_left_out"].as_u64().unwrap() >= 1);
    assert!(
        doctree_db::collab_head(&server.db, secret)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn the_audit_log_tells_owners_who_did_what() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let tokens = format!("/api/workspaces/{workspace}/api-tokens");
    let (status, made) = server
        .call(
            "POST",
            &tokens,
            Some(token),
            json!({"name": "CI", "kind": "bot", "access": "write"}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let secret = made["token"].as_str().unwrap().to_owned();
    let id = made["id"].as_str().unwrap();
    server
        .call(
            "DELETE",
            &format!("{tokens}/{id}"),
            Some(token),
            Value::Null,
        )
        .await;
    let member = join(&server, workspace, token, None).await;
    let page = Uuid::new_v4();
    server
        .call(
            "POST",
            &format!("/api/workspaces/{workspace}/docs/privacy"),
            Some(token),
            json!({"docs": [{"oid": page, "kind": "document"}], "private": true}),
        )
        .await;

    let audit = format!("/api/v1/workspaces/{workspace}/audit");
    let (status, log) = server.call("GET", &audit, Some(token), Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{log}");
    let actions: Vec<&str> = log["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap())
        .collect();
    assert_eq!(
        actions,
        [
            "page.privacy_changed",
            "member.joined",
            "member.invited",
            "token.deleted",
            "token.created"
        ],
    );
    let created = &log["events"][4];
    assert_eq!(
        (
            created["detail"]["name"].as_str(),
            created["actor"]["id"].as_str()
        ),
        (Some("CI"), owner["user"]["id"].as_str())
    );
    assert!(
        !log.to_string().contains(&secret[3..]),
        "never the token itself"
    );
    assert_eq!(log["events"][1]["actor"]["id"], member["user"]["id"]);

    // Filtered, and a page at a time.
    let (_, only) = server
        .call(
            "GET",
            &format!("{audit}?action=token"),
            Some(token),
            Value::Null,
        )
        .await;
    assert_eq!(only["events"].as_array().unwrap().len(), 2);
    let (_, first) = server
        .call("GET", &format!("{audit}?limit=2"), Some(token), Value::Null)
        .await;
    let before = first["next_before"].as_i64().unwrap();
    let (_, rest) = server
        .call(
            "GET",
            &format!("{audit}?limit=10&before={before}"),
            Some(token),
            Value::Null,
        )
        .await;
    assert_eq!(rest["events"][0]["action"], "member.invited");
    assert!(rest["next_before"].is_null());

    // Owners only.
    let (status, _) = server
        .call("GET", &audit, member["access_token"].as_str(), Value::Null)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// A web server that keeps what is POSTed to it: (event header, signature header, body).
async fn hook_receiver() -> (
    String,
    tokio::sync::mpsc::UnboundedReceiver<(String, String, String)>,
) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let app = axum::Router::new().route(
        "/hook",
        axum::routing::post(move |headers: axum::http::HeaderMap, body: String| {
            let tx = tx.clone();
            async move {
                let h = |n: &str| {
                    headers
                        .get(n)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_owned()
                };
                let _ = tx.send((h("doctree-event"), h("doctree-signature"), body));
                StatusCode::NO_CONTENT
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}/hook"), rx)
}

/// The next delivery of `event`, skipping others: its signature header, body, and body as JSON.
async fn next_hook(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<(String, String, String)>,
    event: &str,
) -> (String, String, Value) {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let (name, signature, body) = rx.recv().await.unwrap();
            if name == event {
                let json = serde_json::from_str(&body).unwrap();
                return (signature, body, json);
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {event} delivery"))
}

#[tokio::test]
async fn webhooks_send_signed_events() {
    let Some(server) = start_tweaked(|s| {
        let s = s.with_webhook_settings(doctree_server::webhooks::Settings {
            allow_private: true,
            debounce: Duration::from_millis(200),
        });
        doctree_server::webhooks::spawn(s.clone());
        s
    })
    .await
    else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let (url, mut rx) = hook_receiver().await;
    let owner = server.sign_up().await;
    let token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let hooks = format!("/api/v1/workspaces/{workspace}/webhooks");

    let (status, _) = server
        .call("POST", &hooks, Some(token), json!({"url": "ftp://x.test/"}))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = server
        .call(
            "POST",
            &hooks,
            Some(token),
            json!({"url": url, "events": ["nope"]}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, made) = server
        .call("POST", &hooks, Some(token), json!({"url": url}))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let secret = made["secret"].as_str().unwrap().to_owned();
    let id = made["id"].as_str().unwrap().to_owned();
    let (_, list) = server.call("GET", &hooks, Some(token), Value::Null).await;
    assert!(
        !list.to_string().contains(&secret),
        "the secret is shown once"
    );

    // A ping, signed.
    let (status, _) = server
        .call(
            "POST",
            &format!("{hooks}/{id}/test"),
            Some(token),
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let (signature, body, ping) = next_hook(&mut rx, "webhook.ping").await;
    assert_eq!(ping["workspace_id"], workspace);
    let (t, v1) = signature.split_once(',').unwrap();
    let (t, v1) = (
        t.strip_prefix("t=").unwrap(),
        v1.strip_prefix("v1=").unwrap(),
    );
    assert_eq!(
        doctree_server::webhooks::sign(&secret, &format!("{t}.{body}")),
        v1
    );
    assert_ne!(
        doctree_server::webhooks::sign("whsec_wrong", &format!("{t}.{body}")),
        v1
    );

    // Audit events go out too (an API token was made).
    server
        .call(
            "POST",
            &format!("/api/workspaces/{workspace}/api-tokens"),
            Some(token),
            json!({"name": "CI", "kind": "personal", "access": "read"}),
        )
        .await;
    let (_, _, made_token) = next_hook(&mut rx, "token.created").await;
    assert_eq!(made_token["data"]["detail"]["name"], "CI");
    assert_eq!(made_token["data"]["actor"], owner["user"]["id"]);

    // Edits to shared pages are told; to private ones, not.
    let (page, secret_page) = (Uuid::new_v4(), Uuid::new_v4());
    server
        .call(
            "POST",
            &format!("/api/workspaces/{workspace}/docs/privacy"),
            Some(token),
            json!({"docs": [{"oid": secret_page, "kind": "document"}], "private": true}),
        )
        .await;
    let mut a = server.socket(workspace, token).await;
    ready(&mut a).await;
    let hidden = yrs::Doc::new();
    attach(&mut a, secret_page, CollabKind::Document, &hidden).await;
    write_paragraph(&mut a, secret_page, &hidden, "Nobody else's business.").await;
    let doc = yrs::Doc::new();
    attach(&mut a, page, CollabKind::Document, &doc).await;
    write_paragraph(&mut a, page, &doc, "Hello, webhooks.").await;
    let mut seen = Vec::new();
    let found = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let (name, _, body) = rx.recv().await.unwrap();
            if name == "content.changed" {
                let v: Value = serde_json::from_str(&body).unwrap();
                seen.push(v["data"]["doc"].as_str().unwrap().to_owned());
                if v["data"]["doc"] == page.to_string() {
                    return v;
                }
            }
        }
    })
    .await
    .expect("a content.changed for the page");
    assert_eq!(
        (
            found["data"]["kind"].as_str(),
            found["data"]["by"][0].as_str()
        ),
        (Some("document"), owner["user"]["id"].as_str())
    );
    // Both were edited before the same gathering; give a late one a moment anyway.
    tokio::time::sleep(Duration::from_millis(600)).await;
    while let Ok((name, _, body)) = rx.try_recv() {
        if name == "content.changed" {
            seen.push(
                serde_json::from_str::<Value>(&body).unwrap()["data"]["doc"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            );
        }
    }
    assert!(
        !seen.contains(&secret_page.to_string()),
        "a private page's edits stay private"
    );

    // A webhook that fails is tried again later, and says why.
    let (status, _) = server
        .call(
            "PATCH",
            &format!("{hooks}/{id}"),
            Some(token),
            json!({"url": "http://127.0.0.1:9/hook"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    server
        .call(
            "POST",
            &format!("{hooks}/{id}/test"),
            Some(token),
            Value::Null,
        )
        .await;
    let failed = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let (_, list) = server
                .call(
                    "GET",
                    &format!("{hooks}/{id}/deliveries"),
                    Some(token),
                    Value::Null,
                )
                .await;
            if let Some(d) = list
                .as_array()
                .unwrap()
                .iter()
                .find(|d| d["state"] == "retrying" && d["event"] == "webhook.ping")
            {
                return d.clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("a delivery to retry");
    assert_eq!(failed["event"], "webhook.ping");
    assert!(failed["error"].as_str().is_some_and(|e| !e.is_empty()));

    // Owners only; deleting it stops it.
    let member = join(&server, workspace, token, None).await;
    let (status, _) = server
        .call("GET", &hooks, member["access_token"].as_str(), Value::Null)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = server
        .call("DELETE", &format!("{hooks}/{id}"), Some(token), Value::Null)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, list) = server.call("GET", &hooks, Some(token), Value::Null).await;
    assert_eq!(list, json!([]));
}

#[tokio::test]
async fn synced_blocks_made_on_a_private_page_are_private() {
    use yrs::{Xml as _, XmlElementPrelim, XmlFragment as _};
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let owner_token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let email = new_email("synced");
    let mark = server.sent();
    server
        .call(
            "POST",
            &format!("/api/workspaces/{workspace}/invites"),
            Some(owner_token),
            json!({"email": email}),
        )
        .await;
    let token = server.token_from_email(mark, &email, "/#/invite/").await;
    let (_, joined) = server
        .call("POST", "/api/invites/accept", None, json!({"token": token}))
        .await;
    let member_token = joined["access_token"].as_str().unwrap();

    // A private page and a shared one; a block made on each, and the shared
    // one's block shown on the private page too.
    let (private, shared) = (Uuid::new_v4(), Uuid::new_v4());
    let (mine, ours) = (Uuid::new_v4(), Uuid::new_v4());
    let privacy = |page: Uuid, private: bool| {
        let server = &server;
        async move {
            let (status, _) = server
                .call(
                    "POST",
                    &format!("/api/workspaces/{workspace}/docs/privacy"),
                    Some(owner_token),
                    json!({"docs": [{"oid": page, "kind": "document"}], "private": private}),
                )
                .await;
            assert_eq!(status, 200);
        }
    };
    privacy(private, true).await;
    let mut a = server.socket(workspace, owner_token).await;
    ready(&mut a).await;
    let show = |blocks: Vec<Uuid>| {
        move |txn: &mut yrs::TransactionMut| {
            use yrs::WriteTxn as _;
            let content = txn.get_or_insert_xml_fragment("content");
            for id in blocks {
                let e = content.push_back(txn, XmlElementPrelim::empty("embed"));
                e.insert_attribute(txn, "kind", "synced");
                e.insert_attribute(txn, "ref", id.to_string());
            }
        }
    };
    let shared_doc = yrs::Doc::new();
    attach(&mut a, shared, CollabKind::Document, &shared_doc).await;
    push(
        &mut a,
        shared,
        CollabKind::Document,
        &shared_doc,
        show(vec![ours]),
    )
    .await;
    attach(&mut a, ours, CollabKind::Block, &yrs::Doc::new()).await;
    let private_doc = yrs::Doc::new();
    attach(&mut a, private, CollabKind::Document, &private_doc).await;
    push(
        &mut a,
        private,
        CollabKind::Document,
        &private_doc,
        show(vec![mine, ours]),
    )
    .await;

    // The member cannot open the private page's block, made or not yet; the shared one's stays open.
    let opens = |oid: Uuid| {
        let server = &server;
        async move {
            let mut b = server.socket(workspace, member_token).await;
            ready(&mut b).await;
            send(
                &mut b,
                Frame::SyncRequest(SyncRequest {
                    oid: oid.as_bytes().to_vec(),
                    kind: CollabKind::Block as i32,
                    state_vector: vec![0],
                }),
            )
            .await;
            match next_real(&mut b).await {
                Frame::Notice(n) if n.code == "forbidden" => false,
                Frame::Update(_) => true,
                other => panic!("unexpected {other:?}"),
            }
        }
    };
    assert!(!opens(mine).await, "the private page's block");
    assert!(opens(ours).await, "the shared page's block");
    // The owner still opens their own.
    attach(&mut a, mine, CollabKind::Block, &yrs::Doc::new()).await;

    // Shared again, its block opens for everyone; private again, it closes.
    privacy(private, false).await;
    assert!(opens(mine).await);
    privacy(private, true).await;
    assert!(!opens(mine).await);
    assert!(opens(ours).await);
}

#[tokio::test]
async fn admins_manage_the_workspace_and_only_the_owner_makes_them() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let token = owner["access_token"].as_str().unwrap();
    let owner_id = owner["user"]["id"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let member = join(&server, workspace, token, None).await;
    let member_token = member["access_token"].as_str().unwrap();
    let member_id = member["user"]["id"].as_str().unwrap();
    let other = join(&server, workspace, token, None).await;
    let other_id = other["user"]["id"].as_str().unwrap();
    let audit = format!("/api/v1/workspaces/{workspace}/audit");
    let role_of = |id: &str| format!("/api/v1/workspaces/{workspace}/members/{id}");

    // A member manages nothing, and does not make themselves an admin.
    assert_eq!(
        server
            .call("GET", &audit, Some(member_token), Value::Null)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        server
            .call(
                "PATCH",
                &role_of(member_id),
                Some(member_token),
                json!({"role": "admin"})
            )
            .await
            .0,
        StatusCode::FORBIDDEN
    );

    // The owner makes them an admin; then they see the audit log, invite and back up.
    let (status, changed) = server
        .call(
            "PATCH",
            &role_of(member_id),
            Some(token),
            json!({"role": "admin"}),
        )
        .await;
    assert_eq!(
        (status, changed["role"].as_str()),
        (StatusCode::OK, Some("admin")),
        "{changed}"
    );
    let (status, log) = server
        .call("GET", &audit, Some(member_token), Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK, "{log}");
    assert_eq!(log["events"][0]["action"], "member.role_changed");
    assert_eq!(log["events"][0]["detail"]["to"], "admin");
    let invited = join(&server, workspace, member_token, None).await;
    assert!(invited["access_token"].is_string());
    let backup = format!("/api/v1/workspaces/{workspace}/backup");
    assert_eq!(
        server.raw("GET", &backup, member_token, vec![]).await.0,
        StatusCode::OK
    );

    // An admin does not make admins; the owner stays the owner; roles are admin or member.
    assert_eq!(
        server
            .call(
                "PATCH",
                &role_of(other_id),
                Some(member_token),
                json!({"role": "admin"})
            )
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    for (id, role) in [
        (owner_id, "member"),
        (other_id, "owner"),
        (other_id, "guest"),
    ] {
        assert_eq!(
            server
                .call("PATCH", &role_of(id), Some(token), json!({"role": role}))
                .await
                .0,
            StatusCode::BAD_REQUEST,
            "{id} {role}"
        );
    }

    // A new invitation does not take an admin's role away.
    let (status, _) = server
        .call(
            "POST",
            &format!("/api/workspaces/{workspace}/invites"),
            Some(token),
            json!({"email": member["user"]["email"]}),
        )
        .await;
    assert!(status.is_client_error() || status.is_success());
    let roles = |s: &Server| {
        let db = s.db.clone();
        let id = Uuid::parse_str(member_id).unwrap();
        let ws = Uuid::parse_str(workspace).unwrap();
        async move {
            doctree_db::sqlx::query_scalar::<_, String>(
                "SELECT role::text FROM workspace_member WHERE user_id = $1 AND workspace_id = $2",
            )
            .bind(id)
            .bind(ws)
            .fetch_one(&db)
            .await
            .unwrap()
        }
    };
    assert_eq!(roles(&server).await, "admin");

    // Made a member again, they manage nothing.
    let (status, _) = server
        .call(
            "PATCH",
            &role_of(member_id),
            Some(token),
            json!({"role": "member"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        server
            .call("GET", &audit, Some(member_token), Value::Null)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn groups_are_managed_by_admins_and_hold_members_only() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let member = join(&server, workspace, token, None).await;
    let member_token = member["access_token"].as_str().unwrap();
    let member_id = member["user"]["id"].as_str().unwrap();
    let member_email = member["user"]["email"].as_str().unwrap();
    let guest = server.sign_up().await;
    let guest_id = guest["user"]["id"].as_str().unwrap();
    doctree_db::upsert_member(
        &server.db,
        Uuid::parse_str(workspace).unwrap(),
        Uuid::parse_str(guest_id).unwrap(),
        "guest",
    )
    .await
    .unwrap();
    let groups = format!("/api/v1/workspaces/{workspace}/groups");

    // The owner makes one, with a member by email; the name is unique, in any case.
    let (status, made) = server
        .call(
            "POST",
            &groups,
            Some(token),
            json!({"name": "Finance", "members": [member_email]}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let id = made["id"].as_str().unwrap().to_owned();
    assert_eq!(made["members"][0]["user_id"], member_id);
    for (body, want) in [
        (json!({"name": "finance"}), StatusCode::CONFLICT),
        (json!({"name": "  "}), StatusCode::BAD_REQUEST),
        (
            json!({"name": "Ops", "members": ["nobody@example.test"]}),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        assert_eq!(
            server
                .call("POST", &groups, Some(token), body.clone())
                .await
                .0,
            want,
            "{body}"
        );
    }

    // Members see groups but do not change them; guests see nothing.
    let (status, list) = server
        .call("GET", &groups, Some(member_token), Value::Null)
        .await;
    assert_eq!(
        (status, list["groups"][0]["name"].as_str()),
        (StatusCode::OK, Some("Finance"))
    );
    assert_eq!(
        server
            .call("POST", &groups, Some(member_token), json!({"name": "Mine"}))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        server
            .call("GET", &groups, guest["access_token"].as_str(), Value::Null)
            .await
            .0,
        StatusCode::FORBIDDEN
    );

    // Guests are not put in groups; members come and go.
    let one = format!("{groups}/{id}");
    assert_eq!(
        server
            .call(
                "PUT",
                &format!("{one}/members/{guest_id}"),
                Some(token),
                Value::Null
            )
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    let (status, after) = server
        .call(
            "DELETE",
            &format!("{one}/members/{member_id}"),
            Some(token),
            Value::Null,
        )
        .await;
    assert_eq!(
        (status, after["members"].as_array().unwrap().len()),
        (StatusCode::OK, 0)
    );
    let (status, after) = server
        .call(
            "PUT",
            &format!("{one}/members/{member_id}"),
            Some(token),
            Value::Null,
        )
        .await;
    assert_eq!(
        (status, after["members"].as_array().unwrap().len()),
        (StatusCode::OK, 1)
    );

    // An admin renames and deletes it.
    server
        .call(
            "PATCH",
            &format!("/api/v1/workspaces/{workspace}/members/{member_id}"),
            Some(token),
            json!({"role": "admin"}),
        )
        .await;
    let (status, renamed) = server
        .call("PATCH", &one, Some(member_token), json!({"name": "Money"}))
        .await;
    assert_eq!(
        (status, renamed["name"].as_str()),
        (StatusCode::OK, Some("Money"))
    );
    assert_eq!(
        server
            .call("DELETE", &one, Some(member_token), Value::Null)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    let (_, list) = server.call("GET", &groups, Some(token), Value::Null).await;
    assert_eq!(list["groups"], json!([]));

    // Each step is in the audit log.
    let (_, log) = server
        .call(
            "GET",
            &format!("/api/v1/workspaces/{workspace}/audit?action=group"),
            Some(token),
            Value::Null,
        )
        .await;
    let actions: Vec<&str> = log["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap())
        .collect();
    assert_eq!(
        actions,
        [
            "group.deleted",
            "group.renamed",
            "group.member_added",
            "group.member_removed",
            "group.created"
        ]
    );
}

#[tokio::test]
async fn restricted_pages_open_only_to_their_list() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let inside = join(&server, workspace, token, None).await;
    let in_token = inside["access_token"].as_str().unwrap();
    let in_id = inside["user"]["id"].as_str().unwrap();
    let outside = join(&server, workspace, token, None).await;
    let out_token = outside["access_token"].as_str().unwrap();
    let v1 = format!("/api/v1/workspaces/{workspace}");
    let pages = format!("{v1}/pages");
    let ids = |tree: &Value| -> Vec<String> {
        tree["pages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap().to_owned())
            .collect()
    };

    // A page with a child, in the shared tree.
    let (_, tree) = server.call("GET", &pages, Some(token), Value::Null).await;
    let general = tree["pages"][0]["id"].as_str().unwrap().to_owned();
    let (status, budget) = server
        .call(
            "POST",
            &pages,
            Some(token),
            json!({"parent_id": general, "name": "Budget", "markdown": "zanzibar numbers\n"}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{budget}");
    let budget = budget["id"].as_str().unwrap().to_owned();
    let budget_id = Uuid::parse_str(&budget).unwrap();
    let (_, q1) = server
        .call(
            "POST",
            &pages,
            Some(token),
            json!({"parent_id": budget, "name": "Q1", "markdown": "first quarter\n"}),
        )
        .await;
    let q1 = q1["id"].as_str().unwrap().to_owned();

    // A group holding one member; the page restricted to it, to view.
    let (status, group) = server
        .call(
            "POST",
            &format!("{v1}/groups"),
            Some(token),
            json!({"name": "Finance", "members": [inside["user"]["email"]]}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{group}");
    let group = group["id"].as_str().unwrap().to_owned();
    let perms = format!("{pages}/{budget}/permissions");
    let (status, got) = server
        .call(
            "PUT",
            &perms,
            Some(token),
            json!({"restricted": true, "access": [{"group_id": group, "level": "view"}]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(got["restricted"], true);
    assert_eq!(got["access"].as_array().unwrap().len(), 2, "{got}"); // the group, and the owner

    // The owner and the group's member see it and its child, where it was; the other member does not.
    let (_, tree) = server.call("GET", &pages, Some(token), Value::Null).await;
    let at = |tree: &Value, id: &str| {
        tree["pages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id)
            .cloned()
            .unwrap_or(Value::Null)
    };
    assert_eq!(at(&tree, &budget)["parent_id"], general.as_str());
    assert_eq!(at(&tree, &budget)["restricted"], true);
    assert_eq!(at(&tree, &q1)["parent_id"], budget.as_str());
    let (_, tree) = server
        .call("GET", &pages, Some(in_token), Value::Null)
        .await;
    assert_eq!(at(&tree, &q1)["access"], "view");
    let (_, tree) = server
        .call("GET", &pages, Some(out_token), Value::Null)
        .await;
    assert!(!ids(&tree).contains(&budget) && !ids(&tree).contains(&q1));
    for page in [&budget, &q1] {
        let (status, _) = server
            .call(
                "GET",
                &format!("{pages}/{page}"),
                Some(out_token),
                Value::Null,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    let (status, got) = server
        .call(
            "GET",
            &format!("{pages}/{budget}"),
            Some(in_token),
            Value::Null,
        )
        .await;
    assert_eq!(
        (status, got["markdown"].as_str()),
        (StatusCode::OK, Some("zanzibar numbers\n"))
    );

    // A viewer neither edits, comments, nor changes the list.
    let (status, body) = server
        .call(
            "PUT",
            &format!("{pages}/{budget}/content"),
            Some(in_token),
            json!({"markdown": "mine\n"}),
        )
        .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::FORBIDDEN, Some("view_only")),
        "{body}"
    );
    let comments = format!("/api/workspaces/{workspace}/docs/{budget}/comments");
    let comment = json!({"anchorStart": "0a", "anchorEnd": "0c", "quote": "z", "body": "Hi"});
    let (status, _) = server
        .call("POST", &comments, Some(in_token), comment.clone())
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = server
        .call("GET", &comments, Some(in_token), Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = server
        .call("GET", &comments, Some(out_token), Value::Null)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = server
        .call("PUT", &perms, Some(in_token), json!({"restricted": false}))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Over the socket: the outsider is refused; the viewer reads, and is told it is read-only.
    let request = |oid: Uuid| {
        Frame::SyncRequest(SyncRequest {
            oid: oid.as_bytes().to_vec(),
            kind: CollabKind::Document as i32,
            state_vector: vec![0],
        })
    };
    let mut b = server.socket(workspace, out_token).await;
    ready(&mut b).await;
    send(&mut b, request(budget_id)).await;
    let Frame::Notice(n) = next_real(&mut b).await else {
        panic!("expected a refusal")
    };
    assert_eq!(n.code, "forbidden");
    let mut a = server.socket(workspace, in_token).await;
    ready(&mut a).await;
    send(&mut a, request(budget_id)).await;
    let Frame::AccessChanged(c) = next_real(&mut a).await else {
        panic!("expected read-only first")
    };
    assert_eq!((c.can_read, c.can_write), (true, false));
    let Frame::Update(_) = next_real(&mut a).await else {
        panic!("expected the page")
    };
    let Frame::SyncRequest(_) = next_real(&mut a).await else {
        panic!("expected the server's sync request")
    };
    let doc = yrs::Doc::new();
    let update = {
        let map = doc.get_or_insert_map("x");
        let mut txn = doc.transact_mut();
        map.insert(&mut txn, "k", "v");
        txn.encode_update_v1()
    };
    send(
        &mut a,
        Frame::Update(Update {
            oid: budget_id.as_bytes().to_vec(),
            kind: CollabKind::Document as i32,
            seq: 0,
            update,
        }),
    )
    .await;
    let Frame::Notice(n) = next_real(&mut a).await else {
        panic!("expected a refusal")
    };
    assert_eq!(n.code, "read_only");

    // Raised to comment: the open page says it is still read-only (no change), and comments go in.
    server
        .call(
            "PUT",
            &perms,
            Some(token),
            json!({"restricted": true, "access": [{"group_id": group, "level": "comment"}]}),
        )
        .await;
    let (status, body) = server
        .call("POST", &comments, Some(in_token), comment.clone())
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Raised to edit: the open page becomes writable, live.
    server
        .call(
            "PUT",
            &perms,
            Some(token),
            json!({"restricted": true, "access": [{"group_id": group, "level": "edit"}]}),
        )
        .await;
    let c = loop {
        if let Frame::AccessChanged(c) = next_real(&mut a).await {
            break c;
        }
    };
    assert_eq!((c.can_read, c.can_write), (true, true));

    // Out of the group: the open page closes for them, live.
    let (status, _) = server
        .call(
            "DELETE",
            &format!("{v1}/groups/{group}/members/{in_id}"),
            Some(token),
            Value::Null,
        )
        .await;
    assert!(status.is_success());
    let c = loop {
        if let Frame::AccessChanged(c) = next_real(&mut a).await {
            break c;
        }
    };
    assert_eq!(
        (c.oid.as_slice(), c.can_read),
        (budget_id.as_bytes().as_slice(), false)
    );

    // Search finds it for the owner only.
    compact_and_index(&server).await;
    let search = |t: &str| {
        let t = t.to_owned();
        let server = &server;
        async move {
            let (_, body) = server
                .call(
                    "GET",
                    &format!("/api/workspaces/{workspace}/search?q=zanzibar"),
                    Some(&t),
                    Value::Null,
                )
                .await;
            body["hits"].as_array().unwrap().len()
        }
    };
    assert_eq!(search(token).await, 1);
    assert_eq!(search(out_token).await, 0);

    // Opened to everyone again: back where it was, for all.
    let (status, got) = server
        .call("PUT", &perms, Some(token), json!({"restricted": false}))
        .await;
    assert_eq!(
        (status, got["restricted"].as_bool()),
        (StatusCode::OK, Some(false)),
        "{got}"
    );
    let (_, tree) = server
        .call("GET", &pages, Some(out_token), Value::Null)
        .await;
    assert_eq!(at(&tree, &budget)["parent_id"], general.as_str());
    assert_eq!(at(&tree, &q1)["parent_id"], budget.as_str());
    assert_eq!(at(&tree, &q1)["access"], "edit");
    let (status, _) = server
        .call(
            "GET",
            &format!("{pages}/{q1}"),
            Some(out_token),
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, tree) = server.call("GET", &pages, Some(token), Value::Null).await;
    assert_eq!(ids(&tree).iter().filter(|i| **i == budget).count(), 1);

    // Restricted once more (a new folder doc: the first is deleted).
    let (status, got) = server
        .call(
            "PUT",
            &perms,
            Some(token),
            json!({"restricted": true, "access": [{"group_id": group, "level": "view"}]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    let (status, _) = server
        .call(
            "GET",
            &format!("{pages}/{q1}"),
            Some(out_token),
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn restricted_pages_hold_their_rows_nest_and_show_to_admins() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let member = join(&server, workspace, token, None).await;
    let m_token = member["access_token"].as_str().unwrap();
    let admin = join(&server, workspace, token, None).await;
    let a_token = admin["access_token"].as_str().unwrap();
    let v1 = format!("/api/v1/workspaces/{workspace}");
    let pages = format!("{v1}/pages");
    let (status, _) = server
        .call(
            "PATCH",
            &format!("{v1}/members/{}", admin["user"]["id"].as_str().unwrap()),
            Some(token),
            json!({"role": "admin"}),
        )
        .await;
    assert!(status.is_success());
    let make = |parent: Option<String>, name: &str, kind: &str| {
        let body = json!({"parent_id": parent, "name": name, "kind": kind});
        let pages = pages.clone();
        let server = &server;
        async move {
            let (status, made) = server.call("POST", &pages, Some(token), body).await;
            assert_eq!(status, StatusCode::CREATED, "{made}");
            made["id"].as_str().unwrap().to_owned()
        }
    };
    let team = make(None, "Team", "document").await;
    let tasks = make(Some(team.clone()), "Tasks", "database").await;
    let plan = make(Some(team.clone()), "Plan", "document").await;
    let rows = format!("{v1}/databases/{tasks}/rows");
    let (status, before) = server
        .call(
            "POST",
            &rows,
            Some(token),
            json!({"cells": {"Name": "Hire"}}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{before}");
    let before = before["rows"][0]["id"]
        .as_str()
        .unwrap_or_else(|| before["id"].as_str().unwrap())
        .to_owned();

    // Team is the owner's alone (and the admins'); Plan, under it, is the member's too.
    let (status, got) = server
        .call(
            "PUT",
            &format!("{pages}/{team}/permissions"),
            Some(token),
            json!({"restricted": true, "access": []}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    let (status, got) = server
        .call(
            "PUT",
            &format!("{pages}/{plan}/permissions"),
            Some(token),
            json!({"restricted": true, "access": [{"email": member["user"]["email"], "level": "edit"}]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    let (_, after) = server
        .call(
            "POST",
            &rows,
            Some(token),
            json!({"cells": {"Name": "Train"}}),
        )
        .await;
    let after = after["rows"][0]["id"]
        .as_str()
        .unwrap_or_else(|| after["id"].as_str().unwrap())
        .to_owned();

    // The member: no database, no rows made before or after; Plan at the top of their tree.
    let (status, _) = server.call("GET", &rows, Some(m_token), Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    for row in [&before, &after] {
        let (status, _) = server
            .call("GET", &format!("{rows}/{row}"), Some(m_token), Value::Null)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{row}");
        let doctree_row = Uuid::parse_str(row).unwrap();
        let scope = doctree_db::collab_head(&server.db, doctree_row)
            .await
            .unwrap()
            .unwrap()
            .scope_id;
        assert_eq!(scope, Some(Uuid::parse_str(&team).unwrap()), "{row}");
    }
    let (_, tree) = server.call("GET", &pages, Some(m_token), Value::Null).await;
    let found: Vec<&Value> = tree["pages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| {
            p["id"] == team.as_str() || p["id"] == plan.as_str() || p["id"] == tasks.as_str()
        })
        .collect();
    assert_eq!(found.len(), 1, "{tree}");
    assert_eq!(
        (found[0]["id"].as_str(), &found[0]["parent_id"]),
        (Some(plan.as_str()), &Value::Null)
    );
    let (status, _) = server
        .call(
            "PUT",
            &format!("{pages}/{plan}/content"),
            Some(m_token),
            json!({"markdown": "ours\n"}),
        )
        .await;
    assert!(status.is_success(), "{status}");

    // The admin sees all of it, where it is.
    let (_, tree) = server.call("GET", &pages, Some(a_token), Value::Null).await;
    let parent = |id: &str| {
        tree["pages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id)
            .map(|p| p["parent_id"].clone())
    };
    assert_eq!(parent(&tasks), Some(json!(team)));
    assert_eq!(parent(&plan), Some(json!(team)));
    let (status, _) = server.call("GET", &rows, Some(a_token), Value::Null).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn members_are_removed_by_owners_and_admins_or_leave() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let token = owner["access_token"].as_str().unwrap();
    let owner_id = owner["user"]["id"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let v1 = format!("/api/v1/workspaces/{workspace}");
    let admin = join(&server, workspace, token, None).await;
    let admin_token = admin["access_token"].as_str().unwrap();
    let admin_id = admin["user"]["id"].as_str().unwrap();
    let a = join(&server, workspace, token, None).await;
    let a_token = a["access_token"].as_str().unwrap();
    let a_id = a["user"]["id"].as_str().unwrap();
    let b = join(&server, workspace, token, None).await;
    let b_token = b["access_token"].as_str().unwrap();
    let b_id = b["user"]["id"].as_str().unwrap();
    server
        .call(
            "PATCH",
            &format!("{v1}/members/{admin_id}"),
            Some(token),
            json!({"role": "admin"}),
        )
        .await;
    // A is in a group, and on a restricted page's list.
    let (_, group) = server
        .call(
            "POST",
            &format!("{v1}/groups"),
            Some(token),
            json!({"name": "Ops", "members": [a["user"]["email"]]}),
        )
        .await;
    let (_, tree) = server
        .call("GET", &format!("{v1}/pages"), Some(token), Value::Null)
        .await;
    let general = tree["pages"][0]["id"].as_str().unwrap().to_owned();
    let (_, page) = server
        .call(
            "POST",
            &format!("{v1}/pages"),
            Some(token),
            json!({"parent_id": general, "name": "Runbook"}),
        )
        .await;
    let page = page["id"].as_str().unwrap().to_owned();
    let (status, _) = server
        .call(
            "PUT",
            &format!("{v1}/pages/{page}/permissions"),
            Some(token),
            json!({"restricted": true, "access": [{"user_id": a_id, "level": "edit"}]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let remove = |who: &str| format!("{v1}/members/{who}");

    // Members remove nobody else; nobody removes the owner; admins do not remove admins.
    for (t, who, want) in [
        (b_token, a_id, StatusCode::FORBIDDEN),
        (admin_token, owner_id, StatusCode::BAD_REQUEST),
        (token, owner_id, StatusCode::BAD_REQUEST),
    ] {
        assert_eq!(
            server
                .call("DELETE", &remove(who), Some(t), Value::Null)
                .await
                .0,
            want,
            "{who}"
        );
    }

    // An admin removes A while A is connected: the connection ends, and what was A's goes.
    let mut sock = server.socket(workspace, a_token).await;
    ready(&mut sock).await;
    let (status, body) = server
        .call("DELETE", &remove(a_id), Some(admin_token), Value::Null)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let closed = loop {
        match next(&mut sock).await {
            Err(code) => break code,
            Ok(_) => continue,
        }
    };
    assert_eq!(closed, 4403);
    let (status, _) = server
        .call("GET", &format!("{v1}/pages"), Some(a_token), Value::Null)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (_, groups) = server
        .call("GET", &format!("{v1}/groups"), Some(token), Value::Null)
        .await;
    assert_eq!(groups["groups"][0]["id"], group["id"]);
    assert_eq!(groups["groups"][0]["members"], json!([]));
    let (_, perms) = server
        .call(
            "GET",
            &format!("{v1}/pages/{page}/permissions"),
            Some(token),
            Value::Null,
        )
        .await;
    assert!(
        perms["access"]
            .as_array()
            .unwrap()
            .iter()
            .all(|g| g["id"] != a_id),
        "{perms}"
    );
    assert_eq!(
        server
            .call("DELETE", &remove(a_id), Some(token), Value::Null)
            .await
            .0,
        StatusCode::NOT_FOUND
    );

    // B leaves; the owner removes the admin.
    assert_eq!(
        server
            .call("DELETE", &remove(b_id), Some(b_token), Value::Null)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        server
            .call("DELETE", &remove(admin_id), Some(token), Value::Null)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    let (_, members) = server
        .call("GET", &format!("{v1}/members"), Some(token), Value::Null)
        .await;
    assert_eq!(members.as_array().unwrap().len(), 1, "{members}");
    let (_, log) = server
        .call(
            "GET",
            &format!("{v1}/audit?action=member."),
            Some(token),
            Value::Null,
        )
        .await;
    let actions: Vec<&str> = log["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["action"].as_str())
        .collect();
    assert_eq!(
        actions.iter().filter(|a| **a == "member.removed").count(),
        2,
        "{actions:?}"
    );
    assert_eq!(
        actions.iter().filter(|a| **a == "member.left").count(),
        1,
        "{actions:?}"
    );
}

#[tokio::test]
async fn owners_hand_the_workspace_over() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let token = owner["access_token"].as_str().unwrap();
    let owner_id = owner["user"]["id"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let v1 = format!("/api/v1/workspaces/{workspace}");
    let a = join(&server, workspace, token, None).await;
    let a_token = a["access_token"].as_str().unwrap();
    let a_id = a["user"]["id"].as_str().unwrap();
    let put = |who: &str| json!({ "user_id": who });

    // Only the owner hands it over, to a member or admin, not to themselves.
    let (status, _) = server
        .call("PUT", &format!("{v1}/owner"), Some(a_token), put(a_id))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = server
        .call("PUT", &format!("{v1}/owner"), Some(token), put(owner_id))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = server
        .call(
            "PUT",
            &format!("{v1}/owner"),
            Some(token),
            put(&Uuid::new_v4().to_string()),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, body) = server
        .call("PUT", &format!("{v1}/owner"), Some(token), put(a_id))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (_, members) = server
        .call("GET", &format!("{v1}/members"), Some(token), Value::Null)
        .await;
    let role = |id: &str| {
        members
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["user_id"] == id)
            .unwrap()["role"]
            .clone()
    };
    assert_eq!(role(a_id), "owner");
    assert_eq!(role(owner_id), "admin");
    // The old owner cannot take it back.
    let (status, _) = server
        .call("PUT", &format!("{v1}/owner"), Some(token), put(owner_id))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // The former owner may now leave; the new one may not.
    let (status, _) = server
        .call(
            "DELETE",
            &format!("{v1}/members/{a_id}"),
            Some(a_token),
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, log) = server
        .call(
            "GET",
            &format!("{v1}/audit?action=member."),
            Some(a_token),
            Value::Null,
        )
        .await;
    assert!(
        log["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["action"] == "member.made_owner"),
        "{log}"
    );
    let (status, _) = server
        .call(
            "DELETE",
            &format!("{v1}/members/{owner_id}"),
            Some(token),
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn restricted_pages_are_shared_with_guests_by_their_editors() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let v1 = format!("/api/v1/workspaces/{workspace}");
    let viewer = join(&server, workspace, token, None).await;
    let viewer_token = viewer["access_token"].as_str().unwrap();
    let outsider = join(&server, workspace, token, None).await;
    let outsider_token = outsider["access_token"].as_str().unwrap();
    let (_, tree) = server
        .call("GET", &format!("{v1}/pages"), Some(token), Value::Null)
        .await;
    let general = tree["pages"][0]["id"].as_str().unwrap().to_owned();
    let (_, page) = server
        .call(
            "POST",
            &format!("{v1}/pages"),
            Some(token),
            json!({"parent_id": general, "name": "Runbook", "markdown": "Steps.\n"}),
        )
        .await;
    let page = Uuid::parse_str(page["id"].as_str().unwrap()).unwrap();
    let (_, sub) = server
        .call(
            "POST",
            &format!("{v1}/pages"),
            Some(token),
            json!({"parent_id": page, "name": "Night shift"}),
        )
        .await;
    let (status, body) = server
        .call(
            "PUT",
            &format!("{v1}/pages/{page}/permissions"),
            Some(token),
            json!({"restricted": true, "access": [{"user_id": viewer["user"]["id"], "level": "view"}]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let invites = format!("/api/workspaces/{workspace}/pages/{page}/invites");
    let guests = format!("/api/workspaces/{workspace}/pages/{page}/access");

    // Viewers cannot share it; members off the list do not see it, nor its guests.
    let (status, body) = server
        .call(
            "POST",
            &invites,
            Some(viewer_token),
            json!({"email": new_email("guest")}),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, _) = server
        .call(
            "POST",
            &invites,
            Some(outsider_token),
            json!({"email": new_email("guest")}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        server
            .call("GET", &guests, Some(outsider_token), Value::Null)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        server
            .call("GET", &guests, Some(viewer_token), Value::Null)
            .await
            .0,
        StatusCode::OK
    );

    // Its editors can: the guest gets the page and the page under it.
    let guest = join(&server, workspace, token, Some(page)).await;
    let guest_token = guest["access_token"].as_str().unwrap();
    let (status, shared) = server
        .call(
            "GET",
            &format!("/api/workspaces/{workspace}/shared"),
            Some(guest_token),
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{shared}");
    assert_eq!(shared[0]["id"], page.to_string(), "{shared}");
    assert_eq!(shared[0]["children"][0]["id"], sub["id"], "{shared}");
    let mut sock = server.socket(workspace, guest_token).await;
    ready(&mut sock).await;
    let doc = yrs::Doc::new();
    send(
        &mut sock,
        Frame::SyncRequest(SyncRequest {
            oid: page.as_bytes().to_vec(),
            kind: CollabKind::Document as i32,
            state_vector: doc.transact().state_vector().encode_v1(),
        }),
    )
    .await;
    // Notices (the guest joining changed the tree) may come first.
    let update = loop {
        match next(&mut sock).await {
            Ok(Frame::Notice(_)) => continue,
            Ok(Frame::Update(u)) => break u,
            other => panic!("expected the page, got {other:?}"),
        }
    };
    assert!(!update.update.is_empty());
    let (_, listed) = server.call("GET", &guests, Some(token), Value::Null).await;
    assert_eq!(listed["guests"].as_array().unwrap().len(), 1, "{listed}");
}

#[tokio::test]
async fn webhooks_hear_of_restricted_pages_only_if_their_maker_may_open_them() {
    let Some(server) = start_tweaked(|s| {
        let s = s.with_webhook_settings(doctree_server::webhooks::Settings {
            allow_private: true,
            debounce: Duration::from_millis(200),
        });
        doctree_server::webhooks::spawn(s.clone());
        s
    })
    .await
    else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let v1 = format!("/api/v1/workspaces/{workspace}");
    // A webhook made by an admin who is a member again by now, and one by the owner.
    let admin = join(&server, workspace, token, None).await;
    let admin_token = admin["access_token"].as_str().unwrap();
    let admin_id = admin["user"]["id"].as_str().unwrap();
    server
        .call(
            "PATCH",
            &format!("{v1}/members/{admin_id}"),
            Some(token),
            json!({"role": "admin"}),
        )
        .await;
    let (theirs_url, mut theirs) = hook_receiver().await;
    let (mine_url, mut mine) = hook_receiver().await;
    let (status, made) = server
        .call(
            "POST",
            &format!("{v1}/webhooks"),
            Some(admin_token),
            json!({"url": theirs_url}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    server
        .call(
            "POST",
            &format!("{v1}/webhooks"),
            Some(token),
            json!({"url": mine_url}),
        )
        .await;
    server
        .call(
            "PATCH",
            &format!("{v1}/members/{admin_id}"),
            Some(token),
            json!({"role": "member"}),
        )
        .await;

    let (_, tree) = server
        .call("GET", &format!("{v1}/pages"), Some(token), Value::Null)
        .await;
    let general = tree["pages"][0]["id"].as_str().unwrap().to_owned();
    let make = async |name: &str| {
        let (_, p) = server
            .call(
                "POST",
                &format!("{v1}/pages"),
                Some(token),
                json!({"parent_id": general, "name": name}),
            )
            .await;
        Uuid::parse_str(p["id"].as_str().unwrap()).unwrap()
    };
    let (secret, open) = (make("Salaries").await, make("Lunch menu").await);
    let (status, body) = server
        .call(
            "PUT",
            &format!("{v1}/pages/{secret}/permissions"),
            Some(token),
            json!({"restricted": true, "access": []}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut sock = server.socket(workspace, token).await;
    ready(&mut sock).await;
    for (page, words) in [(secret, "Numbers."), (open, "Soup.")] {
        let doc = yrs::Doc::new();
        attach(&mut sock, page, CollabKind::Document, &doc).await;
        write_paragraph(&mut sock, page, &doc, words).await;
    }

    // Everything each receiver hears until the edit of the open page.
    async fn until_open(
        rx: &mut tokio::sync::mpsc::UnboundedReceiver<(String, String, String)>,
        open: Uuid,
    ) -> Vec<Value> {
        let mut seen = Vec::new();
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let (_, _, body) = rx.recv().await.unwrap();
                let v: Value = serde_json::from_str(&body).unwrap();
                let done = v["event"] == "content.changed" && v["data"]["doc"] == open.to_string();
                seen.push(v);
                if done {
                    return;
                }
            }
        })
        .await
        .expect("the open page's edit");
        seen
    }
    let about = |seen: &[Value], page: Uuid| {
        let id = page.to_string();
        seen.iter()
            .filter(|v| {
                v["data"]["doc"] == id
                    || v["data"]["page"] == id
                    || v["data"]["detail"]["page"] == id
            })
            .map(|v| v["event"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let heard_theirs = until_open(&mut theirs, open).await;
    let heard_mine = until_open(&mut mine, open).await;
    assert_eq!(
        about(&heard_theirs, secret),
        Vec::<String>::new(),
        "{heard_theirs:?}"
    );
    let mine_secret = about(&heard_mine, secret);
    assert!(
        mine_secret.contains(&"page.restricted".to_owned()),
        "{mine_secret:?}"
    );
    assert!(
        mine_secret.contains(&"content.changed".to_owned()),
        "{mine_secret:?}"
    );
}

#[tokio::test]
async fn restricted_pages_may_also_need_the_page_above() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let token = owner["access_token"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let v1 = format!("/api/v1/workspaces/{workspace}");
    let alice = join(&server, workspace, token, None).await;
    let bob = join(&server, workspace, token, None).await;
    let (alice_token, bob_token) = (
        alice["access_token"].as_str().unwrap(),
        bob["access_token"].as_str().unwrap(),
    );
    let (_, tree) = server
        .call("GET", &format!("{v1}/pages"), Some(token), Value::Null)
        .await;
    let general = tree["pages"][0]["id"].as_str().unwrap().to_owned();
    let (_, outer) = server
        .call(
            "POST",
            &format!("{v1}/pages"),
            Some(token),
            json!({"parent_id": general, "name": "Finance"}),
        )
        .await;
    let outer = outer["id"].as_str().unwrap().to_owned();
    let (_, inner) = server
        .call(
            "POST",
            &format!("{v1}/pages"),
            Some(token),
            json!({"parent_id": outer, "name": "Payroll"}),
        )
        .await;
    let inner = inner["id"].as_str().unwrap().to_owned();
    let restrict = |access: Value, inherit: Option<bool>| {
        let mut body = json!({"restricted": true, "access": access});
        if let Some(i) = inherit {
            body["inherit"] = json!(i);
        }
        body
    };
    let (status, body) = server
        .call(
            "PUT",
            &format!("{v1}/pages/{outer}/permissions"),
            Some(token),
            restrict(
                json!([{"user_id": alice["user"]["id"], "level": "edit"}]),
                None,
            ),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let inner_list = json!([
        {"user_id": alice["user"]["id"], "level": "view"},
        {"user_id": bob["user"]["id"], "level": "edit"},
    ]);
    let (status, body) = server
        .call(
            "PUT",
            &format!("{v1}/pages/{inner}/permissions"),
            Some(token),
            restrict(inner_list.clone(), None),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["outer"], outer.as_str(), "{body}");
    assert_eq!(body["inherit"], false);
    let level = async |t: &str| {
        let (status, p) = server
            .call(
                "GET",
                &format!("{v1}/pages/{inner}/permissions"),
                Some(t),
                Value::Null,
            )
            .await;
        (status == StatusCode::OK).then(|| p["your_access"].as_str().unwrap().to_owned())
    };
    // Its own list only: Bob edits it without opening Finance.
    assert_eq!(level(bob_token).await.as_deref(), Some("edit"));
    assert_eq!(level(alice_token).await.as_deref(), Some("view"));

    // Inheriting: Bob loses it; Alice keeps the lower of her two levels.
    let (status, body) = server
        .call(
            "PUT",
            &format!("{v1}/pages/{inner}/permissions"),
            Some(token),
            restrict(inner_list.clone(), Some(true)),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["inherit"], true);
    assert_eq!(level(bob_token).await, None);
    assert_eq!(level(alice_token).await.as_deref(), Some("view"));
    let (_, scopes) = server
        .call("GET", &format!("{v1}/scopes"), Some(bob_token), Value::Null)
        .await;
    assert_eq!(scopes["scopes"], json!([]), "{scopes}");
    // Owners and admins still open it.
    assert_eq!(level(token).await.as_deref(), Some("edit"));

    // Left out: unchanged. Back off: Bob again.
    server
        .call(
            "PUT",
            &format!("{v1}/pages/{inner}/permissions"),
            Some(token),
            restrict(inner_list.clone(), None),
        )
        .await;
    assert_eq!(level(bob_token).await, None);
    server
        .call(
            "PUT",
            &format!("{v1}/pages/{inner}/permissions"),
            Some(token),
            restrict(inner_list, Some(false)),
        )
        .await;
    assert_eq!(level(bob_token).await.as_deref(), Some("edit"));
}

#[tokio::test]
async fn confluence_xml_exports_bring_comments_and_restrictions() {
    use std::io::Write as _;
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let owner = server.sign_up().await;
    let token = owner["access_token"].as_str().unwrap();
    let owner_id = owner["user"]["id"].as_str().unwrap();
    let workspace = owner["new_workspace"].as_str().unwrap();
    let v1 = format!("/api/v1/workspaces/{workspace}");
    let alice = join(&server, workspace, token, None).await;
    let bob = join(&server, workspace, token, None).await;
    let alice_id = alice["user"]["id"].as_str().unwrap();
    let alice_email = alice["user"]["email"].as_str().unwrap();
    let bob_token = bob["access_token"].as_str().unwrap();
    let (status, group) = server
        .call(
            "POST",
            &format!("{v1}/groups"),
            Some(token),
            json!({"name": "Finance", "members": []}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{group}");

    // An XML export: Home (with an inline comment thread, resolved, and its
    // picture) and Secrets under it (only alice may edit it, the finance
    // group view it, and a footer comment by someone not in the workspace).
    let entities = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<hibernate-generic>
<object class="Page" package="p"><id name="id">10</id>
<property name="title"><![CDATA[Home]]></property>
<collection name="bodyContents"><element class="BodyContent" package="c"><id name="id">100</id></element></collection>
<property name="contentStatus"><![CDATA[current]]></property></object>
<object class="Page" package="p"><id name="id">13</id>
<property name="title"><![CDATA[Secrets]]></property>
<property name="parent" class="Page" package="p"><id name="id">10</id></property>
<collection name="bodyContents"><element class="BodyContent" package="c"><id name="id">101</id></element></collection>
<property name="contentStatus"><![CDATA[current]]></property></object>
<object class="BodyContent" package="c"><id name="id">100</id><property name="bodyType">2</property>
<property name="body"><![CDATA[<p>Hi <ac:inline-comment-marker ac:ref="m1">there</ac:inline-comment-marker>, see <ac:link><ri:page ri:content-title="Secrets" /></ac:link>.</p><ac:image><ri:attachment ri:filename="dot.png" /></ac:image>]]></property></object>
<object class="BodyContent" package="c"><id name="id">101</id><property name="bodyType">2</property>
<property name="body"><![CDATA[<p>The numbers.</p>]]></property></object>
<object class="Attachment" package="p"><id name="id">200</id>
<property name="title"><![CDATA[dot.png]]></property><property name="version">1</property>
<property name="containerContent" class="Page" package="p"><id name="id">10</id></property></object>
<object class="ConfluenceUserImpl" package="u"><id name="key"><![CDATA[k-alice]]></id>
<property name="name"><![CDATA[alice]]></property><property name="email"><![CDATA[{alice_email}]]></property></object>
<object class="ConfluenceUserImpl" package="u"><id name="key"><![CDATA[k-sam]]></id>
<property name="name"><![CDATA[sam@elsewhere.test]]></property></object>
<object class="Comment" package="p"><id name="id">300</id>
<collection name="bodyContents"><element class="BodyContent" package="c"><id name="id">301</id></element></collection>
<collection name="contentProperties"><element class="ContentProperty" package="c"><id name="id">400</id></element><element class="ContentProperty" package="c"><id name="id">401</id></element><element class="ContentProperty" package="c"><id name="id">402</id></element></collection>
<property name="creator" class="ConfluenceUserImpl" package="u"><id name="key"><![CDATA[k-alice]]></id></property>
<property name="creationDate">2024-01-02 10:00:00.000</property>
<property name="containerContent" class="Page" package="p"><id name="id">10</id></property></object>
<object class="Comment" package="p"><id name="id">302</id>
<collection name="bodyContents"><element class="BodyContent" package="c"><id name="id">303</id></element></collection>
<property name="creator" class="ConfluenceUserImpl" package="u"><id name="key"><![CDATA[k-sam]]></id></property>
<property name="creationDate">2024-01-03 10:00:00.000</property>
<property name="parent" class="Comment" package="p"><id name="id">300</id></property>
<property name="containerContent" class="Page" package="p"><id name="id">10</id></property></object>
<object class="Comment" package="p"><id name="id">304</id>
<collection name="bodyContents"><element class="BodyContent" package="c"><id name="id">305</id></element></collection>
<property name="creator" class="ConfluenceUserImpl" package="u"><id name="key"><![CDATA[k-sam]]></id></property>
<property name="creationDate">2024-01-04 10:00:00.000</property>
<property name="containerContent" class="Page" package="p"><id name="id">13</id></property></object>
<object class="BodyContent" package="c"><id name="id">301</id><property name="body"><![CDATA[<p>Who?</p>]]></property></object>
<object class="BodyContent" package="c"><id name="id">303</id><property name="body"><![CDATA[<p>Everyone.</p>]]></property></object>
<object class="BodyContent" package="c"><id name="id">305</id><property name="body"><![CDATA[<p>Up 5%.</p>]]></property></object>
<object class="ContentProperty" package="c"><id name="id">400</id><property name="name"><![CDATA[inline-marker-ref]]></property><property name="stringValue"><![CDATA[m1]]></property></object>
<object class="ContentProperty" package="c"><id name="id">401</id><property name="name"><![CDATA[inline-original-selection]]></property><property name="stringValue"><![CDATA[there]]></property></object>
<object class="ContentProperty" package="c"><id name="id">402</id><property name="name"><![CDATA[status]]></property><property name="stringValue"><![CDATA[resolved]]></property></object>
<object class="ContentPermissionSet" package="s"><id name="id">500</id><property name="type"><![CDATA[View]]></property>
<property name="owningContent" class="Page" package="p"><id name="id">13</id></property></object>
<object class="ContentPermissionSet" package="s"><id name="id">510</id><property name="type"><![CDATA[Edit]]></property>
<property name="owningContent" class="Page" package="p"><id name="id">13</id></property></object>
<object class="ContentPermission" package="s"><id name="id">501</id><property name="type">View</property>
<property name="userSubject" class="ConfluenceUserImpl" package="u"><id name="key"><![CDATA[k-alice]]></id></property>
<property name="owningSet" class="ContentPermissionSet" package="s"><id name="id">500</id></property></object>
<object class="ContentPermission" package="s"><id name="id">502</id><property name="type">View</property>
<property name="groupName"><![CDATA[finance]]></property>
<property name="owningSet" class="ContentPermissionSet" package="s"><id name="id">500</id></property></object>
<object class="ContentPermission" package="s"><id name="id">503</id><property name="type">View</property>
<property name="userSubject" class="ConfluenceUserImpl" package="u"><id name="key"><![CDATA[k-sam]]></id></property>
<property name="owningSet" class="ContentPermissionSet" package="s"><id name="id">500</id></property></object>
<object class="ContentPermission" package="s"><id name="id">511</id><property name="type">Edit</property>
<property name="userSubject" class="ConfluenceUserImpl" package="u"><id name="key"><![CDATA[k-alice]]></id></property>
<property name="owningSet" class="ContentPermissionSet" package="s"><id name="id">510</id></property></object>
</hibernate-generic>"#
    );
    let png: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, b'I', b'H', b'D', b'R', 0,
        0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0,
    ];
    let mut out = std::io::Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(&mut out);
    for (name, bytes) in [
        ("entities.xml", entities.as_bytes()),
        ("attachments/10/200/1", png),
        (
            "exportDescriptor.properties",
            b"exportType=space".as_slice(),
        ),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
    let (status, _, body) = server
        .raw(
            "POST",
            &format!("{v1}/import/confluence"),
            token,
            out.into_inner(),
        )
        .await;
    let made: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status, StatusCode::CREATED, "{made}");
    assert_eq!(
        (
            &made["pages"],
            &made["files"],
            &made["comments"],
            &made["restricted"]
        ),
        (&json!(2), &json!(1), &json!(3), &json!(1))
    );
    assert_eq!(made["people_not_found"], json!(["sam@elsewhere.test"]));

    let (_, tree) = server
        .call("GET", &format!("{v1}/pages"), Some(token), Value::Null)
        .await;
    let find = |name: &str| {
        tree["pages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .unwrap_or_else(|| panic!("no {name}: {tree}"))["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let (home, secrets) = (find("Home"), find("Secrets"));
    let (_, page) = server
        .call(
            "GET",
            &format!("{v1}/pages/{home}"),
            Some(token),
            Value::Null,
        )
        .await;
    let md = page["markdown"].as_str().unwrap();
    assert!(md.starts_with("Hi there, see Secrets."), "{md}");
    assert!(md.contains("doctree-file:"), "{md}");

    // The inline thread: on "there", resolved, alice's and then sam's (by
    // the importer, with sam's name).
    let (status, threads) = server
        .call(
            "GET",
            &format!("/api/workspaces/{workspace}/docs/{home}/comments"),
            Some(token),
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{threads}");
    let t = &threads["threads"][0];
    assert_eq!(t["quote"], "there");
    assert!(t["resolvedAt"].is_string(), "{t}");
    assert!(!t["anchorStart"].as_str().unwrap().is_empty());
    let said: Vec<(&str, &str)> = t["comments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["authorId"].as_str().unwrap(), c["body"].as_str().unwrap()))
        .collect();
    assert_eq!(
        said,
        vec![
            (alice_id, "Who?"),
            (owner_id, "sam@elsewhere.test wrote:\nEveryone.")
        ]
    );

    // Secrets: restricted to alice (edit) and the group (view); its footer
    // comment is on a heading at its end.
    let (status, perms) = server
        .call(
            "GET",
            &format!("{v1}/pages/{secrets}/permissions"),
            Some(token),
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{perms}");
    assert_eq!(perms["restricted"], true);
    let mut access: Vec<(String, String)> = perms["access"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| {
            (
                g["name"].as_str().unwrap().to_owned(),
                g["level"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    access.sort();
    let alice_name = perms["access"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == alice_id)
        .map(|g| g["name"].as_str().unwrap().to_owned())
        .expect("alice is on the list");
    let mut want = vec![
        ("Finance".to_owned(), "view".to_owned()),
        (alice_name, "edit".to_owned()),
    ];
    // And the importer, who may edit it.
    want.push((
        perms["access"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["id"] == owner_id)
            .map(|g| g["name"].as_str().unwrap().to_owned())
            .expect("the importer is on the list"),
        "edit".to_owned(),
    ));
    want.sort();
    assert_eq!(access, want);
    let (status, _) = server
        .call(
            "GET",
            &format!("{v1}/pages/{secrets}"),
            Some(bob_token),
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, page) = server
        .call(
            "GET",
            &format!("{v1}/pages/{secrets}"),
            Some(token),
            Value::Null,
        )
        .await;
    assert!(
        page["markdown"]
            .as_str()
            .unwrap()
            .trim_end()
            .ends_with("## Comments"),
        "{page}"
    );
    let (_, threads) = server
        .call(
            "GET",
            &format!("/api/workspaces/{workspace}/docs/{secrets}/comments"),
            Some(token),
            Value::Null,
        )
        .await;
    assert_eq!(
        threads["threads"][0]["comments"][0]["body"],
        "sam@elsewhere.test wrote:\nUp 5%."
    );
    let _ = group;
}
