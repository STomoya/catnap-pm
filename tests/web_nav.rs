mod common;

use common::project;
use common::web::*;

/// `(label, data-key)` of each tab in the Views nav, in order.
fn tabs(html: &str) -> Vec<(String, String)> {
    let nav = html.split(r#"aria-label="Views">"#).nth(1).unwrap();
    let nav = &nav[..nav.find("</nav>").unwrap()];
    nav.split("<a class=\"tab\"")
        .skip(1)
        .map(|a| {
            let key = a.split(r#"data-key=""#).nth(1).unwrap();
            let key = key[..key.find('"').unwrap()].to_string();
            let label = a[a.find('>').unwrap() + 1..a.find("</a>").unwrap()].to_string();
            (label, key)
        })
        .collect()
}

fn expect(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(l, k)| (l.to_string(), k.to_string()))
        .collect()
}

#[tokio::test]
async fn nav_tabs_and_keys() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let html = body(get_as(&a, "/p/CAT/board", &au).await).await;
    assert_eq!(
        tabs(&html),
        expect(&[
            ("Board", "1"),
            ("List", "2"),
            ("Calendar", "3"),
            ("Gantt", "4"),
            ("Docs", "7"),
            ("Projects", "0"),
            ("Today", "5"),
            ("Activity", "6"),
            ("Notes", "8"),
        ])
    );
    let html = body(get_as(&a, "/projects", &au).await).await;
    assert_eq!(
        tabs(&html),
        expect(&[
            ("Projects", "1"),
            ("Today", "5"),
            ("Activity", "6"),
            ("Notes", "8")
        ])
    );
    let html = body(get_as(&a, "/p/CAT/calendar", &au).await).await;
    assert!(html.contains(r#"data-key="3" aria-current="page">Calendar"#));
    assert!(html.contains(r#"0</span>–<span class="k">8"#));
    let html = body(get_as(&a, "/today", &au).await).await;
    assert!(html.contains(r#"data-key="5" aria-current="page">Today"#));
    assert!(html.contains(r#"1</span>–<span class="k">8"#));
}

#[tokio::test]
async fn global_tabs_keep_the_project() {
    let a = app().await;
    let au = login(&a).await;
    project(&a.store, "CAT").await;
    let html = body(get_as(&a, "/p/CAT/board", &au).await).await;
    assert!(html.contains(r#"<span class="sep" aria-hidden="true"></span>"#));
    for path in ["/today", "/activity", "/notes"] {
        assert!(html.contains(&format!(r#"href="{path}?project=CAT""#)));
        let html = body(get_as(&a, &format!("{path}?project=CAT"), &au).await).await;
        assert!(html.contains(r#"href="/p/CAT/board""#), "{path}");
    }
    for path in ["/activity", "/notes"] {
        let html = body(get_as(&a, &format!("{path}?project=DOG"), &au).await).await;
        assert!(!html.contains("/p/DOG/"), "{path}");
        assert!(html.contains(r#"href="/projects""#), "{path}");
    }
}
