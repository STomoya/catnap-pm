mod common;

use axum::body::Body;
use axum::http::StatusCode;
use catnap::core::auth::{self, Scope};
use common::web::*;
use tower::ServiceExt;

/// Every route behind the session. Later tasks append theirs: (method, path).
const ROUTES: &[(&str, &str)] = &[
    ("GET", "/"),
    ("GET", "/projects"),
    ("GET", "/settings"),
    ("GET", "/no-such-page"),
    ("POST", "/logout"),
    ("POST", "/ui/theme"),
    ("POST", "/projects"),
    ("GET", "/go?project=CAT"),
    ("GET", "/p/CAT/list"),
    ("GET", "/search?q=x"),
    ("PATCH", "/ui/tasks/CAT-1"),
    ("POST", "/ui/tasks"),
    ("GET", "/t/CAT-1"),
    ("POST", "/ui/tasks/CAT-1/edit"),
    ("POST", "/ui/tasks/CAT-1/comments"),
    ("POST", "/ui/tasks/CAT-1/archive"),
    ("POST", "/ui/tasks/CAT-1/unarchive"),
    ("GET", "/p/CAT/board"),
    ("POST", "/ui/tasks/CAT-1/move"),
    ("POST", "/ui/filters"),
    ("POST", "/ui/filters/x/delete"),
    ("POST", "/settings/tokens"),
    ("POST", "/settings/tokens/x/revoke"),
    ("GET", "/activity"),
    ("POST", "/ui/events/1/undo"),
    ("GET", "/p/CAT/docs"),
    ("GET", "/p/CAT/docs/edit"),
    ("POST", "/ui/docs/CAT"),
    ("POST", "/ui/docs/CAT/restore"),
    ("POST", "/ui/docs/CAT/archive"),
    ("GET", "/notes"),
    ("GET", "/clipboard"),
    ("GET", "/ui/clipboard/rev"),
    ("POST", "/ui/notes"),
    ("PUT", "/ui/notes/1"),
    ("POST", "/ui/notes/1/archive"),
    ("POST", "/ui/notes/1/restore"),
    ("POST", "/ui/notes/1/versions/1/restore"),
    ("POST", "/ui/notes/preview"),
    ("PUT", "/ui/clipboard"),
    ("POST", "/ui/clipboard/clear"),
];

async fn post_login(a: &Web, password: &str) -> axum::http::Response<Body> {
    send(
        a,
        req("POST", "/login")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(format!("password={}", enc(password))))
            .unwrap(),
    )
    .await
}

async fn set_pw(a: &Web) {
    auth::set_password(&a.store, 1, auth::hash_password(PASSWORD).unwrap())
        .await
        .unwrap();
}

#[tokio::test]
async fn login_page_is_public() {
    let a = app().await;
    let res = get(&a, "/login").await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(header(&res, "content-security-policy").starts_with("default-src 'self'"));
    let html = body(res).await;
    assert!(html.contains(r#"type="password""#));
    assert!(html.contains(r#"<link rel="icon" type="image/svg+xml" href="/favicon.svg">"#));
    assert!(html.contains("/logo.svg"));
    assert!(!html.contains("style="), "no inline styles under the CSP");
}

#[tokio::test]
async fn login_sets_strict_httponly_cookie() {
    let a = app().await;
    set_pw(&a).await;
    let res = post_login(&a, PASSWORD).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(header(&res, "location"), "/");
    let c = set_cookie(&res, "catnap_session");
    assert!(c.contains("HttpOnly"), "{c}");
    assert!(c.contains("SameSite=Strict"), "{c}");
    assert!(c.contains("Path=/"), "{c}");
    assert!(!c.contains("Secure"), "{c}");
}

#[tokio::test]
async fn login_redirects_to_safe_next_only() {
    let a = app().await;
    set_pw(&a).await;
    for (next, want) in [
        ("/p/CAT/list?x=1", "/p/CAT/list?x=1"),
        ("//evil.example", "/"),
        ("https://evil.example", "/"),
        ("/\t/evil.example", "/"),
        ("/\n/evil.example", "/"),
        ("/ /evil.example", "/"),
        ("/\\evil.example", "/"),
    ] {
        let res = send(
            &a,
            req("POST", "/login")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!(
                    "password={}&next={}",
                    enc(PASSWORD),
                    enc(next)
                )))
                .unwrap(),
        )
        .await;
        assert_eq!(header(&res, "location"), want, "{next}");
    }
}

#[tokio::test]
async fn cookie_secure_when_public_url_https() {
    let a = app_with(|c| c.server.public_url = Some("https://catnap.example.ts.net".into())).await;
    set_pw(&a).await;
    let res = post_login(&a, PASSWORD).await;
    assert!(set_cookie(&res, "catnap_session").contains("Secure"));
}

#[tokio::test]
async fn wrong_password_shows_error_422() {
    let a = app().await;
    set_pw(&a).await;
    let res = post_login(&a, "nope").await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(set_cookie(&res, "catnap_session"), "");
    assert!(body(res).await.contains("wrong password"));
}

#[tokio::test]
async fn login_rate_limited_globally() {
    let a = app_with(|c| c.auth.login_failures_per_minute = 3).await;
    set_pw(&a).await;
    for _ in 0..3 {
        assert_eq!(
            post_login(&a, "nope").await.status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    assert_eq!(
        post_login(&a, PASSWORD).await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
}

// Each check costs ~19 MiB of Argon2 memory, so the limit must hold for parallel attempts too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_failed_logins_cannot_exceed_the_limit() {
    let a = app_with(|c| c.auth.login_failures_per_minute = 3).await;
    set_pw(&a).await;
    let attempts: Vec<_> = (0..20)
        .map(|_| {
            let r = req("POST", "/login")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("password=nope"))
                .unwrap();
            tokio::spawn(a.router.clone().oneshot(r))
        })
        .collect();
    let mut checked = 0;
    for t in attempts {
        if t.await.unwrap().unwrap().status() == StatusCode::UNPROCESSABLE_ENTITY {
            checked += 1;
        }
    }
    assert!(checked <= 3, "{checked} password checks ran");
}

#[tokio::test]
async fn successful_logins_do_not_use_up_the_limit() {
    let a = app_with(|c| c.auth.login_failures_per_minute = 2).await;
    set_pw(&a).await;
    for _ in 0..5 {
        assert_eq!(
            post_login(&a, PASSWORD).await.status(),
            StatusCode::SEE_OTHER
        );
    }
}

#[tokio::test]
async fn every_ui_route_requires_session() {
    let a = app().await;
    for (method, path) in ROUTES {
        let res = send(&a, req(method, path).body(Body::empty()).unwrap()).await;
        if *method == "GET" {
            assert_eq!(res.status(), StatusCode::SEE_OTHER, "{method} {path}");
            assert!(
                header(&res, "location").starts_with("/login"),
                "{method} {path}"
            );
        } else {
            assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "{method} {path}");
        }
    }
}

#[tokio::test]
async fn redirect_keeps_next() {
    let a = app().await;
    let res = get(&a, "/p/CAT/list?status=todo").await;
    assert_eq!(
        header(&res, "location"),
        "/login?next=%2Fp%2FCAT%2Flist%3Fstatus%3Dtodo"
    );
}

#[tokio::test]
async fn htmx_request_without_session_gets_hx_redirect() {
    let a = app().await;
    let res = send(
        &a,
        req("GET", "/projects")
            .header("hx-request", "true")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(header(&res, "hx-redirect"), "/login");
}

#[tokio::test]
async fn bearer_token_not_accepted_on_ui() {
    let a = app().await;
    let t = auth::create_token(&a.store, 1, "agent", Scope::Write)
        .await
        .unwrap()
        .plaintext;
    let res = send(
        &a,
        req("GET", "/projects")
            .header("authorization", format!("Bearer {t}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn post_without_csrf_is_403() {
    let a = app().await;
    let au = login(&a).await;
    let theme = |extra: Option<(&str, &str)>, field: bool| {
        let mut b = req("POST", "/ui/theme")
            .header("cookie", &au.cookie)
            .header("content-type", "application/x-www-form-urlencoded");
        if let Some((k, v)) = extra {
            b = b.header(k, v);
        }
        let body = if field {
            format!("theme=dark&csrf={}", au.csrf)
        } else {
            "theme=dark".to_string()
        };
        b.body(Body::from(body)).unwrap()
    };
    assert_eq!(
        send(&a, theme(None, false)).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(&a, theme(Some(("x-csrf-token", "wrong")), false))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(&a, theme(Some(("x-csrf-token", au.csrf.as_str())), false))
            .await
            .status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        send(&a, theme(None, true)).await.status(),
        StatusCode::SEE_OTHER
    );
}

#[tokio::test]
async fn theme_cookie_sets_data_theme() {
    let a = app().await;
    let au = login(&a).await;
    for (cookie, want) in [
        (Some("dark"), Some("dark")),
        (Some("light"), Some("light")),
        (Some("purple"), None),
        (None, None),
    ] {
        let c = match cookie {
            Some(v) => format!("{}; catnap_theme={v}", au.cookie),
            None => au.cookie.clone(),
        };
        let html = body(
            get_as(
                &a,
                "/projects",
                &Auth {
                    cookie: c,
                    csrf: au.csrf.clone(),
                },
            )
            .await,
        )
        .await;
        match want {
            Some(t) => assert!(
                html.contains(&format!(r#"<html lang="en" data-theme="{t}">"#)),
                "{cookie:?}"
            ),
            None => assert!(html.contains(r#"<html lang="en">"#), "{cookie:?}"),
        }
    }
    let login_html = body(
        send(
            &a,
            req("GET", "/login")
                .header("cookie", "catnap_theme=light")
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    assert!(login_html.contains(r#"data-theme="light""#));
}

#[tokio::test]
async fn theme_endpoint_cycles() {
    let a = app().await;
    let au = login(&a).await;
    let res = post_form(
        &a,
        "/ui/theme",
        &[("theme", "dark"), ("back", "/notes?id=3")],
        &au,
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(header(&res, "location"), "/notes?id=3");
    let c = set_cookie(&res, "catnap_theme");
    assert!(c.starts_with("catnap_theme=dark"), "{c}");
    assert!(
        c.contains("Path=/") && c.contains("SameSite=Strict") && c.contains("Max-Age=31536000"),
        "{c}"
    );

    let res = post_form(
        &a,
        "/ui/theme",
        &[("theme", "system"), ("back", "//evil.example")],
        &au,
    )
    .await;
    assert_eq!(header(&res, "location"), "/");
    assert!(set_cookie(&res, "catnap_theme").contains("Max-Age=0"));

    let res = post_form(&a, "/ui/theme", &[("theme", "purple")], &au).await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn logout_clears_session() {
    let a = app().await;
    let au = login(&a).await;
    let res = post_form(&a, "/logout", &[], &au).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert!(set_cookie(&res, "catnap_session").contains("Max-Age=0"));
    let after = get_as(&a, "/projects", &au).await;
    assert_eq!(after.status(), StatusCode::SEE_OTHER);
    assert!(header(&after, "location").starts_with("/login"));
}
