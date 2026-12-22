//! `send_notification`: a text message to a group bot of Feishu/Lark,
//! DingTalk or WeCom through its webhook, with the platform's security
//! keyword put in front when the text does not contain it.

use serde_json::{json, Value};

use super::core::transport_message;
use super::{ToolEnv, ToolSpec};

/// Each platform: its name, the config keys of its webhook and keyword, and
/// the JSON it expects for a text message.
struct Platform {
    name: &'static str,
    webhook: &'static str,
    keyword: &'static str,
    /// The message body for `content`.
    body: fn(content: &str) -> Value,
    /// Which field of the answer says zero on success.
    ok: fn(&Value) -> bool,
}

const PLATFORMS: &[Platform] = &[
    Platform {
        name: "feishu",
        webhook: "feishuWebhook",
        keyword: "feishuKeyword",
        body: |content| json!({ "msg_type": "text", "content": { "text": content } }),
        ok: |answer| answer.get("code").and_then(Value::as_i64) == Some(0),
    },
    Platform {
        name: "dingtalk",
        webhook: "dingtalkWebhook",
        keyword: "dingtalkKeyword",
        body: |content| json!({ "msgtype": "text", "text": { "content": content } }),
        ok: |answer| answer.get("errcode").and_then(Value::as_i64) == Some(0),
    },
    Platform {
        name: "wecom",
        webhook: "wecomWebhook",
        keyword: "wecomKeyword",
        body: |content| json!({ "msgtype": "text", "text": { "content": content } }),
        ok: |answer| answer.get("errcode").and_then(Value::as_i64) == Some(0),
    },
];

pub static NOTIFY_TOOL: ToolSpec = ToolSpec {
    module_name: "Group Bot Notification",
    function_name: "send_notification",
    definition: || {
        json!({
            "type": "function",
            "function": {
                "name": "send_notification",
                "description": "Send a text message to an Instant Messaging (IM) Group Bot (Feishu/Lark, DingTalk, WeCom).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "platform": { "type": "string", "enum": ["feishu", "dingtalk", "wecom"], "description": "The target platform." },
                        "content": { "type": "string", "description": "The text content to send." }
                    },
                    "required": ["platform", "content"]
                }
            }
        })
    },
    is_available: Some(|config| {
        PLATFORMS.iter().any(|platform| {
            config
                .string(platform.webhook)
                .is_some_and(|webhook| !webhook.is_empty())
        })
    }),
    handler: |args, env| Box::pin(notify(args, env)),
};

async fn notify(args: Value, env: ToolEnv) -> String {
    let platform = args
        .get("platform")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let Some(platform) = PLATFORMS.iter().find(|known| known.name == platform) else {
        return format!(
            "Error: Unknown platform '{platform}'. Supported: feishu, dingtalk, wecom."
        );
    };
    let mut content = match args.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    };
    let webhook = env.config.string(platform.webhook).unwrap_or_default();
    // A keyword configured on the bot must appear in every message or the
    // platform rejects it; one the text already contains is not repeated.
    if let Some(keyword) = env
        .config
        .string(platform.keyword)
        .filter(|keyword| !keyword.is_empty())
    {
        if !content.contains(&keyword) {
            content = format!("[{keyword}] {content}");
        }
    }
    if webhook.is_empty() {
        let label = match platform.name {
            "feishu" => "Feishu",
            "dingtalk" => "DingTalk",
            _ => "WeCom",
        };
        return format!("Error: {label} Webhook URL is not configured.");
    }

    let response = super::core::post(&env.http, &webhook)
        .timeout(std::time::Duration::from_secs(30))
        .json(&((platform.body)(&content)))
        .send()
        .await;
    let response = match response {
        Ok(response) => response,
        Err(err) => {
            return format!(
                "Network error sending notification: {}",
                transport_message(&err)
            )
        }
    };
    let text = match response.text().await {
        Ok(text) => text,
        Err(err) => {
            return format!(
                "Network error sending notification: {}",
                transport_message(&err)
            )
        }
    };
    let answer: Value = match serde_json::from_str(&text) {
        Ok(answer) => answer,
        Err(err) => return format!("Network error sending notification: {err}"),
    };
    if (platform.ok)(&answer) {
        format!("Notification sent to {} successfully.", platform.name)
    } else {
        format!(
            "Failed to send to {}. API Response: {answer}",
            platform.name
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::testsupport::MockHttp;

    fn env_with(config: AppConfig) -> ToolEnv {
        ToolEnv::new(config)
    }

    fn configured(webhook_key: &str, webhook: String) -> AppConfig {
        let mut config = AppConfig::default();
        config.set(webhook_key, webhook);
        config
    }

    async fn execute(args: Value, env: ToolEnv) -> String {
        (NOTIFY_TOOL.handler)(args, env).await
    }

    fn available(config: &AppConfig) -> bool {
        NOTIFY_TOOL.is_available.expect("an availability rule")(config)
    }

    #[tokio::test]
    async fn returns_an_error_for_unknown_platforms() {
        let result = execute(
            json!({ "platform": "slack", "content": "hi" }),
            env_with(AppConfig::default()),
        )
        .await;
        assert_eq!(
            result,
            "Error: Unknown platform 'slack'. Supported: feishu, dingtalk, wecom."
        );
    }

    #[tokio::test]
    async fn reports_a_missing_webhook_before_sending_anything() {
        let result = execute(
            json!({ "platform": "feishu", "content": "hi" }),
            env_with(AppConfig::default()),
        )
        .await;
        assert_eq!(result, "Error: Feishu Webhook URL is not configured.");
        let result = execute(
            json!({ "platform": "dingtalk", "content": "hi" }),
            env_with(AppConfig::default()),
        )
        .await;
        assert_eq!(result, "Error: DingTalk Webhook URL is not configured.");
        assert!(!available(&AppConfig::default()));
        assert!(available(&configured("wecomWebhook", "http://x".into())));
    }

    #[tokio::test]
    async fn sends_a_feishu_message_and_adds_the_keyword_it_lacks() {
        let mock = MockHttp::start(|_| {
            (
                200,
                json!({ "code": 0, "msg": "success" })
                    .to_string()
                    .into_bytes(),
            )
        })
        .await;
        let mut config = configured("feishuWebhook", format!("{}/hook", mock.base_url));
        config.set("feishuKeyword", "AutoClaw");
        let result = execute(
            json!({ "platform": "feishu", "content": "build finished" }),
            env_with(config),
        )
        .await;
        assert_eq!(result, "Notification sent to feishu successfully.");
        let requests = mock.requests().await;
        assert_eq!(requests[0].path, "/hook");
        assert_eq!(requests[0].header("content-type"), Some("application/json"));
        assert_eq!(
            requests[0].json(),
            json!({ "msg_type": "text", "content": { "text": "[AutoClaw] build finished" } })
        );
    }

    #[tokio::test]
    async fn does_not_repeat_a_keyword_the_text_already_contains() {
        let mock =
            MockHttp::start(|_| (200, json!({ "errcode": 0 }).to_string().into_bytes())).await;
        let mut config = configured("dingtalkWebhook", format!("{}/hook", mock.base_url));
        config.set("dingtalkKeyword", "AutoClaw");
        let result = execute(
            json!({ "platform": "dingtalk", "content": "AutoClaw build finished" }),
            env_with(config),
        )
        .await;
        assert_eq!(result, "Notification sent to dingtalk successfully.");
        assert_eq!(
            mock.requests().await[0].json(),
            json!({ "msgtype": "text", "text": { "content": "AutoClaw build finished" } })
        );
    }

    #[tokio::test]
    async fn sends_a_wecom_message_without_a_keyword() {
        let mock = MockHttp::start(|_| {
            (
                200,
                json!({ "errcode": 0, "errmsg": "ok" })
                    .to_string()
                    .into_bytes(),
            )
        })
        .await;
        let config = configured("wecomWebhook", format!("{}/hook?key=1", mock.base_url));
        let result = execute(
            json!({ "platform": "wecom", "content": "done" }),
            env_with(config),
        )
        .await;
        assert_eq!(result, "Notification sent to wecom successfully.");
        let requests = mock.requests().await;
        assert_eq!(requests[0].path, "/hook?key=1");
        assert_eq!(
            requests[0].json(),
            json!({ "msgtype": "text", "text": { "content": "done" } })
        );
    }

    #[tokio::test]
    async fn reports_the_platforms_rejection() {
        let mock = MockHttp::start(|_| {
            (
                200,
                json!({ "errcode": 300001, "errmsg": "token is not valid" })
                    .to_string()
                    .into_bytes(),
            )
        })
        .await;
        let config = configured("dingtalkWebhook", format!("{}/hook", mock.base_url));
        let result = execute(
            json!({ "platform": "dingtalk", "content": "hi" }),
            env_with(config),
        )
        .await;
        assert!(
            result.starts_with("Failed to send to dingtalk. API Response: ")
                && result.contains("\"errcode\":300001"),
            "{result}"
        );
    }

    #[tokio::test]
    async fn reports_a_network_failure_without_the_webhook_address() {
        // A loopback port nothing listens on; the address carries the token.
        let config = configured(
            "feishuWebhook",
            "http://127.0.0.1:9/hook?token=secret".into(),
        );
        let result = execute(
            json!({ "platform": "feishu", "content": "hi" }),
            env_with(config),
        )
        .await;
        assert!(
            result.starts_with("Network error sending notification: "),
            "{result}"
        );
        assert!(!result.contains("secret"), "{result}");
    }
}
