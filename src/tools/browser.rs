//! The web page reader. `read_website` downloads the page and extracts
//! its main text with Readability (`dom_smoothie`); no browser is involved,
//! so the tool works in any container. The screenshot tool, which does
//! need a browser, is in `screenshot.rs`.

use std::time::Duration;

use dom_smoothie::dom_query::Document;
use futures_util::StreamExt;
use serde_json::{json, Value};

use crate::tools::core::{arg_str, get, transport_message};
use crate::tools::{ToolEnv, ToolSpec};

/// The user agent of a desktop browser: some sites serve nothing else.
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/91.0.4472.124 Safari/537.36";
/// The navigation timeout of 1.3.8.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// A page is not downloaded whole beyond this size.
const MAX_PAGE_BYTES: usize = 10 * 1024 * 1024;
/// How much of a page's raw text the fallback keeps.
const RAW_TEXT_LIMIT: usize = 5000;

pub const BROWSER_TOOL: ToolSpec = ToolSpec {
    function_name: "read_website",
    definition: || {
        json!({
            "type": "function",
            "function": {
                "name": "read_website",
                "description": "Reads and extracts the main content from a website URL. Use this to summarize articles or get information from specific pages.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "url": {
                            "type": "string",
                            "description": "The full URL of the website to read (e.g., https://example.com/article)."
                        }
                    },
                    "required": ["url"]
                }
            }
        })
    },
    is_available: None,
    handler: |args, env| Box::pin(read(args, env)),
};

async fn read(args: Value, env: ToolEnv) -> String {
    let url = arg_str(&args, "url").trim();
    if url.is_empty() {
        return "Error: 'url' is required.".to_string();
    }
    env.log(format!("Navigating to {url}..."));
    let response = match get(&env.http, url)
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .timeout(READ_TIMEOUT)
        .send()
        .await
    {
        Ok(response) => response,
        Err(err) => {
            return format!("Error reading website: {url} ({})", transport_message(&err));
        }
    };
    // Like a browser, a status such as 404 still shows the page it comes
    // with, so the status does not stop the extraction.
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let mut bytes = Vec::new();
    let mut stream = response.bytes_stream();
    let mut failure = None;
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(chunk) => {
                bytes.extend_from_slice(&chunk);
                if bytes.len() > MAX_PAGE_BYTES {
                    failure = Some(format!(
                        "Error reading website: {url} is larger than {} MB",
                        MAX_PAGE_BYTES / (1024 * 1024)
                    ));
                    break;
                }
            }
            Err(err) => {
                failure = Some(format!(
                    "Error reading website: {url} ({})",
                    transport_message(&err)
                ));
                break;
            }
        }
    }
    if let Some(message) = failure {
        return message;
    }
    let html = decode(&bytes, &content_type);
    match extract(&html, url) {
        Some((title, content)) => format!("Title: {title}\n\nContent:\n{content}"),
        None => fallback(&html),
    }
}

/// The result for a page without an article: its visible text, cut to
/// [`RAW_TEXT_LIMIT`] characters.
fn fallback(html: &str) -> String {
    let text: String = raw_text(html).chars().take(RAW_TEXT_LIMIT).collect();
    let truncated = if text.chars().count() >= RAW_TEXT_LIMIT {
        "... (truncated)"
    } else {
        ""
    };
    format!(
        "Could not parse article content with Readability. Raw text content:\n\n{text}{truncated}"
    )
}

/// An extraction shorter than this is not an article, but a menu, a form
/// or a status page; the page is then returned as raw text.
const MIN_ARTICLE_CHARS: usize = 140;

/// The title and the main text of an article, or `None` when the page has
/// no article to extract: a menu, a form, an empty document.
fn extract(html: &str, url: &str) -> Option<(String, String)> {
    let mut readability = dom_smoothie::Readability::new(html, Some(url), None).ok()?;
    let article = readability.parse().ok()?;
    let text = article.text_content.trim();
    if text.chars().count() < MIN_ARTICLE_CHARS {
        return None;
    }
    Some((article.title.trim().to_string(), text.to_string()))
}

/// The visible text of the page: what `innerText` of the body gives, with
/// scripts and styles left out, one word space between words and at most
/// one blank line between blocks.
fn raw_text(html: &str) -> String {
    let document = Document::from(html);
    let Some(body) = document.body() else {
        return String::new();
    };
    for selector in ["script", "style", "noscript", "template"] {
        for node in body.find(&[selector]) {
            node.remove_from_parent();
        }
    }
    let mut text = String::new();
    let mut newlines = 0;
    for ch in body.formatted_text().chars() {
        if ch == '\n' {
            newlines += 1;
            if newlines <= 2 {
                text.push('\n');
            }
        } else {
            newlines = 0;
            text.push(ch);
        }
    }
    text.trim().to_string()
}

/// Decodes a response body the way a browser would: by the charset of the
/// Content-Type, else the one the document declares, else UTF-8.
fn decode(bytes: &[u8], content_type: &str) -> String {
    let header = content_type
        .split(';')
        .find_map(|part| part.trim().strip_prefix("charset="))
        .map(|label| label.trim().trim_matches('"').to_string());
    let label = header.or_else(|| sniff_charset(bytes));
    let encoding = label
        .and_then(|label| encoding_rs::Encoding::for_label(label.as_bytes()))
        .unwrap_or(encoding_rs::UTF_8);
    encoding.decode(bytes).0.into_owned()
}

/// `charset=…` in a `<meta>` tag near the top of the document.
fn sniff_charset(bytes: &[u8]) -> Option<String> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]).into_owned();
    let lower = head.to_ascii_lowercase();
    let start = lower.find("charset=")? + "charset=".len();
    let rest = head[start..].trim_start();
    let label = match rest.chars().next() {
        Some(quote @ ('"' | '\'')) => {
            let inner = &rest[1..];
            match inner.find(quote) {
                Some(end) => &inner[..end],
                None => inner,
            }
        }
        _ => {
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
                .unwrap_or(rest.len());
            &rest[..end]
        }
    };
    (label.len() >= 2).then(|| label.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::testsupport::MockHttp;
    use serde_json::json;

    /// An article page of the kind Readability was made for.
    const ARTICLE: &str = r#"<!doctype html><html><head><title>How to test - Blog</title></head>
<body><nav>Home About</nav><article><h1>How to test</h1>
<p>Testing finds the mistakes that review misses. This paragraph is long enough to count as the article's text, as a real one would be.</p>
<p>A second paragraph keeps the article above the minimum length the extractor asks for, so the content is not mistaken for a menu.</p>
</article><footer>© Blog</footer></body></html>"#;

    /// A page without an article: a menu and a form.
    const MENU: &str = r#"<!doctype html><html><head><title>Menu</title></head><body>
<ul><li>One</li><li>Two</li></ul><div><script>window.x = "hidden";</script></div><style>.a{color:red}</style>
</body></html>"#;

    /// A mock serving `body` with a content type, and an environment using
    /// it.
    async fn page(content_type: &'static str, body: Vec<u8>) -> (ToolEnv, MockHttp) {
        let mock = MockHttp::start_with_type(move |_| (200, content_type, body.clone())).await;
        (ToolEnv::new(AppConfig::default()), mock)
    }

    async fn read(url: String, env: ToolEnv) -> String {
        (BROWSER_TOOL.handler)(json!({ "url": url }), env).await
    }

    #[tokio::test]
    async fn extracts_the_title_and_text_of_an_article() {
        let (env, mock) = page("text/html; charset=utf-8", ARTICLE.as_bytes().to_vec()).await;
        let result = read(format!("{}/post", mock.base_url), env).await;
        assert!(
            result.starts_with("Title: How to test - Blog\n\nContent:\nTesting finds the mistakes"),
            "{result}"
        );
        assert!(result.contains("A second paragraph"), "{result}");
        assert!(
            !result.contains("Home About"),
            "the navigation is not part of the article: {result}"
        );
        assert!(
            !result.contains("© Blog"),
            "the footer is not part of the article: {result}"
        );

        let requests = mock.requests().await;
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[0].path, "/post");
        assert!(requests[0]
            .header("user-agent")
            .is_some_and(|agent| agent.starts_with("Mozilla/5.0")));
    }

    #[tokio::test]
    async fn falls_back_to_the_raw_text_when_there_is_no_article() {
        let (env, mock) = page("text/html", MENU.as_bytes().to_vec()).await;
        let result = read(format!("{}/menu", mock.base_url), env).await;
        assert!(
            result.starts_with(
                "Could not parse article content with Readability. Raw text content:\n\n"
            ),
            "{result}"
        );
        assert!(
            result.contains("One\nTwo"),
            "list items end up on separate lines: {result}"
        );
        assert!(
            !result.contains("window.x"),
            "script text is not visible text: {result}"
        );
        assert!(!result.contains("color:red"), "{result}");
        assert!(
            !result.contains("(truncated)"),
            "a short text is not said to be truncated: {result}"
        );
    }

    #[tokio::test]
    async fn a_long_fallback_is_cut_and_marked() {
        // Many short blocks: text in total, but no article to extract
        // anywhere, so the raw text is what the result carries.
        let html = format!(
            "<html><body>{}</body></html>",
            "<div>word</div>".repeat(2000)
        );
        let result = fallback(&html);
        assert!(result.starts_with("Could not parse article content with Readability. Raw text content:\n\nword\n\nword"), "{result}");
        assert!(result.ends_with("... (truncated)"), "{result}");
        let text = result
            .trim_start_matches(
                "Could not parse article content with Readability. Raw text content:\n\n",
            )
            .trim_end_matches("... (truncated)");
        assert_eq!(text.chars().count(), RAW_TEXT_LIMIT);
    }

    #[tokio::test]
    async fn decodes_a_charset_declared_only_by_the_document() {
        // GBK bytes of "你好" in a page that declares the charset in a meta
        // tag only, as many Chinese sites do.
        let (encoded, _, _) = encoding_rs::GBK.encode("标题");
        let mut body = b"<html><head><meta http-equiv=\"Content-Type\" content=\"text/html; charset=gbk\"></head><body><p>".to_vec();
        body.extend_from_slice(&encoded);
        body.extend_from_slice(b"</p></body></html>");
        let (env, mock) = page("text/html", body).await;
        let result = read(format!("{}/cn", mock.base_url), env).await;
        assert!(result.contains("标题"), "{result}");
    }

    #[tokio::test]
    async fn reports_transport_failures_with_the_address() {
        // A port nothing listens on.
        let result = read(
            "http://127.0.0.1:9/nowhere".to_string(),
            ToolEnv::new(AppConfig::default()),
        )
        .await;
        assert!(
            result.starts_with("Error reading website: http://127.0.0.1:9/nowhere ("),
            "{result}"
        );

        let result = read(
            "nowhere.example".to_string(),
            ToolEnv::new(AppConfig::default()),
        )
        .await;
        assert!(
            result.starts_with("Error reading website: nowhere.example ("),
            "{result}"
        );

        let result = read(
            "/relative/path".to_string(),
            ToolEnv::new(AppConfig::default()),
        )
        .await;
        assert!(
            result.starts_with("Error reading website: /relative/path ("),
            "{result}"
        );
    }

    #[tokio::test]
    async fn a_missing_url_is_a_usage_error() {
        let result = (BROWSER_TOOL.handler)(json!({}), ToolEnv::new(AppConfig::default())).await;
        assert_eq!(result, "Error: 'url' is required.");
    }

    #[tokio::test]
    async fn refuses_a_page_beyond_the_size_limit() {
        let (env, mock) = page("text/html", vec![b' '; MAX_PAGE_BYTES + 1]).await;
        let result = read(format!("{}/big", mock.base_url), env).await;
        assert!(
            result.starts_with(&format!(
                "Error reading website: {}/big is larger than",
                mock.base_url
            )),
            "{result}"
        );
    }

    #[test]
    fn the_extractions_are_pure_functions() {
        assert_eq!(
            extract(MENU, "https://example.com/"),
            None,
            "six characters are not an article"
        );
        assert_eq!(extract("", "https://example.com/"), None);
        assert_eq!(
            extract(ARTICLE, "not a url"),
            None,
            "a relative document URL is refused"
        );
        assert!(extract(ARTICLE, "https://example.com/post").is_some());

        assert_eq!(raw_text("<p>a  <b>b</b>\n c</p>"), "a b c");
        assert_eq!(raw_text("<body>only body</body>"), "only body");
        assert_eq!(raw_text("<ul><li>One</li><li>Two</li></ul>"), "One\nTwo");
        assert_eq!(raw_text("<p>a</p>\n\n\n<p>b</p>"), "a\n\nb");
        assert_eq!(raw_text(""), "");

        assert_eq!(decode("é".as_bytes(), "text/html; charset=latin1"), "Ã©");
        assert_eq!(decode("é".as_bytes(), "text/html"), "é");
        assert_eq!(
            decode("<meta charset='shift_jis'>".as_bytes(), ""),
            "<meta charset='shift_jis'>"
        );
        assert_eq!(
            sniff_charset(b"<meta charset=\"gbk\">"),
            Some("gbk".to_string())
        );
        assert_eq!(
            sniff_charset(b"<meta charset='shift_jis'>"),
            Some("shift_jis".to_string())
        );
        assert_eq!(
            sniff_charset(b"<meta content=\"text/html; charset=Big5\">"),
            Some("Big5".to_string())
        );
        assert_eq!(sniff_charset(b"<p>no declaration</p>"), None);
    }
}
