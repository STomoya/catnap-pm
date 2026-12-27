//! Server-side markdown (spec 8): CommonMark via pulldown-cmark, raw HTML always escaped.
//! Bodies come from agents and GitHub, so nothing in them is trusted: HTML is shown as text and
//! link targets are limited to http, https, mailto and relative URLs.

use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, TagEnd, html};

const COPY_BUTTON: &str = r#"<div class="code"><button type="button" class="btn ib copy" data-copy aria-label="Copy code" title="Copy"><svg class="i" viewBox="0 0 16 16" aria-hidden="true"><path d="M5.5 5.5h7v8h-7zM3.5 10.5v-8h7"/></svg></button>"#;

pub fn render(src: &str) -> String {
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let events = Parser::new_ext(src, opts).flat_map(map_event);
    let mut out = String::with_capacity(src.len() * 3 / 2);
    html::push_html(&mut out, events);
    out
}

/// Text that is not markdown, shown as-is.
pub fn plain(src: &str) -> String {
    format!(r#"<pre class="plain"><code>{}</code></pre>"#, escape(src))
}

fn map_event(e: Event<'_>) -> Vec<Event<'_>> {
    match e {
        Event::Html(s) | Event::InlineHtml(s) => vec![Event::Text(s)],
        Event::Start(Tag::Link {
            dest_url, title, ..
        }) => vec![open_link(&dest_url, &title)],
        Event::End(TagEnd::Link) | Event::End(TagEnd::Image) => {
            vec![Event::InlineHtml("</a>".into())]
        }
        // Images render as links: the CSP blocks remote images, and a link keeps the alt text readable.
        Event::Start(Tag::Image {
            dest_url, title, ..
        }) => vec![open_link(&dest_url, &title)],
        start @ Event::Start(Tag::CodeBlock(_)) => vec![Event::Html(COPY_BUTTON.into()), start],
        end @ Event::End(TagEnd::CodeBlock) => vec![end, Event::Html("</div>".into())],
        other => vec![other],
    }
}

fn open_link<'a>(dest: &str, title: &str) -> Event<'a> {
    let safe = safe_url(dest);
    let href = if safe { escape(dest) } else { "#".to_string() };
    let target = if safe && is_external(dest) {
        r#" target="_blank""#
    } else {
        ""
    };
    let title = if title.is_empty() {
        String::new()
    } else {
        format!(r#" title="{}""#, escape(title))
    };
    Event::InlineHtml(CowStr::from(format!(
        r#"<a href="{href}"{title}{target} rel="noopener noreferrer">"#
    )))
}

/// Relative URLs, or the http, https and mailto schemes. Browsers ignore tabs, newlines and
/// leading spaces in a URL, so they are removed before the scheme is read.
fn safe_url(url: &str) -> bool {
    let compact: String = url
        .chars()
        .filter(|c| !c.is_ascii_control() && !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    let scheme_end = compact.find(':');
    let path_start = compact.find(['/', '?', '#']);
    match (scheme_end, path_start) {
        (Some(c), Some(p)) if p < c => true,
        (Some(c), _) => matches!(&compact[..c], "http" | "https" | "mailto"),
        (None, _) => true,
    }
}

fn is_external(url: &str) -> bool {
    let u = url.trim_start().to_ascii_lowercase();
    u.starts_with("http://") || u.starts_with("https://") || u.starts_with("//")
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_tag_escaped() {
        let h = render("hi <script>alert(1)</script>");
        assert!(h.contains("&lt;script&gt;"), "{h}");
        assert!(!h.contains("<script"), "{h}");
    }

    #[test]
    fn block_html_escaped() {
        let h = render("<div onclick=\"x()\">\n<b>bold</b>\n</div>\n");
        assert!(!h.contains("<div"), "{h}");
        assert!(h.contains("&lt;div"), "{h}");
    }

    #[test]
    fn img_onerror_escaped() {
        let h = render("<img src=x onerror=alert(1)>");
        assert!(!h.contains("<img"), "{h}");
    }

    #[test]
    fn javascript_link_neutralized() {
        for src in [
            "[x](javascript:alert(1))",
            "[x](JaVaScRiPt:alert(1))",
            "[x]( javascript:alert(1))",
            "[x](data:text/html,<script>alert(1)</script>)",
            "[x](vbscript:msgbox)",
            "[x](<java\tscript:alert(1)>)",
        ] {
            let h = render(src);
            assert!(h.contains(r##"href="#""##), "{src} -> {h}");
            assert!(!h.to_lowercase().contains("href=\"java"), "{src} -> {h}");
            assert!(!h.to_lowercase().contains("href=\"data"), "{src} -> {h}");
            assert!(
                !h.to_lowercase().contains("href=\"vbscript"),
                "{src} -> {h}"
            );
        }
    }

    #[test]
    fn autolink_javascript_neutralized() {
        let h = render("<javascript:alert(1)>");
        assert!(!h.contains(r#"href="javascript"#), "{h}");
    }

    #[test]
    fn image_becomes_link_and_is_checked() {
        let h = render("![alt](javascript:alert(1))");
        assert!(!h.contains("<img"), "{h}");
        assert!(h.contains(r##"href="#""##), "{h}");
        let h = render("![diagram](https://example.com/a.png)");
        assert!(h.contains(r#"href="https://example.com/a.png""#), "{h}");
        assert!(h.contains("diagram"), "{h}");
    }

    #[test]
    fn http_link_kept() {
        let h = render("[site](https://example.com/a?b=1&c=2)");
        assert!(
            h.contains(r#"href="https://example.com/a?b=1&amp;c=2""#),
            "{h}"
        );
        assert!(h.contains(r#"rel="noopener noreferrer""#), "{h}");
    }

    #[test]
    fn external_links_open_in_new_tab() {
        for src in [
            "[s](https://example.com)",
            "[s](HTTP://example.com)",
            "[s](//example.com)",
            "<https://example.com>",
            "![a](https://example.com/a.png)",
        ] {
            assert!(render(src).contains(r#"target="_blank""#), "{src}");
        }
        for src in [
            "[m](mailto:a@b.c)",
            "[r](../docs/x.md)",
            "[f](#section)",
            "[r](/t/CAT-1)",
            "[x](javascript:alert(1))",
        ] {
            assert!(!render(src).contains("target="), "{src}");
        }
    }

    #[test]
    fn mailto_and_relative_links_kept() {
        assert!(render("[m](mailto:a@b.c)").contains(r#"href="mailto:a@b.c""#));
        assert!(render("[r](../docs/x.md)").contains(r#"href="../docs/x.md""#));
        assert!(render("[f](#section)").contains(r##"href="#section""##));
    }

    #[test]
    fn code_block_gets_copy_button() {
        let h = render("```sh\necho hi\n```\n");
        assert!(h.contains(r#"<div class="code">"#), "{h}");
        assert!(h.contains("data-copy"), "{h}");
        assert!(h.contains("echo hi"), "{h}");
        let indented = render("text\n\n    indented code\n");
        assert!(indented.contains("data-copy"), "{indented}");
    }

    #[test]
    fn code_content_escaped() {
        let h = render("```\n<b>x</b> & y\n```\n");
        assert!(h.contains("&lt;b&gt;x&lt;/b&gt; &amp; y"), "{h}");
    }

    #[test]
    fn table_renders() {
        let h = render("| a | b |\n|---|---|\n| 1 | 2 |\n");
        assert!(h.contains("<table>"), "{h}");
    }

    #[test]
    fn strikethrough_renders() {
        assert!(render("~~gone~~").contains("<del>gone</del>"));
    }

    #[test]
    fn no_inline_style_or_event_attributes() {
        let h = render("# t\n\n*a* **b** `c`\n\n- [ ] task\n\n> q\n");
        assert!(!h.contains("style="), "{h}");
        assert!(!h.contains(" on"), "{h}");
    }

    #[test]
    fn plain_escapes() {
        let h = plain("<script>x</script>\nline 2");
        assert!(h.starts_with(r#"<pre class="plain"><code>"#), "{h}");
        assert!(h.contains("&lt;script&gt;"), "{h}");
        assert!(h.contains("line 2"), "{h}");
    }
}
