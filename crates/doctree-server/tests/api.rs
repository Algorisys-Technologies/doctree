//! End-to-end: the public API (/api/v1) and API tokens, against a real Postgres.
//! Skipped unless DATABASE_URL is set (CI sets it).

use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use doctree_proto::sync::{CollabKind, Hello, SyncRequest};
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
use yrs::{GetString, StateVector, Transact, XmlFragment};

struct Server {
    app: axum::Router,
    addr: std::net::SocketAddr,
    state: AppState,
    db: doctree_db::PgPool,
    outbox: std::sync::Arc<std::sync::Mutex<Vec<doctree_server::mail::Email>>>,
}

async fn start() -> Option<Server> {
    let url = std::env::var("DATABASE_URL").ok()?;
    let db = doctree_db::connect_and_migrate(&url)
        .await
        .expect("database");
    let (mailer, outbox) = doctree_server::mail::Mailer::memory("http://app.test");
    let state = AppState::new(Some(db.clone()), Keys::random(), mailer);
    let app = router(state.clone(), None);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let served = app.clone();
    tokio::spawn(async move { axum::serve(listener, served).await.unwrap() });
    Some(Server {
        app,
        addr,
        state,
        db,
        outbox,
    })
}

impl Server {
    async fn call(
        &self,
        method: &str,
        path: &str,
        token: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(if body.is_null() {
                String::new()
            } else {
                body.to_string()
            }))
            .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// Call and insist on `want`; returns the body.
    async fn ok(
        &self,
        method: &str,
        path: &str,
        token: &str,
        body: Value,
        want: StatusCode,
    ) -> Value {
        let (status, got) = self.call(method, path, token, body).await;
        assert_eq!(status, want, "{method} {path}: {got}");
        got
    }

    async fn sign_up(&self) -> (String, String, Uuid) {
        let email = format!("{}@test.doctree", Uuid::new_v4());
        let req = Request::post("/api/auth/signup")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"email": email, "password": "long enough"}).to_string(),
            ))
            .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let body: Value =
            serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
        (
            body["access_token"].as_str().unwrap().to_owned(),
            body["new_workspace"].as_str().unwrap().to_owned(),
            body["user"]["id"].as_str().unwrap().parse().unwrap(),
        )
    }

    async fn token(&self, session: &str, ws: &str, kind: &str, access: &str) -> (String, String) {
        let t = self
            .ok(
                "POST",
                &format!("/api/workspaces/{ws}/api-tokens"),
                session,
                json!({"name": format!("{kind} {access}"), "kind": kind, "access": access}),
                StatusCode::CREATED,
            )
            .await;
        (
            t["token"].as_str().unwrap().to_owned(),
            t["id"].as_str().unwrap().to_owned(),
        )
    }
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn send(ws: &mut Socket, body: Frame) {
    ws.send(Message::Binary(
        Envelope { body: Some(body) }.encode_to_vec().into(),
    ))
    .await
    .unwrap();
}

async fn next(ws: &mut Socket) -> Frame {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("timed out")
            .expect("socket ended")
            .unwrap();
        if let Message::Binary(b) = msg {
            return Envelope::decode(b).unwrap().body.unwrap();
        }
    }
}

#[tokio::test]
async fn tokens_act_as_their_owner_or_bot_and_no_further() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let (session, ws, user) = server.sign_up().await;
    let (_, other_ws, _) = server.sign_up().await;
    let (write, _) = server.token(&session, &ws, "personal", "write").await;
    let (read, _) = server.token(&session, &ws, "personal", "read").await;
    let (bot, bot_id) = server.token(&session, &ws, "bot", "write").await;
    assert!(write.starts_with("dt_") && write.len() == 67);

    let me = server
        .ok("GET", "/api/v1/me", &write, Value::Null, StatusCode::OK)
        .await;
    assert_eq!(me["user_id"], user.to_string());
    assert_eq!(me["workspace_id"], ws);
    let me = server
        .ok("GET", "/api/v1/me", &bot, Value::Null, StatusCode::OK)
        .await;
    assert_eq!(me["bot"], true);
    assert_eq!(me["name"], "bot write");
    // A session works too.
    server
        .ok("GET", "/api/v1/me", &session, Value::Null, StatusCode::OK)
        .await;

    // The bot is a member, marked as one.
    let members = server
        .ok(
            "GET",
            &format!("/api/v1/workspaces/{ws}/members"),
            &read,
            Value::Null,
            StatusCode::OK,
        )
        .await;
    assert_eq!(
        members
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["bot"] == true)
            .count(),
        1
    );

    // Read-only tokens read; nobody reaches another workspace.
    let page = json!({"name": "Note", "markdown": "Hello"});
    let (status, body) = server
        .call(
            "POST",
            &format!("/api/v1/workspaces/{ws}/pages"),
            &read,
            page.clone(),
        )
        .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::FORBIDDEN, Some("read_only"))
    );
    let (status, body) = server
        .call(
            "GET",
            &format!("/api/v1/workspaces/{other_ws}/pages"),
            &write,
            Value::Null,
        )
        .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::FORBIDDEN, Some("wrong_workspace"))
    );
    let (status, _) = server
        .call("GET", "/api/v1/me", "dt_nope", Value::Null)
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Tokens are listed without their secret; revoking a bot removes it.
    let list = server
        .ok(
            "GET",
            &format!("/api/workspaces/{ws}/api-tokens"),
            &session,
            Value::Null,
            StatusCode::OK,
        )
        .await;
    assert_eq!(list.as_array().unwrap().len(), 3);
    assert!(!list.to_string().contains(&write[3..]));
    server
        .ok(
            "DELETE",
            &format!("/api/workspaces/{ws}/api-tokens/{bot_id}"),
            &session,
            Value::Null,
            StatusCode::NO_CONTENT,
        )
        .await;
    let (status, _) = server.call("GET", "/api/v1/me", &bot, Value::Null).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let members = server
        .ok(
            "GET",
            &format!("/api/v1/workspaces/{ws}/members"),
            &read,
            Value::Null,
            StatusCode::OK,
        )
        .await;
    assert!(
        members
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["bot"] == false)
    );

    // The spec is served.
    let (status, spec) = server
        .call("GET", "/api/v1/openapi.json", "", Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        spec["paths"]["/api/v1/workspaces/{workspace}/databases/{database}/rows"]["post"]
            .is_object()
    );
}

#[tokio::test]
async fn pages_are_written_as_markdown_and_reach_open_editors_live() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let (session, ws, _) = server.sign_up().await;
    let (token, _) = server.token(&session, &ws, "personal", "write").await;
    let (bot, _) = server.token(&session, &ws, "bot", "write").await;
    let pages = format!("/api/v1/workspaces/{ws}/pages");

    let tree = server
        .ok("GET", &pages, &token, Value::Null, StatusCode::OK)
        .await;
    let general = tree["pages"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(tree["pages"][0]["kind"], "space");

    let md = "# Plan\n\n- [x] book **trains**\n- [ ] pack\n";
    let page = server
        .ok(
            "POST",
            &pages,
            &token,
            json!({"parent_id": general, "name": "Trip", "icon": "🚆", "markdown": md}),
            StatusCode::CREATED,
        )
        .await;
    let id = page["id"].as_str().unwrap().to_owned();
    assert_eq!(page["parent_id"], general);
    let got = server
        .ok(
            "GET",
            &format!("{pages}/{id}"),
            &token,
            Value::Null,
            StatusCode::OK,
        )
        .await;
    assert_eq!(got["markdown"], md);
    assert_eq!(got["icon"], "🚆");

    // Someone has the page open: what the API writes reaches them.
    let url = format!("ws://{}/api/workspaces/{ws}/sync", server.addr);
    let (mut socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    send(
        &mut socket,
        Frame::Hello(Hello {
            access_token: session.clone(),
        }),
    )
    .await;
    let Frame::Notice(n) = next(&mut socket).await else {
        panic!("expected ready")
    };
    assert_eq!(n.code, "ready");
    let oid: Uuid = id.parse().unwrap();
    send(
        &mut socket,
        Frame::SyncRequest(SyncRequest {
            oid: oid.as_bytes().to_vec(),
            kind: CollabKind::Document as i32,
            state_vector: yrs::updates::encoder::Encode::encode_v1(&StateVector::default()),
        }),
    )
    .await;
    let doc = yrs::Doc::new();
    let Frame::Update(first) = next(&mut socket).await else {
        panic!("expected the page")
    };
    doc.transact_mut()
        .apply_update(yrs::Update::decode_v1(&first.update).unwrap())
        .unwrap();
    let Frame::SyncRequest(_) = next(&mut socket).await else {
        panic!("expected the server's state")
    };

    server
        .ok(
            "POST",
            &format!("{pages}/{id}/content"),
            &bot,
            json!({"markdown": "Added by a bot."}),
            StatusCode::OK,
        )
        .await;
    let Frame::Update(live) = next(&mut socket).await else {
        panic!("expected the bot's edit")
    };
    doc.transact_mut()
        .apply_update(yrs::Update::decode_v1(&live.update).unwrap())
        .unwrap();
    let content = doc.get_or_insert_xml_fragment("content");
    let txn = doc.transact();
    let last = content.get(&txn, content.len(&txn) - 1).unwrap();
    let yrs::XmlOut::Element(p) = last else {
        panic!("expected a block")
    };
    // The block as XML (attributes in any order): a paragraph with an id, holding the text.
    let xml = p.get_string(&txn);
    assert!(
        xml.starts_with("<paragraph ")
            && xml.contains(" id=\"")
            && xml.ends_with(">Added by a bot.</paragraph>"),
        "{xml}"
    );
    drop(txn);

    // Rename and move under another page; replace the content.
    let other = server
        .ok(
            "POST",
            &pages,
            &token,
            json!({"parent_id": general, "name": "Holidays"}),
            StatusCode::CREATED,
        )
        .await;
    let other_id = other["id"].as_str().unwrap();
    let moved = server
        .ok(
            "PATCH",
            &format!("{pages}/{id}"),
            &token,
            json!({"name": "Train trip", "parent_id": other_id}),
            StatusCode::OK,
        )
        .await;
    assert_eq!(
        (moved["name"].as_str(), moved["parent_id"].as_str()),
        (Some("Train trip"), Some(other_id))
    );
    let (status, body) = server
        .call(
            "PATCH",
            &format!("{pages}/{other_id}"),
            &token,
            json!({"parent_id": id}),
        )
        .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("bad_parent"))
    );
    let replaced = server
        .ok(
            "PUT",
            &format!("{pages}/{id}/content"),
            &token,
            json!({"markdown": "Only this."}),
            StatusCode::OK,
        )
        .await;
    assert_eq!(replaced["markdown"], "Only this.\n");

    // Trash takes the page and what is under it out of the tree; restore brings it back.
    server
        .ok(
            "DELETE",
            &format!("{pages}/{other_id}"),
            &token,
            Value::Null,
            StatusCode::NO_CONTENT,
        )
        .await;
    let tree = server
        .ok("GET", &pages, &token, Value::Null, StatusCode::OK)
        .await;
    assert!(!tree.to_string().contains(&id));
    let (status, _) = server
        .call("GET", &format!("{pages}/{id}"), &token, Value::Null)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    server
        .ok(
            "POST",
            &format!("{pages}/{other_id}/restore"),
            &token,
            Value::Null,
            StatusCode::NO_CONTENT,
        )
        .await;
    server
        .ok(
            "GET",
            &format!("{pages}/{id}"),
            &token,
            Value::Null,
            StatusCode::OK,
        )
        .await;

    // A private page: its maker's token sees it, the bot does not.
    let secret = server
        .ok(
            "POST",
            &pages,
            &token,
            json!({"private": true, "name": "Diary", "markdown": "Dear diary"}),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(secret["private"], true);
    let secret_id = secret["id"].as_str().unwrap();
    server
        .ok(
            "GET",
            &format!("{pages}/{secret_id}"),
            &token,
            Value::Null,
            StatusCode::OK,
        )
        .await;
    let (status, _) = server
        .call("GET", &format!("{pages}/{secret_id}"), &bot, Value::Null)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let bot_tree = server
        .ok("GET", &pages, &bot, Value::Null, StatusCode::OK)
        .await;
    assert!(!bot_tree.to_string().contains(secret_id));
}

#[tokio::test]
async fn databases_give_rows_with_cells_worked_out() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let (session, ws, user) = server.sign_up().await;
    let (token, _) = server.token(&session, &ws, "personal", "write").await;
    let pages = format!("/api/v1/workspaces/{ws}/pages");
    let tree = server
        .ok("GET", &pages, &token, Value::Null, StatusCode::OK)
        .await;
    let general = tree["pages"][0]["id"].as_str().unwrap().to_owned();

    let made = server
        .ok(
            "POST",
            &pages,
            &token,
            json!({
                "parent_id": general, "name": "Orders", "kind": "database", "title_field": "Item",
                "fields": [
                    {"name": "Price", "type": "number"},
                    {"name": "Qty", "type": "number"},
                    {"name": "Status", "type": "select", "options": ["Open", {"name": "Done", "color": "green"}]},
                    {"name": "Total", "type": "formula", "formula": "prop(\"Price\") * prop(\"Qty\")"},
                    {"name": "Owner", "type": "person"},
                    {"name": "Due", "type": "date"},
                    {"name": "Steps", "type": "checklist"},
                ]
            }),
            StatusCode::CREATED,
        )
        .await;
    let orders = made["id"].as_str().unwrap().to_owned();
    let base = format!("/api/v1/workspaces/{ws}/databases/{orders}");
    let schema = server
        .ok("GET", &base, &token, Value::Null, StatusCode::OK)
        .await;
    assert_eq!(schema["fields"][0]["name"], "Item");
    assert_eq!(schema["fields"][0]["primary"], true);
    assert_eq!(schema["fields"].as_array().unwrap().len(), 8);
    assert_eq!(schema["views"][0]["layout"], "grid");

    // A bad formula is refused with its message.
    let (status, body) = server
        .call(
            "POST",
            &format!("{base}/fields"),
            &token,
            json!({"name": "Bad", "type": "formula", "formula": "1 +"}),
        )
        .await;
    assert_eq!(
        (status, body["message"].as_str()),
        (StatusCode::BAD_REQUEST, Some("The formula ends too early"))
    );

    // Rows by field name, options by name, people by email.
    let email: String = {
        let members = server
            .ok(
                "GET",
                &format!("/api/v1/workspaces/{ws}/members"),
                &token,
                Value::Null,
                StatusCode::OK,
            )
            .await;
        members[0]["email"].as_str().unwrap().to_owned()
    };
    let rows = server
        .ok(
            "POST",
            &format!("{base}/rows"),
            &token,
            json!({"rows": [
                {"cells": {"Item": "Lamp", "Price": 12.5, "Qty": 2, "Status": "done", "Owner": [email], "Due": "2026-12-24",
                           "Steps": [{"text": "pay", "done": true}, "ship"]}},
                {"cells": {"Item": "Desk", "Price": "100", "Qty": 1}},
                {"cells": {"Item": "Chair", "Price": 40, "Qty": 4, "Status": "Open"}},
            ]}),
            StatusCode::CREATED,
        )
        .await;
    let lamp = &rows["rows"][0];
    let lamp_id = lamp["id"].as_str().unwrap().to_owned();
    let field = |name: &str| {
        schema["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == name)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(lamp["title"], "Lamp");
    assert_eq!(lamp["cells"][field("Total")], 25.0);
    assert_eq!(lamp["cells"][field("Status")]["name"], "Done");
    assert_eq!(lamp["cells"][field("Status")]["color"], "green");
    assert_eq!(lamp["cells"][field("Owner")][0]["id"], user.to_string());
    assert_eq!(
        lamp["cells"][field("Steps")],
        json!([{"text": "pay", "done": true}, {"text": "ship", "done": false}])
    );
    assert_eq!(lamp["created_by"], user.to_string());

    let (status, body) = server
        .call(
            "POST",
            &format!("{base}/rows"),
            &token,
            json!({"cells": {"Status": "Lost"}}),
        )
        .await;
    assert_eq!(
        (status, body["message"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("\"Status\" has no option \"Lost\".")
        )
    );
    let (status, _) = server
        .call(
            "POST",
            &format!("{base}/rows"),
            &token,
            json!({"cells": {"Total": 3}}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Pages of rows, keyed by name.
    let page1 = server
        .ok(
            "GET",
            &format!("{base}/rows?limit=2&keys=name"),
            &token,
            Value::Null,
            StatusCode::OK,
        )
        .await;
    assert_eq!(page1["total"], 3);
    assert_eq!(page1["rows"].as_array().unwrap().len(), 2);
    assert_eq!(page1["rows"][1]["cells"]["Total"], 100.0);
    let cursor = page1["next_cursor"].as_str().unwrap();
    let page2 = server
        .ok(
            "GET",
            &format!("{base}/rows?limit=2&cursor={cursor}"),
            &token,
            Value::Null,
            StatusCode::OK,
        )
        .await;
    assert_eq!(page2["rows"][0]["title"], "Chair");
    assert!(page2["next_cursor"].is_null());

    // Change a cell; empty one.
    let changed = server
        .ok(
            "PATCH",
            &format!("{base}/rows/{lamp_id}"),
            &token,
            json!({"cells": {"Qty": 3, "Due": null}}),
            StatusCode::OK,
        )
        .await;
    assert_eq!(changed["cells"][field("Total")], 37.5);
    assert!(changed["cells"].get(field("Due")).is_none());

    // A sorted view pages through the order its first page saw, even as rows are added.
    let view = schema["views"][0]["id"].as_str().unwrap().to_owned();
    let sorted = server
        .ok(
            "PATCH",
            &format!("{base}/views/{view}"),
            &token,
            json!({"sorts": [{"field": "Total", "desc": true}]}),
            StatusCode::OK,
        )
        .await;
    assert_eq!(sorted["sorts"][0]["field_id"], field("Total"));
    let page = |cursor: Option<String>| {
        let url = match cursor {
            Some(c) => format!("{base}/rows?limit=1&keys=name&cursor={c}"),
            None => format!("{base}/rows?limit=1&keys=name"),
        };
        let (server, token) = (&server, &token);
        async move {
            server
                .ok("GET", &url, token, Value::Null, StatusCode::OK)
                .await
        }
    };
    let first = page(None).await;
    assert_eq!(first["rows"][0]["title"], "Chair");
    let cursor = first["next_cursor"].as_str().unwrap().to_owned();
    assert!(cursor.contains('.'), "a kept order: {cursor}");
    server
        .ok(
            "POST",
            &format!("{base}/rows"),
            &token,
            json!({"cells": {"Item": "Sofa", "Price": 900, "Qty": 1}}),
            StatusCode::CREATED,
        )
        .await;
    let second = page(Some(cursor)).await;
    assert_eq!(second["rows"][0]["title"], "Desk");
    assert_eq!(second["total"], 3);
    let third = page(second["next_cursor"].as_str().map(str::to_owned)).await;
    assert_eq!(third["rows"][0]["title"], "Lamp");
    assert!(third["next_cursor"].is_null());
    // A fresh first page sees the new row.
    let fresh = page(None).await;
    assert_eq!(
        (fresh["rows"][0]["title"].as_str(), fresh["total"].as_u64()),
        (Some("Sofa"), Some(4))
    );
    // A cursor that is not one, or one made up, is refused or starts again.
    let (status, _) = server
        .call(
            "GET",
            &format!("{base}/rows?cursor=zz.1"),
            &token,
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let gone = page(Some("abc.1".into())).await;
    assert_eq!(gone["rows"][0]["title"], "Chair");

    // A big database's schema is kept read, and a new row still shows at once.
    let big = server
        .ok(
            "POST",
            &pages,
            &token,
            json!({"parent_id": general, "name": "Big", "kind": "database"}),
            StatusCode::CREATED,
        )
        .await;
    let big = format!(
        "/api/v1/workspaces/{ws}/databases/{}",
        big["id"].as_str().unwrap()
    );
    let many: Vec<Value> = (0..500)
        .map(|i| json!({"cells": {"Name": format!("r{i}")}}))
        .collect();
    server
        .ok(
            "POST",
            &format!("{big}/rows"),
            &token,
            json!({"rows": many}),
            StatusCode::CREATED,
        )
        .await;
    let count = |db: &str| {
        let url = db.to_owned();
        let (server, token) = (&server, &token);
        async move {
            server
                .ok("GET", &url, token, Value::Null, StatusCode::OK)
                .await["row_count"]
                .clone()
        }
    };
    assert_eq!(count(&big).await, 500);
    assert_eq!(count(&big).await, 500);
    server
        .ok(
            "POST",
            &format!("{big}/rows"),
            &token,
            json!({"cells": {"Name": "one more"}}),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(count(&big).await, 501);

    // Filters: options by name; ops a field doesn't take are refused.
    let (status, body) = server
        .call(
            "PATCH",
            &format!("{base}/views/{view}"),
            &token,
            json!({"filters": [{"field": "Status", "op": "gt", "value": "Open"}]}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    server
        .ok(
            "PATCH",
            &format!("{base}/views/{view}"),
            &token,
            json!({"filters": [{"field": "Status", "op": "is", "value": "Open"}]}),
            StatusCode::OK,
        )
        .await;
    let open = page(None).await;
    assert_eq!(
        (open["rows"][0]["title"].as_str(), open["total"].as_u64()),
        (Some("Chair"), Some(1))
    );
    let sofa = fresh["rows"][0]["id"].as_str().unwrap().to_owned();
    server
        .ok(
            "PATCH",
            &format!("{base}/views/{view}"),
            &token,
            json!({"sorts": [], "filters": []}),
            StatusCode::OK,
        )
        .await;
    server
        .ok(
            "DELETE",
            &format!("{base}/rows/{sofa}"),
            &token,
            Value::Null,
            StatusCode::NO_CONTENT,
        )
        .await;

    // A second database links to the first and sums it up.
    let projects = server
        .ok(
            "POST",
            &pages,
            &token,
            json!({"parent_id": general, "name": "Projects", "kind": "database",
                   "fields": [{"name": "Orders", "type": "relation", "relation_database_id": orders}]}),
            StatusCode::CREATED,
        )
        .await;
    let pbase = format!(
        "/api/v1/workspaces/{ws}/databases/{}",
        projects["id"].as_str().unwrap()
    );
    server
        .ok(
            "POST",
            &format!("{pbase}/fields"),
            &token,
            json!({"name": "Spent", "type": "rollup", "rollup": {"relation_field": "Orders", "target_field": field("Total"), "calc": "sum"}}),
            StatusCode::CREATED,
        )
        .await;
    let all: Vec<String> = rows["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_owned())
        .collect();
    let p = server
        .ok(
            "POST",
            &format!("{pbase}/rows"),
            &token,
            json!({"cells": {"Name": "Office", "Orders": all}}),
            StatusCode::CREATED,
        )
        .await;
    let pid = p["rows"][0]["id"].as_str().unwrap();
    let got = server
        .ok(
            "GET",
            &format!("{pbase}/rows/{pid}?keys=name"),
            &token,
            Value::Null,
            StatusCode::OK,
        )
        .await;
    assert_eq!(got["cells"]["Spent"], 37.5 + 100.0 + 160.0);

    // Delete a row and a field.
    server
        .ok(
            "DELETE",
            &format!("{base}/rows/{lamp_id}"),
            &token,
            Value::Null,
            StatusCode::NO_CONTENT,
        )
        .await;
    let (status, _) = server
        .call(
            "GET",
            &format!("{base}/rows/{lamp_id}"),
            &token,
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    server
        .ok(
            "DELETE",
            &format!("{base}/fields/{}", field("Due")),
            &token,
            Value::Null,
            StatusCode::NO_CONTENT,
        )
        .await;
    let (status, body) = server
        .call(
            "DELETE",
            &format!("{base}/fields/{}", field("Item")),
            &token,
            Value::Null,
        )
        .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("primary_field"))
    );
    let schema = server
        .ok("GET", &base, &token, Value::Null, StatusCode::OK)
        .await;
    assert_eq!(schema["row_count"], 2);
    assert!(!schema.to_string().contains("\"Due\""));

    // The row docs hold the cells the app reads.
    let (status, _) = server
        .call(
            "PATCH",
            &format!("{base}/fields/{}", field("Price")),
            &token,
            json!({"name": "Unit price"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let read = server
        .ok(
            "GET",
            &format!("{base}/rows?keys=name"),
            &token,
            Value::Null,
            StatusCode::OK,
        )
        .await;
    assert_eq!(read["rows"][0]["cells"]["Unit price"], 100.0);
}

#[tokio::test]
async fn views_of_every_layout_are_made_changed_and_deleted() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let (session, ws, _) = server.sign_up().await;
    let (token, _) = server.token(&session, &ws, "personal", "write").await;
    let pages = format!("/api/v1/workspaces/{ws}/pages");
    let tree = server
        .ok("GET", &pages, &token, Value::Null, StatusCode::OK)
        .await;
    let general = tree["pages"][0]["id"].as_str().unwrap().to_owned();
    let made = server
        .ok(
            "POST",
            &pages,
            &token,
            json!({"parent_id": general, "name": "Plan", "kind": "database", "fields": [
                {"name": "Start", "type": "date"}, {"name": "End", "type": "date"},
                {"name": "Photos", "type": "media"}, {"name": "Stage", "type": "select", "options": ["A"]}
            ]}),
            StatusCode::CREATED,
        )
        .await;
    let base = format!(
        "/api/v1/workspaces/{ws}/databases/{}",
        made["id"].as_str().unwrap()
    );
    let schema = server
        .ok("GET", &base, &token, Value::Null, StatusCode::OK)
        .await;
    let field = |name: &str| {
        schema["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == name)
            .unwrap()["id"]
            .clone()
    };

    let timeline = server
        .ok(
            "POST",
            &format!("{base}/views"),
            &token,
            json!({"name": "Roadmap", "layout": "timeline"}),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(
        (
            timeline["date_field"].clone(),
            timeline["end_field"].clone()
        ),
        (field("Start"), field("End"))
    );
    let gallery = server
        .ok(
            "POST",
            &format!("{base}/views"),
            &token,
            json!({"name": "Photos", "layout": "gallery"}),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(gallery["cover_field"], field("Photos"));
    let list = server
        .ok(
            "POST",
            &format!("{base}/views"),
            &token,
            json!({"name": "All", "layout": "list"}),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(list["layout"], "list");
    let (status, body) = server
        .call(
            "POST",
            &format!("{base}/views"),
            &token,
            json!({"name": "X", "layout": "mindmap"}),
        )
        .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("bad_layout"))
    );

    // Change by field name; null clears; a field of the wrong type is refused.
    let tid = timeline["id"].as_str().unwrap();
    let changed = server
        .ok(
            "PATCH",
            &format!("{base}/views/{tid}"),
            &token,
            json!({"name": "Plan", "end_field": null, "date_field": "End"}),
            StatusCode::OK,
        )
        .await;
    assert_eq!(changed["name"], "Plan");
    assert_eq!(changed["date_field"], field("End"));
    assert!(changed.get("end_field").is_none());
    let (status, _) = server
        .call(
            "PATCH",
            &format!("{base}/views/{tid}"),
            &token,
            json!({"date_field": "Stage"}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Delete all but one; the last stays.
    let views = server
        .ok("GET", &base, &token, Value::Null, StatusCode::OK)
        .await["views"]
        .clone();
    let ids: Vec<&str> = views
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 4);
    for id in &ids[1..] {
        server
            .ok(
                "DELETE",
                &format!("{base}/views/{id}"),
                &token,
                Value::Null,
                StatusCode::NO_CONTENT,
            )
            .await;
    }
    let (status, body) = server
        .call(
            "DELETE",
            &format!("{base}/views/{}", ids[0]),
            &token,
            Value::Null,
        )
        .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("last_view"))
    );
}

#[tokio::test]
async fn reminders_follow_their_dates_and_fire_once() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let (session, ws, _) = server.sign_up().await;
    let (token, _) = server.token(&session, &ws, "personal", "write").await;
    let pages = format!("/api/v1/workspaces/{ws}/pages");
    let tree = server
        .ok("GET", &pages, &token, Value::Null, StatusCode::OK)
        .await;
    let general = tree["pages"][0]["id"].as_str().unwrap().to_owned();
    let made = server
        .ok(
            "POST",
            &pages,
            &token,
            json!({"parent_id": general, "name": "Tasks", "kind": "database", "fields": [{"name": "Due", "type": "date"}]}),
            StatusCode::CREATED,
        )
        .await;
    let db_id = made["id"].as_str().unwrap().to_owned();
    let base = format!("/api/v1/workspaces/{ws}/databases/{db_id}");
    let row = server
        .ok(
            "POST",
            &format!("{base}/rows"),
            &token,
            json!({"cells": {"Name": "File taxes", "Due": "2030-04-15"}}),
            StatusCode::CREATED,
        )
        .await;
    let row_id = row["rows"][0]["id"].as_str().unwrap().to_owned();
    let reminders = format!("/api/v1/workspaces/{ws}/reminders");

    // A day before, at 9:00 in Kolkata: 03:30 UTC on the 14th.
    let r = server
        .ok(
            "POST",
            &reminders,
            &token,
            json!({"oid": row_id, "database_id": db_id, "field_id": "Due", "before_minutes": 1440, "time_zone": "Asia/Kolkata", "note": "Gather receipts"}),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(r["remind_at"], "2030-04-14T03:30:00Z");
    let (status, body) = server
        .call("POST", &reminders, &token, json!({"oid": row_id, "database_id": db_id, "field_id": "Name", "time_zone": "Asia/Kolkata"}))
        .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("bad_reminder"))
    );
    let (status, _) = server
        .call("POST", &reminders, &token, json!({"oid": row_id, "database_id": db_id, "field_id": "Due", "time_zone": "Mars/Base"}))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // The date moves (here through the API; the app's edits are updates too): so does the reminder.
    server
        .ok(
            "PATCH",
            &format!("{base}/rows/{row_id}"),
            &token,
            json!({"cells": {"Due": "2030-05-01"}}),
            StatusCode::OK,
        )
        .await;
    while doctree_server::reminders::refresh_pass(&server.db)
        .await
        .unwrap()
        > 0
    {}
    let list = server
        .ok(
            "GET",
            &format!("{reminders}?oid={row_id}"),
            &token,
            Value::Null,
            StatusCode::OK,
        )
        .await;
    assert_eq!(list["reminders"][0]["remind_at"], "2030-04-30T03:30:00Z");
    // Emptied: no time, nothing fires.
    server
        .ok(
            "PATCH",
            &format!("{base}/rows/{row_id}"),
            &token,
            json!({"cells": {"Due": null}}),
            StatusCode::OK,
        )
        .await;
    while doctree_server::reminders::refresh_pass(&server.db)
        .await
        .unwrap()
        > 0
    {}
    let list = server
        .ok(
            "GET",
            &format!("{reminders}?oid={row_id}"),
            &token,
            Value::Null,
            StatusCode::OK,
        )
        .await;
    assert!(list["reminders"][0]["remind_at"].is_null());

    // A page reminder that is due now fires once: the inbox and an email.
    let note = server
        .ok(
            "POST",
            &pages,
            &token,
            json!({"parent_id": general, "name": "Renew passport"}),
            StatusCode::CREATED,
        )
        .await;
    let page_id = note["id"].as_str().unwrap();
    let past = time::OffsetDateTime::now_utc() - time::Duration::minutes(1);
    let past = past
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    let due = server
        .ok("POST", &reminders, &token, json!({"oid": page_id, "remind_at": past, "time_zone": "UTC", "note": "Before the trip"}), StatusCode::CREATED)
        .await;
    let mails = server.outbox.lock().unwrap().len();
    // Other tests' reminders may fire too; ours must be among them, and only once.
    doctree_server::reminders::fire_pass(&server.state)
        .await
        .unwrap();
    doctree_server::reminders::fire_pass(&server.state)
        .await
        .unwrap();
    let (status, inbox) = {
        let req = Request::get(format!("/api/workspaces/{ws}/inbox"))
            .header("authorization", format!("Bearer {session}"))
            .body(Body::empty())
            .unwrap();
        let res = server.app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice::<Value>(&bytes).unwrap())
    };
    assert_eq!(status, StatusCode::OK);
    let entries: Vec<&Value> = inbox["notifications"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["kind"] == "reminder")
        .collect();
    assert_eq!(entries.len(), 1, "{inbox}");
    assert_eq!(entries[0]["oid"], page_id);
    assert_eq!(entries[0]["body"], "Before the trip");
    assert_eq!(entries[0]["reminderId"], due["id"]);
    let sent: Vec<_> = server.outbox.lock().unwrap()[mails..]
        .iter()
        .filter(|m| m.subject == "Reminder: \"Renew passport\"")
        .cloned()
        .collect();
    assert_eq!(sent.len(), 1);
    assert!(
        sent[0].body.contains("Before the trip")
            && sent[0].body.contains(&format!("/w/{ws}/p/{page_id}"))
    );
    let list = server
        .ok(
            "GET",
            &format!("{reminders}?oid={page_id}"),
            &token,
            Value::Null,
            StatusCode::OK,
        )
        .await;
    assert!(list["reminders"][0]["fired_at"].is_string());

    // Deleting one; someone else's cannot be deleted.
    let rid = r["id"].as_str().unwrap();
    let (other, other_ws, _) = server.sign_up().await;
    let (status, _) = server
        .call(
            "DELETE",
            &format!("/api/v1/workspaces/{other_ws}/reminders/{rid}"),
            &other,
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    server
        .ok(
            "DELETE",
            &format!("{reminders}/{rid}"),
            &token,
            Value::Null,
            StatusCode::NO_CONTENT,
        )
        .await;
}

#[tokio::test]
async fn link_previews_refuse_private_addresses() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let (session, ws, _) = server.sign_up().await;
    let (token, _) = server.token(&session, &ws, "personal", "read").await;
    let preview = |url: &str| {
        format!(
            "/api/v1/workspaces/{ws}/link-preview?url={}",
            urlencode(url)
        )
    };
    // The cloud's metadata service, and loopback by address and by name.
    for url in [
        "http://169.254.169.254/latest/meta-data/",
        "http://127.0.0.1/",
        "http://localhost/",
    ] {
        let (status, body) = server.call("GET", &preview(url), &token, Value::Null).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some("blocked_url")),
            "{url}"
        );
    }
    // The server itself is on an unusual port: refused before any lookup.
    let own = format!("http://{}/health", server.addr);
    let (status, body) = server
        .call("GET", &preview(&own), &token, Value::Null)
        .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("bad_url"))
    );
    let (status, body) = server
        .call("GET", &preview("file:///etc/passwd"), &token, Value::Null)
        .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("bad_url"))
    );
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[tokio::test]
async fn pages_export_as_safe_html_or_markdown() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let (session, ws, _) = server.sign_up().await;
    let (token, _) = server.token(&session, &ws, "personal", "read").await;
    let pages = format!("/api/v1/workspaces/{ws}/pages");
    let tree = server
        .ok("GET", &pages, &session, Value::Null, StatusCode::OK)
        .await;
    let general = tree["pages"][0]["id"].as_str().unwrap().to_owned();
    let md = "## Agenda\n\n- [x] Rooms\n\nTry <script>alert(1)</script> and [this](javascript:alert(1)).\n";
    let page = server
        .ok(
            "POST",
            &pages,
            &session,
            json!({"parent_id": general, "name": "Offsite: day 1", "markdown": md}),
            StatusCode::CREATED,
        )
        .await;
    let id = page["id"].as_str().unwrap();

    let get = |format: &str| {
        let req = Request::builder()
            .uri(format!("{pages}/{id}/export?format={format}"))
            .header("authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let app = server.app.clone();
        async move {
            let res = app.oneshot(req).await.unwrap();
            let status = res.status();
            let h = |k: &str| {
                res.headers()
                    .get(k)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_owned()
            };
            let (kind, disposition) = (h("content-type"), h("content-disposition"));
            let body =
                String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec())
                    .unwrap();
            (status, kind, disposition, body)
        }
    };
    let (status, kind, disposition, html) = get("html").await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert_eq!(kind, "text/html; charset=utf-8");
    assert_eq!(disposition, "attachment; filename=\"Offsite_ day 1.html\"");
    assert!(
        html.contains("<title>Offsite: day 1</title>") && html.contains("<h2>Agenda</h2>"),
        "{html}"
    );
    assert!(
        !html.contains("<script") && !html.contains("javascript:"),
        "{html}"
    );

    let (status, kind, _, text) = get("markdown").await;
    assert_eq!(
        (status, kind.as_str()),
        (StatusCode::OK, "text/markdown; charset=utf-8")
    );
    assert!(
        text.starts_with("# Offsite: day 1\n\n## Agenda\n"),
        "{text}"
    );

    assert_eq!(get("pdf").await.0, StatusCode::BAD_REQUEST);
    // Databases are read as rows, not exported this way.
    let db = server
        .ok(
            "POST",
            &pages,
            &session,
            json!({"parent_id": general, "name": "Tasks", "kind": "database"}),
            StatusCode::CREATED,
        )
        .await;
    let (status, body) = server
        .call(
            "GET",
            &format!("{pages}/{}/export", db["id"].as_str().unwrap()),
            &token,
            Value::Null,
        )
        .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("not_a_document"))
    );
}

#[tokio::test]
async fn confluence_exports_are_imported_with_their_tree_links_and_attachments() {
    use std::io::Write as _;
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let (session, ws, _) = server.sign_up().await;
    let (token, _) = server.token(&session, &ws, "personal", "write").await;
    let pages = format!("/api/v1/workspaces/{ws}/pages");

    // A space exported as HTML: the index's tree, two pages, a picture and a PDF.
    let png: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, b'I', b'H', b'D', b'R', 0,
        0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0,
    ];
    let page = |title: &str, body: &str| {
        format!(
            r#"<html><body><div id="breadcrumbs"><span class="first"><a href="index.html">Team</a></span></div>
<span id="title-text">Team : {title}</span><div id="main-content">{body}</div>
<div class="pageSection"><h2 id="attachments">Attachments:</h2>
<a href="attachments/11/21.png">dot.png</a><a href="attachments/11/22.pdf">plan.pdf</a></div></body></html>"#
        )
        .into_bytes()
    };
    let files: Vec<(&str, Vec<u8>)> = vec![
        (
            "TEAM/index.html",
            br#"<html><body><h2 class="pageSectionTitle">Available Pages:</h2>
<ul><li><a href="Team-Home_11.html">Team Home</a><ul><li><a href="12.html">Runbook</a></li></ul></li></ul>
</body></html>"#
                .to_vec(),
        ),
        (
            "TEAM/Team-Home_11.html",
            page(
                "Team Home",
                r#"<p>Read the <a href="12.html">Runbook</a>.</p>
<p><span class="confluence-embedded-file-wrapper"><img class="confluence-embedded-image" src="attachments/11/21.png"></span></p>"#,
            ),
        ),
        ("TEAM/12.html", page("Runbook", "<h2>Steps</h2><ol><li>Restart</li></ol>")),
        ("TEAM/attachments/11/21.png", png.to_vec()),
        ("TEAM/attachments/11/22.pdf", b"%PDF-1.4 hello".to_vec()),
    ];
    let mut out = std::io::Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(&mut out);
    for (name, bytes) in &files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
    let post = |body: Vec<u8>| {
        Request::builder()
            .method("POST")
            .uri(format!("/api/v1/workspaces/{ws}/import/confluence"))
            .header("content-type", "application/zip")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(body))
            .unwrap()
    };
    let res = server
        .app
        .clone()
        .oneshot(post(out.into_inner()))
        .await
        .unwrap();
    let status = res.status();
    let made: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(status, StatusCode::CREATED, "{made}");
    assert_eq!(
        (&made["pages"], &made["files"], &made["missing_files"]),
        (&json!(2), &json!(2), &json!(0))
    );

    let tree = server
        .ok("GET", &pages, &token, Value::Null, StatusCode::OK)
        .await;
    let find = |name: &str| {
        tree["pages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .unwrap_or_else(|| panic!("no page {name}: {tree}"))
            .clone()
    };
    let (home, runbook) = (find("Team Home"), find("Runbook"));
    assert_eq!(made["first_id"], home["id"]);
    assert_eq!(runbook["parent_id"], home["id"]);
    let md = |id: &Value| {
        let url = format!("{pages}/{}", id.as_str().unwrap());
        let server = &server;
        let token = &token;
        async move {
            server
                .ok("GET", &url, token, Value::Null, StatusCode::OK)
                .await["markdown"]
                .as_str()
                .unwrap()
                .to_owned()
        }
    };
    let home_md = md(&home["id"]).await;
    assert!(home_md.contains("Read the Runbook."), "{home_md}");
    assert!(home_md.contains("![](doctree-file:"), "{home_md}");
    assert!(home_md.contains("📎 plan.pdf"), "{home_md}");
    let runbook_md = md(&runbook["id"]).await;
    assert!(
        runbook_md.contains("## Steps") && runbook_md.contains("1. Restart"),
        "{runbook_md}"
    );
    // The link is a mention of the page.
    let stored: Vec<Vec<u8>> =
        doctree_db::sqlx::query_scalar("SELECT update FROM collab_update WHERE oid = $1")
            .bind(Uuid::parse_str(home["id"].as_str().unwrap()).unwrap())
            .fetch_all(&server.db)
            .await
            .unwrap();
    assert!(String::from_utf8_lossy(&stored.concat()).contains(runbook["id"].as_str().unwrap()));

    // Not an export.
    let res = server
        .app
        .clone()
        .oneshot(post(b"hello".to_vec()))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let mut out = std::io::Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(&mut out);
    zip.start_file("a.md", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"# A").unwrap();
    zip.finish().unwrap();
    let res = server
        .app
        .clone()
        .oneshot(post(out.into_inner()))
        .await
        .unwrap();
    let body: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(body["error"], "bad_export");
}

#[tokio::test]
async fn notion_exports_are_imported_with_links_pictures_and_databases() {
    use std::io::Write as _;
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let (session, ws, _) = server.sign_up().await;
    let (token, _) = server.token(&session, &ws, "personal", "write").await;
    let pages = format!("/api/v1/workspaces/{ws}/pages");
    let tree = server
        .ok("GET", &pages, &token, Value::Null, StatusCode::OK)
        .await;
    let general = tree["pages"][0]["id"].as_str().unwrap().to_owned();

    // An export as Notion makes it: a page, a page in it, a database with a row's page, a picture.
    const ID: &str = "0123456789abcdef0123456789abcdef";
    let png: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, b'I', b'H', b'D', b'R', 0,
        0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0,
    ];
    let files: Vec<(String, Vec<u8>)> = vec![
        (
            format!("Home {ID}.md"),
            format!(
                "# Home\n\nWelcome.\n\n[Child](Home%20{ID}/Child%20{ID}.md)\n\nSee [the tasks](Home%20{ID}/Tasks%20{ID}.csv).\n\n![A dot](Home%20{ID}/dot.png)\n"
            )
            .into_bytes(),
        ),
        (format!("Home {ID}/Child {ID}.md"), b"# Child\n\nHi.\n".to_vec()),
        (format!("Home {ID}/dot.png"), png.to_vec()),
        (
            format!("Home {ID}/Tasks {ID}_all.csv"),
            b"Name,Status,Done\nShip,Done,Yes\nPlan,Open,No\nTest,Done,No\nLaunch,Open,No\n"
                .to_vec(),
        ),
        (
            format!("Home {ID}/Tasks {ID}/Ship {ID}.md"),
            b"# Ship\n\nStatus: Done\n\nShip **it**.\n".to_vec(),
        ),
    ];
    // Notion splits exports into ZIPs inside the ZIP.
    let zip_of = |files: &[(String, Vec<u8>)]| {
        let mut out = std::io::Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(&mut out);
        for (name, bytes) in files {
            zip.start_file(name.as_str(), zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
        out.into_inner()
    };
    let export = zip_of(&[("Export-Part-1.zip".to_owned(), zip_of(&files))]);
    let req = Request::builder()
        .method("POST")
        .uri(format!(
            "/api/v1/workspaces/{ws}/import/notion?parent_id={general}"
        ))
        .header("content-type", "application/zip")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(export))
        .unwrap();
    let res = server.app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let made: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(status, StatusCode::CREATED, "{made}");
    assert_eq!(
        (
            &made["pages"],
            &made["databases"],
            &made["rows"],
            &made["missing_pictures"]
        ),
        (&json!(2), &json!(1), &json!(4), &json!(0))
    );

    let tree = server
        .ok("GET", &pages, &token, Value::Null, StatusCode::OK)
        .await;
    let find = |name: &str| {
        tree["pages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .unwrap_or_else(|| panic!("no page {name}: {tree}"))
            .clone()
    };
    let (home, child, tasks) = (find("Home"), find("Child"), find("Tasks"));
    assert_eq!(made["first_id"], home["id"]);
    assert_eq!(home["parent_id"], general);
    assert_eq!(child["parent_id"], home["id"]);
    assert_eq!(
        (&tasks["parent_id"], &tasks["kind"]),
        (&home["id"], &json!("database"))
    );

    // Links are page mentions (a lone one is the child page's block), the picture is stored.
    let home_md = server
        .ok(
            "GET",
            &format!("{pages}/{}", home["id"].as_str().unwrap()),
            &token,
            Value::Null,
            StatusCode::OK,
        )
        .await["markdown"]
        .as_str()
        .unwrap()
        .to_owned();
    let tasks_id = tasks["id"].as_str().unwrap();
    assert!(
        home_md.contains("📄 Child") && home_md.contains("See Tasks."),
        "{home_md}"
    );
    assert!(home_md.contains("![A dot](doctree-file:"), "{home_md}");
    // In the doc itself: a page block for the child, and a mention of the database.
    let stored: Vec<Vec<u8>> =
        doctree_db::sqlx::query_scalar("SELECT update FROM collab_update WHERE oid = $1")
            .bind(Uuid::parse_str(home["id"].as_str().unwrap()).unwrap())
            .fetch_all(&server.db)
            .await
            .unwrap();
    let stored = String::from_utf8_lossy(&stored.concat()).into_owned();
    for id in [tasks_id, child["id"].as_str().unwrap()] {
        assert!(stored.contains(id), "{id} is not in the page");
    }
    let files: i64 =
        doctree_db::sqlx::query_scalar("SELECT count(*) FROM file_object WHERE workspace_id = $1")
            .bind(Uuid::parse_str(&ws).unwrap())
            .fetch_one(&server.db)
            .await
            .unwrap();
    assert_eq!(files, 1);

    // The database: typed fields, rows, and the row's page as its body.
    let base = format!("/api/v1/workspaces/{ws}/databases/{tasks_id}");
    let schema = server
        .ok("GET", &base, &token, Value::Null, StatusCode::OK)
        .await;
    let kinds: Vec<(String, String)> = schema["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["name"].as_str().unwrap().into(),
                f["type"].as_str().unwrap().into(),
            )
        })
        .collect();
    assert_eq!(
        kinds,
        vec![
            ("Name".into(), "text".into()),
            ("Status".into(), "select".into()),
            ("Done".into(), "checkbox".into())
        ]
    );
    let rows = server
        .ok(
            "GET",
            &format!("{base}/rows?keys=name"),
            &token,
            Value::Null,
            StatusCode::OK,
        )
        .await;
    assert_eq!(rows["total"], 4);
    let ship = &rows["rows"][0];
    assert_eq!(
        (
            &ship["title"],
            &ship["cells"]["Status"]["name"],
            &ship["cells"]["Done"]
        ),
        (&json!("Ship"), &json!("Done"), &json!(true))
    );
    // Rows' bodies: the imported one, without the properties Notion repeats in it.
    let body_of = |row: &str| format!("{base}/rows/{row}/body");
    let ship_id = ship["id"].as_str().unwrap();
    let got = server
        .ok(
            "GET",
            &body_of(ship_id),
            &token,
            Value::Null,
            StatusCode::OK,
        )
        .await;
    assert_eq!(
        (got["id"].as_str(), got["markdown"].as_str()),
        (Some(ship_id), Some("Ship **it**.\n"))
    );

    // A row without one has an empty body; writing makes it, then adds to it.
    let plan_id = rows["rows"][1]["id"].as_str().unwrap();
    let got = server
        .ok(
            "GET",
            &body_of(plan_id),
            &token,
            Value::Null,
            StatusCode::OK,
        )
        .await;
    assert_eq!(got["markdown"], "");
    server
        .ok(
            "PUT",
            &body_of(plan_id),
            &token,
            json!({"markdown": "# Steps\n\n- [ ] draft"}),
            StatusCode::OK,
        )
        .await;
    let got = server
        .ok(
            "POST",
            &body_of(plan_id),
            &token,
            json!({"markdown": "Then review."}),
            StatusCode::OK,
        )
        .await;
    assert_eq!(got["markdown"], "# Steps\n\n- [ ] draft\n\nThen review.\n");
    let got = server
        .ok(
            "PUT",
            &body_of(plan_id),
            &token,
            json!({"markdown": "Done."}),
            StatusCode::OK,
        )
        .await;
    assert_eq!(got["markdown"], "Done.\n");
    // The app's body doc for the row: the same one.
    let made: Option<String> =
        doctree_db::sqlx::query_scalar("SELECT kind::text FROM collab WHERE oid = $1")
            .bind(Uuid::new_v5(&Uuid::parse_str(plan_id).unwrap(), b"body"))
            .fetch_optional(&server.db)
            .await
            .unwrap();
    assert_eq!(made.as_deref(), Some("document"));

    // Not a row of this database; read-only tokens do not write.
    let other = Uuid::new_v4().to_string();
    server
        .ok(
            "GET",
            &body_of(&other),
            &token,
            Value::Null,
            StatusCode::NOT_FOUND,
        )
        .await;
    let (reader, _) = server.token(&session, &ws, "personal", "read").await;
    server
        .ok(
            "PUT",
            &body_of(plan_id),
            &reader,
            json!({"markdown": "x"}),
            StatusCode::FORBIDDEN,
        )
        .await;

    // Not a ZIP.
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/workspaces/{ws}/import/notion"))
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from("hello"))
        .unwrap();
    let res = server.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn appearance_is_kept_on_the_account() {
    let Some(server) = start().await else {
        return eprintln!("DATABASE_URL not set: skipped");
    };
    let (session, ws, _) = server.sign_up().await;
    let me = server
        .ok("GET", "/api/me", &session, Value::Null, StatusCode::OK)
        .await;
    assert_eq!(me["appearance"], "system");
    // The app sets it; the name stays.
    let user = server
        .ok(
            "PATCH",
            "/api/me",
            &session,
            json!({"appearance": "dark"}),
            StatusCode::OK,
        )
        .await;
    assert_eq!(user["name"], me["user"]["name"]);
    let (status, _) = server
        .call("PATCH", "/api/me", &session, json!({"appearance": "blue"}))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // The API reads and sets it; a read-only token only reads.
    let (write, _) = server.token(&session, &ws, "personal", "write").await;
    let (read, _) = server.token(&session, &ws, "personal", "read").await;
    let prefs = "/api/v1/me/preferences";
    let got = server
        .ok("GET", prefs, &read, Value::Null, StatusCode::OK)
        .await;
    assert_eq!(got["appearance"], "dark");
    let (status, _) = server
        .call("PATCH", prefs, &read, json!({"appearance": "light"}))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    server
        .ok(
            "PATCH",
            prefs,
            &write,
            json!({"appearance": "light"}),
            StatusCode::OK,
        )
        .await;
    let me = server
        .ok("GET", "/api/me", &session, Value::Null, StatusCode::OK)
        .await;
    assert_eq!(me["appearance"], "light");
}
