mod common;

use axum::http::StatusCode;
use catnap::core::auth::list_tokens;
use common::web::*;
use serde_json::json;

fn mint<'a>(name: &'a str, password: &'a str) -> [(&'a str, &'a str); 3] {
    [("name", name), ("scope", "write"), ("password", password)]
}

fn plaintext(html: &str) -> String {
    let i = html.find("catnap_").expect("token shown");
    html[i..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect()
}

async fn mcp_status(a: &Web, token: &str) -> StatusCode {
    use common::mcp::{NEW, post, tool_body};
    let req = post(
        Some(token),
        &[
            ("mcp-protocol-version", NEW),
            ("mcp-method", "tools/call"),
            ("mcp-name", "list_projects"),
        ],
        tool_body("list_projects", json!({}), true),
    );
    send(a, req).await.status()
}

#[tokio::test]
async fn settings_lists_tokens() {
    let a = app().await;
    let au = login(&a).await;
    catnap::core::auth::create_token(&a.store, 1, "claude-code", catnap::core::auth::Scope::Read)
        .await
        .unwrap();
    let res = get_as(&a, "/settings", &au).await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = body(res).await;
    assert!(html.contains("claude-code") && html.contains("read"));
}

#[tokio::test]
async fn mint_requires_password() {
    let a = app().await;
    let au = login(&a).await;
    let res = post_form(&a, "/settings/tokens", &mint("bot", "wrong password"), &au).await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(list_tokens(&a.store, 1).await.unwrap().is_empty());
}

#[tokio::test]
async fn mint_shows_plaintext_once() {
    let a = app().await;
    let au = login(&a).await;
    let res = post_form(&a, "/settings/tokens", &mint("bot", PASSWORD), &au).await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = body(res).await;
    let token = plaintext(&html);
    assert_eq!(token.len(), "catnap_".len() + 43, "{token}");
    let list = body(get_as(&a, "/settings", &au).await).await;
    assert!(!list.contains(&token));
    let prefix = &list_tokens(&a.store, 1).await.unwrap()[0].prefix;
    assert!(list.contains(prefix.as_str()));
    assert_eq!(mcp_status(&a, &token).await, StatusCode::OK);
}

#[tokio::test]
async fn mint_response_not_cached() {
    let a = app().await;
    let au = login(&a).await;
    let res = post_form(&a, "/settings/tokens", &mint("bot", PASSWORD), &au).await;
    assert_eq!(header(&res, "cache-control"), "no-store");
}

#[tokio::test]
async fn revoke_token() {
    let a = app().await;
    let au = login(&a).await;
    let html = body(post_form(&a, "/settings/tokens", &mint("bot", PASSWORD), &au).await).await;
    let token = plaintext(&html);
    let res = post_form(&a, "/settings/tokens/bot/revoke", &[], &au).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(mcp_status(&a, &token).await, StatusCode::UNAUTHORIZED);
    let res = post_form(&a, "/settings/tokens/bot/revoke", &[], &au).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn invalid_token_name_422() {
    let a = app().await;
    let au = login(&a).await;
    let res = post_form(&a, "/settings/tokens", &mint("Has Spaces", PASSWORD), &au).await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let res = post_form(
        &a,
        "/settings/tokens",
        &[("name", "ok"), ("scope", "admin"), ("password", PASSWORD)],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
}
