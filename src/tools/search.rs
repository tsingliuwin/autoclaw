//! `web_search`: the Tavily search API, five results and a direct answer.

use serde_json::{json, Value};

use super::{ToolEnv, ToolSpec};

pub const TAVILY_SEARCH_URL: &str = "https://api.tavily.com/search";

pub static SEARCH_TOOL: ToolSpec = ToolSpec {
    module_name: "Web Search (Tavily)",
    function_name: "web_search",
    definition: || {
        json!({
            "type": "function",
            "function": {
                "name": "web_search",
                "description": "Search the web for real-time information. Returns a summary of search results.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "The search query (e.g., 'latest openclaw news', 'nodejs documentation')." },
                        "depth": { "type": "string", "enum": ["basic", "advanced"], "description": "Search depth. 'basic' is faster, 'advanced' scrapes more content." }
                    },
                    "required": ["query"]
                }
            }
        })
    },
    is_available: Some(|config| {
        config
            .string("tavilyApiKey")
            .is_some_and(|key| !key.is_empty())
    }),
    handler: |args, env| Box::pin(search(args, env)),
};

fn string_arg(args: &Value, key: &str) -> String {
    match args.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(other) if !other.is_null() => other.to_string(),
        _ => String::new(),
    }
}

async fn search(args: Value, env: ToolEnv) -> String {
    let api_key = env.config.string("tavilyApiKey").unwrap_or_default();
    if api_key.is_empty() {
        return "Error: Tavily API Key is missing. Please run 'autoclaw setup' to configure it, or set TAVILY_API_KEY env var. Get a free key at https://tavily.com".to_string();
    }
    let query = string_arg(&args, "query");
    let depth = args
        .get("depth")
        .and_then(Value::as_str)
        .filter(|depth| matches!(*depth, "basic" | "advanced"))
        .unwrap_or("basic");
    let url = env
        .tavily_url
        .clone()
        .unwrap_or_else(|| TAVILY_SEARCH_URL.to_string());

    let response = super::core::post(&env.http, &url)
        .timeout(std::time::Duration::from_secs(30))
        .json(&json!({
            "api_key": api_key,
            "query": query,
            "search_depth": depth,
            "include_answer": true,
            "include_images": false,
            "max_results": 5
        }))
        .send()
        .await;
    let response = match response {
        Ok(response) => response,
        Err(err) => {
            return format!(
                "Failed to perform web search: {}",
                super::core::transport_message(&err)
            )
        }
    };
    let status = response.status().as_u16();
    let text = match response.text().await {
        Ok(text) => text,
        Err(err) => {
            return format!(
                "Failed to perform web search: {}",
                super::core::transport_message(&err)
            )
        }
    };
    if status >= 400 {
        return format!("Search API Error: {status} - {text}");
    }
    let data: Value = match serde_json::from_str(&text) {
        Ok(data) => data,
        Err(err) => return format!("Failed to perform web search: {err}"),
    };

    // The layout the model reads best: the answer, then one block per result.
    let mut output = format!("Search Results for \"{query}\":\n\n");
    if let Some(answer) = data
        .get("answer")
        .and_then(Value::as_str)
        .filter(|answer| !answer.is_empty())
    {
        output.push_str(&format!("💡 **Direct Answer**: {answer}\n\n"));
    }
    if let Some(results) = data.get("results").and_then(Value::as_array) {
        for (index, result) in results.iter().enumerate() {
            let field = |key: &str| result.get(key).and_then(Value::as_str).unwrap_or("");
            output.push_str(&format!(
                "### {}. {}\n🔗 {}\n📝 {}\n\n",
                index + 1,
                field("title"),
                field("url"),
                field("content")
            ));
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::testsupport::MockHttp;

    fn env_with(mock: &MockHttp) -> ToolEnv {
        let mut config = AppConfig::default();
        config.set("tavilyApiKey", "key");
        let mut env = ToolEnv::new(config);
        env.tavily_url = Some(format!("{}/search", mock.base_url));
        env
    }

    #[tokio::test]
    async fn returns_an_error_when_the_api_key_is_missing() {
        let env = ToolEnv::new(AppConfig::default());
        let result = execute(&json!({ "query": "latest news" }), env).await;
        assert!(result.contains("Tavily API Key is missing"), "{result}");
        assert!(!is_available(&AppConfig::default()));
    }

    #[tokio::test]
    async fn returns_api_error_details_for_failed_responses() {
        let mock = MockHttp::start(|_| (401, b"unauthorized".to_vec())).await;
        let result = execute(&json!({ "query": "autoclaw" }), env_with(&mock)).await;
        assert_eq!(result, "Search API Error: 401 - unauthorized");
        let requests = mock.requests().await;
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].path, "/search");
        assert_eq!(requests[0].json()["api_key"], "key");
    }

    #[tokio::test]
    async fn formats_successful_results_including_the_direct_answer() {
        let mock = MockHttp::start(|_| {
            (
                200,
                json!({
                    "answer": "AutoClaw is a CLI agent.",
                    "results": [
                        { "title": "AutoClaw", "url": "https://example.com/autoclaw", "content": "Project page" }
                    ]
                })
                .to_string().into_bytes(),
            )
        })
        .await;
        let result = execute(
            &json!({ "query": "what is autoclaw", "depth": "advanced" }),
            env_with(&mock),
        )
        .await;
        assert!(
            result.starts_with("Search Results for \"what is autoclaw\":\n\n💡 **Direct Answer**: AutoClaw is a CLI agent.\n\n"),
            "{result}"
        );
        assert!(
            result
                .contains("### 1. AutoClaw\n🔗 https://example.com/autoclaw\n📝 Project page\n\n"),
            "{result}"
        );
        let request = mock.requests().await.remove(0).json();
        assert_eq!(request["search_depth"], "advanced");
        assert_eq!(request["max_results"], 5);
        assert_eq!(request["include_answer"], true);
    }

    #[tokio::test]
    async fn a_unknown_depth_falls_back_to_basic() {
        let mock =
            MockHttp::start(|_| (200, json!({ "results": [] }).to_string().into_bytes())).await;
        let result = execute(&json!({ "query": "x", "depth": "deep" }), env_with(&mock)).await;
        assert!(
            result.starts_with("Search Results for \"x\":\n\n"),
            "{result}"
        );
        assert_eq!(mock.requests().await[0].json()["search_depth"], "basic");
    }

    #[tokio::test]
    async fn reports_a_network_failure() {
        let mut config = AppConfig::default();
        config.set("tavilyApiKey", "key");
        let mut env = ToolEnv::new(config);
        // A loopback port nothing listens on.
        env.tavily_url = Some("http://127.0.0.1:9/search".to_string());
        let result = execute(&json!({ "query": "x" }), env).await;
        assert!(
            result.starts_with("Failed to perform web search: "),
            "{result}"
        );
    }

    async fn execute(args: &Value, env: ToolEnv) -> String {
        (SEARCH_TOOL.handler)(args.clone(), env).await
    }

    fn is_available(config: &AppConfig) -> bool {
        SEARCH_TOOL.is_available.expect("an availability rule")(config)
    }
}
