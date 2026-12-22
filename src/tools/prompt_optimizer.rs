//! `optimize_prompt`: one model call that rewrites a raw task description
//! into a structured prompt, for the work that follows (an image prompt, a
//! complex script).

use serde_json::{json, Value};

use super::core::arg_str;
use super::{ToolEnv, ToolSpec};
use crate::llm::{LlmClient, Message};

const SYSTEM_PROMPT: &str = "You are an expert Prompt Engineer. Your goal is to rewrite the user's raw prompt to be clear, precise, and highly effective for LLMs or professional communication.
            
RULES:
1. Preserve the original intent.
2. Structure the prompt logically (e.g., Role, Context, Task, Constraints, Output Format).
3. Use professional and concise language.
4. Return ONLY the optimized prompt. Do not add conversational filler.";

pub static PROMPT_OPTIMIZER_TOOL: ToolSpec = ToolSpec {
    module_name: "Prompt Optimizer",
    function_name: "optimize_prompt",
    definition: || {
        json!({
            "type": "function",
            "function": {
                "name": "optimize_prompt",
                "description": "Optimize a user's raw task description or prompt to be more professional, structured, and effective. STRONGLY RECOMMENDED for creative tasks (like image generation) or complex scripts to ensure high-quality results.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "raw_prompt": { "type": "string", "description": "The original, raw prompt or task description provided by the user." },
                        "context": { "type": "string", "description": "Optional context about the goal, audience, or specific requirements (e.g., 'for an image generator', 'for a code reviewer')." }
                    },
                    "required": ["raw_prompt"]
                }
            }
        })
    },
    is_available: Some(|config| config.string("apiKey").is_some_and(|key| !key.is_empty())),
    handler: |args, env| Box::pin(optimize(args, env)),
};

async fn optimize(args: Value, env: ToolEnv) -> String {
    // The key, address and model as the runtime resolved them (command line,
    // environment, config file, provider preset), not only as the config
    // file lists them.
    let api_key = env.config.string("apiKey").unwrap_or_default();
    if api_key.is_empty() {
        return "Error: OpenAI API Key is missing in the configuration. Please run 'autoclaw setup' or check your .env file.".to_string();
    }
    let client = match LlmClient::new(&api_key, env.config.string("baseUrl").as_deref()) {
        Ok(client) => client,
        Err(err) => return format!("Error optimizing prompt: {err}"),
    };
    let model = env
        .config
        .string("model")
        .filter(|model| !model.is_empty())
        .unwrap_or_else(|| crate::config::DEFAULT_MODEL.to_string());
    let raw_prompt = arg_str(&args, "raw_prompt");
    let context = match args.get("context").and_then(Value::as_str) {
        Some(context) if !context.is_empty() => format!("Context: {context}"),
        _ => "Context: General AI Assistant interaction.".to_string(),
    };
    let messages = [
        Message::System(SYSTEM_PROMPT.to_string()),
        Message::User(format!(
            "Raw Prompt: \"{raw_prompt}\"\n\n{context}\n\nPlease optimize this prompt."
        )),
    ];
    match client.chat_complete(&model, &messages).await {
        Ok(text) if !text.trim().is_empty() => text,
        Ok(_) => "Error: Failed to generate optimized prompt.".to_string(),
        Err(err) => format!("Error optimizing prompt: {}", err.message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::testsupport::MockHttp;

    fn configured(base_url: String) -> ToolEnv {
        let mut config = AppConfig::default();
        config.set("apiKey", "key");
        config.set("baseUrl", base_url);
        config.set("model", "gpt-test");
        ToolEnv::new(config)
    }

    async fn execute(args: Value, env: ToolEnv) -> String {
        (PROMPT_OPTIMIZER_TOOL.handler)(args, env).await
    }

    #[tokio::test]
    async fn returns_a_configuration_error_when_the_key_is_missing() {
        let result = execute(
            json!({ "raw_prompt": "x" }),
            ToolEnv::new(AppConfig::default()),
        )
        .await;
        assert!(result.contains("OpenAI API Key is missing"), "{result}");
        assert!(!PROMPT_OPTIMIZER_TOOL.is_available.unwrap()(
            &AppConfig::default()
        ));
    }

    #[tokio::test]
    async fn returns_the_optimized_prompt_from_the_model() {
        let mock = MockHttp::start(|_| {
            (
                200,
                json!({ "choices": [{ "message": { "role": "assistant", "content": "Optimized prompt output" } }] })
                    .to_string()
                    .into_bytes(),
            )
        })
        .await;
        let result = execute(
            json!({ "raw_prompt": "draw a cat", "context": "for an image generator" }),
            configured(format!("{}/v1", mock.base_url)),
        )
        .await;
        assert_eq!(result, "Optimized prompt output");
        let request = mock.requests().await.remove(0);
        assert_eq!(request.path, "/v1/chat/completions");
        assert_eq!(request.header("authorization"), Some("Bearer key"));
        let body = request.json();
        assert_eq!(body["model"], "gpt-test");
        assert_eq!(body["stream"], false);
        assert_eq!(body["messages"][0]["role"], "system");
        assert!(
            body["messages"][0]["content"]
                .as_str()
                .unwrap()
                .starts_with("You are an expert Prompt Engineer."),
            "{body}"
        );
        assert_eq!(
            body["messages"][1]["content"],
            "Raw Prompt: \"draw a cat\"\n\nContext: for an image generator\n\nPlease optimize this prompt."
        );
    }

    #[tokio::test]
    async fn uses_the_default_context_and_the_default_model() {
        let mock = MockHttp::start(|_| {
            (
                200,
                json!({ "choices": [{ "message": { "content": "ok" } }] })
                    .to_string()
                    .into_bytes(),
            )
        })
        .await;
        let result = execute(
            json!({ "raw_prompt": "draw a cat" }),
            configured(format!("{}/v1", mock.base_url)),
        )
        .await;
        assert_eq!(result, "ok");
        let body = mock.requests().await[0].json();
        assert!(body["messages"][1]["content"]
            .as_str()
            .unwrap()
            .contains("Context: General AI Assistant interaction."));
    }

    #[tokio::test]
    async fn reports_model_errors_and_an_empty_answer() {
        let mock = MockHttp::start(|_| {
            (
                500,
                json!({ "error": { "message": "upstream failure" } })
                    .to_string()
                    .into_bytes(),
            )
        })
        .await;
        let result = execute(
            json!({ "raw_prompt": "x" }),
            configured(format!("{}/v1", mock.base_url)),
        )
        .await;
        assert!(result.starts_with("Error optimizing prompt: "), "{result}");
        assert!(result.contains("upstream failure"), "{result}");

        let mock = MockHttp::start(|_| {
            (
                200,
                json!({ "choices": [{ "message": { "content": "  " } }] })
                    .to_string()
                    .into_bytes(),
            )
        })
        .await;
        let result = execute(
            json!({ "raw_prompt": "x" }),
            configured(format!("{}/v1", mock.base_url)),
        )
        .await;
        assert_eq!(result, "Error: Failed to generate optimized prompt.");
    }

    #[tokio::test]
    async fn reports_a_network_failure() {
        let result = execute(
            json!({ "raw_prompt": "x" }),
            configured("http://127.0.0.1:9/v1".to_string()),
        )
        .await;
        assert!(result.starts_with("Error optimizing prompt: "), "{result}");
    }
}
