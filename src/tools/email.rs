//! `send_email`: plain-text mail with optional file attachments through
//! the configured SMTP server, as 1.3.8 did with Nodemailer: STARTTLS when
//! the server offers it on the usual submission port, implicit TLS on 465.

use std::error::Error as _;
use std::time::Duration;

use lettre::message::{header::ContentType, Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{Message, SmtpTransport, Transport};
use serde_json::{json, Value};

use super::core::arg_str;
use super::{ToolEnv, ToolSpec};

const DEFAULT_PORT: u16 = 587;
/// The implicit-TLS submission port.
const SUBMISSIONS_PORT: u16 = 465;

pub static EMAIL_TOOL: ToolSpec = ToolSpec {
    module_name: "Email Service",
    function_name: "send_email",
    definition: || {
        json!({
            "type": "function",
            "function": {
                "name": "send_email",
                "description": "Send an email using configured SMTP settings. Can include optional file attachments.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "to": { "type": "string", "description": "Recipient email address." },
                        "subject": { "type": "string", "description": "Email subject." },
                        "body": { "type": "string", "description": "Email body content (text)." },
                        "attachments": { "type": "array", "items": { "type": "string" }, "description": "Optional list of local file paths to attach to the email." }
                    },
                    "required": ["to", "subject", "body"]
                }
            }
        })
    },
    is_available: Some(|config| {
        ["smtpHost", "smtpUser", "smtpPass"]
            .iter()
            .all(|key| config.string(key).is_some_and(|value| !value.is_empty()))
    }),
    handler: |args, env| Box::pin(send(args, env)),
};

async fn send(args: Value, env: ToolEnv) -> String {
    let host = env.config.string("smtpHost").unwrap_or_default();
    let user = env.config.string("smtpUser").unwrap_or_default();
    let password = env.config.string("smtpPass").unwrap_or_default();
    if host.is_empty() || user.is_empty() || password.is_empty() {
        return "Error: Email tool is not configured. Please run 'autoclaw setup' to configure SMTP settings.".to_string();
    }
    let port = env
        .config
        .number("smtpPort")
        .filter(|port| *port > 0.0 && *port <= 65_535.0)
        .map(|port| port as u16)
        .unwrap_or(DEFAULT_PORT);
    let from = env
        .config
        .string("smtpFrom")
        .filter(|from| !from.is_empty())
        .unwrap_or_else(|| user.clone());
    let attachments: Vec<String> = args
        .get("attachments")
        .and_then(Value::as_array)
        .map(|paths| {
            paths
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    // Built and sent on a thread: the SMTP library is synchronous.
    let to = arg_str(&args, "to").to_string();
    let subject = arg_str(&args, "subject").to_string();
    let body = arg_str(&args, "body").to_string();
    let message_id = format!(
        "<{}-{}@autoclaw>",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_millis()),
        fastrand::u32(..)
    );
    let sent = tokio::task::spawn_blocking({
        let message_id = message_id.clone();
        move || {
            let message = build_message(&from, &to, &subject, &body, &attachments, &message_id)?;
            send_message(&host, port, &user, &password, &message)
        }
    })
    .await;
    match sent {
        Ok(Ok(())) => format!("Email sent successfully. Message ID: {message_id}"),
        Ok(Err(error)) => format!("Failed to send email: {}", describe(&error)),
        Err(err) => format!("Failed to send email: {err}"),
    }
}

fn build_message(
    from: &str,
    to: &str,
    subject: &str,
    body: &str,
    attachments: &[String],
    message_id: &str,
) -> Result<Message, Error> {
    let from: Mailbox = from
        .parse()
        .map_err(|_| client_error(format!("invalid sender address: {from}")))?;
    let to: Mailbox = to
        .parse()
        .map_err(|_| client_error(format!("invalid recipient address: {to}")))?;
    let builder = Message::builder()
        .from(from)
        .to(to)
        .subject(subject)
        .message_id(Some(message_id.to_string()));
    let message = if attachments.is_empty() {
        builder.body(body.to_string())
    } else {
        let mut mixed = MultiPart::mixed().singlepart(SinglePart::plain(body.to_string()));
        for path in attachments {
            let bytes = std::fs::read(path)
                .map_err(|err| client_error(format!("cannot read attachment {path}: {err}")))?;
            let name = std::path::Path::new(path)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.clone());
            let part = lettre::message::Attachment::new(name).body(bytes, content_type(path));
            mixed = mixed.singlepart(part);
        }
        builder.multipart(mixed)
    };
    message.map_err(|err| client_error(err.to_string()))
}

/// The MIME type by file extension; anything else is a byte stream.
fn mime_name(path: &str) -> &'static str {
    let extension = std::path::Path::new(path)
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "txt" | "log" | "md" | "csv" => "text/plain; charset=utf-8",
        "html" | "htm" => "text/html; charset=utf-8",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "json" => "application/json",
        "xml" => "application/xml",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        _ => "application/octet-stream",
    }
}

fn content_type(path: &str) -> ContentType {
    mime_name(path).parse().unwrap_or(ContentType::TEXT_PLAIN)
}

/// A failure to send, with the code the TypeScript version reported for it.
struct Error {
    code: &'static str,
    message: String,
    response: Option<String>,
}

impl From<lettre::transport::smtp::Error> for Error {
    fn from(err: lettre::transport::smtp::Error) -> Error {
        // The codes Nodemailer reported for the same failures.
        let code = match err.status().map(|status| status.to_string()).as_deref() {
            Some("535") | Some("534") | Some("530") | Some("525") => "EAUTH",
            Some(status) if status.starts_with('4') => "ETEMPFAIL",
            Some(_) => "EENVELOPE",
            None if err.is_timeout() => "ETIMEDOUT",
            None if err.is_tls() => "ESOCKET",
            None => "ECONNECTION",
        };
        let response = err
            .source()
            .map(|source| source.to_string())
            .filter(|source| !source.is_empty());
        Error {
            code,
            message: err.to_string(),
            response,
        }
    }
}

/// A message that could not be built, before anything was sent.
fn client_error(message: String) -> Error {
    Error {
        code: "EMESSAGE",
        message,
        response: None,
    }
}

/// The error line the model sees, in the shape of 1.3.8.
fn describe(error: &Error) -> String {
    let mut text = format!("[Code: {}] {}", error.code, error.message);
    if let Some(response) = &error.response {
        text.push_str(&format!(" (Server Response: {response})"));
    }
    text
}

fn send_message(
    host: &str,
    port: u16,
    user: &str,
    password: &str,
    message: &Message,
) -> Result<(), Error> {
    // 465 wraps the whole connection in TLS; every other port starts in
    // plain SMTP and upgrades with STARTTLS when the server offers it, as
    // Nodemailer did.
    let tls = lettre::transport::smtp::client::TlsParameters::new(host.to_string())
        .map_err(|err| client_error(format!("cannot prepare TLS for {host}: {err}")))?;
    let builder = SmtpTransport::builder_dangerous(host)
        .port(port)
        .timeout(Some(Duration::from_secs(120)))
        .credentials(Credentials::new(user.to_string(), password.to_string()));
    let builder = if port == SUBMISSIONS_PORT {
        builder.tls(lettre::transport::smtp::client::Tls::Wrapper(tls))
    } else {
        builder.tls(lettre::transport::smtp::client::Tls::Opportunistic(tls))
    };
    let transport = builder.build();
    transport.send(message).map(|_| ()).map_err(Error::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::testsupport::MockSmtp;

    fn configured(address: &str) -> AppConfig {
        let (host, port) = address.split_once(':').expect("host:port");
        let mut config = AppConfig::default();
        config.set("smtpHost", host);
        config.set("smtpPort", port.parse::<u16>().unwrap());
        config.set("smtpUser", "bot@example.com");
        config.set("smtpPass", "secret");
        config.set("smtpFrom", "AutoClaw <bot@example.com>");
        config
    }

    async fn execute(args: Value, config: AppConfig) -> String {
        (EMAIL_TOOL.handler)(args, ToolEnv::new(config)).await
    }

    fn available(config: &AppConfig) -> bool {
        EMAIL_TOOL.is_available.expect("an availability rule")(config)
    }

    #[tokio::test]
    async fn returns_a_configuration_error_when_smtp_settings_are_missing() {
        let result = execute(
            json!({ "to": "a@b.c", "subject": "s", "body": "b" }),
            AppConfig::default(),
        )
        .await;
        assert!(result.contains("Email tool is not configured"), "{result}");
        assert!(!available(&AppConfig::default()));
        assert!(available(&configured("127.0.0.1:25")));
    }

    #[tokio::test]
    async fn sends_plain_mail_with_attachments() {
        let smtp = MockSmtp::start(vec![
            "250-mock\r\n250 AUTH PLAIN LOGIN".to_string(),
            "235 authenticated".to_string(),
            "250 sender ok".to_string(),
            "250 recipient ok".to_string(),
            "354 end with <CRLF>.<CRLF>".to_string(),
            "250 queued as 1".to_string(),
            "221 bye".to_string(),
        ])
        .await;
        let dir = tempfile::tempdir().unwrap();
        let report = dir.path().join("report.txt");
        let pdf = dir.path().join("invoice.pdf");
        std::fs::write(&report, "quarterly numbers\n").unwrap();
        std::fs::write(&pdf, b"%PDF-1.4 fake").unwrap();
        let result = execute(
            json!({
                "to": "ops@example.com",
                "subject": "Weekly report",
                "body": "Attached the report.",
                "attachments": [report.to_string_lossy(), pdf.to_string_lossy()]
            }),
            configured(&smtp.address),
        )
        .await;
        assert!(
            result.starts_with("Email sent successfully. Message ID: <"),
            "{result}"
        );
        assert!(result.ends_with("@autoclaw>"), "{result}");

        let conversation = smtp.conversation().await;
        let joined = conversation.join("\n");
        assert!(joined.contains("EHLO "), "{joined}");
        assert!(joined.contains("MAIL FROM:<bot@example.com>"), "{joined}");
        assert!(joined.contains("RCPT TO:<ops@example.com>"), "{joined}");
        assert!(joined.contains("Subject: Weekly report"), "{joined}");
        assert!(joined.contains("Attached the report."), "{joined}");
        assert!(joined.contains("Content-Type: text/plain"), "{joined}");
        assert!(
            joined.contains("filename=\"report.txt\"")
                && joined.contains("Content-Type: text/plain; charset=utf-8"),
            "{joined}"
        );
        assert!(
            joined.contains("filename=\"invoice.pdf\"")
                && joined.contains("Content-Type: application/pdf"),
            "{joined}"
        );
        assert!(joined.contains("quarterly numbers"), "{joined}");
        assert!(
            conversation.iter().any(|line| line == "QUIT"),
            "{conversation:?}"
        );
    }

    #[tokio::test]
    async fn sends_mail_without_attachments_as_a_single_part() {
        let smtp = MockSmtp::start(vec![
            "250-mock\r\n250 AUTH PLAIN LOGIN".to_string(),
            "235 ok".to_string(),
            "250 ok".to_string(),
            "250 ok".to_string(),
            "354 go".to_string(),
            "250 queued".to_string(),
            "221 bye".to_string(),
        ])
        .await;
        let result = execute(
            json!({ "to": "a@example.com", "subject": "Hi", "body": "Hello there" }),
            configured(&smtp.address),
        )
        .await;
        assert!(result.starts_with("Email sent successfully."), "{result}");
        let joined = smtp.conversation().await.join("\n");
        assert!(
            joined.contains("Hello there") && !joined.contains("multipart/mixed"),
            "{joined}"
        );
        // The login goes first, before any sender.
        let conversation = smtp.conversation().await;
        let lines: Vec<&str> = conversation.iter().map(String::as_str).collect();
        let auth = lines
            .iter()
            .position(|line| line.starts_with("AUTH "))
            .expect("AUTH");
        let mail = lines
            .iter()
            .position(|line| line.starts_with("MAIL FROM"))
            .expect("MAIL");
        assert!(auth < mail, "{lines:?}");
    }

    #[tokio::test]
    async fn reports_a_rejected_login_with_the_servers_answer() {
        let smtp = MockSmtp::start(vec![
            "250-mock\r\n250 AUTH PLAIN LOGIN".to_string(),
            "535 Authentication failed".to_string(),
        ])
        .await;
        let result = execute(
            json!({ "to": "a@example.com", "subject": "Hi", "body": "Hello" }),
            configured(&smtp.address),
        )
        .await;
        assert!(
            result.starts_with("Failed to send email: [Code: "),
            "{result}"
        );
        assert!(result.contains("535"), "{result}");
        assert!(result.contains("Authentication failed"), "{result}");
    }

    #[tokio::test]
    async fn reports_a_server_that_cannot_be_reached() {
        let result = execute(
            json!({ "to": "a@example.com", "subject": "Hi", "body": "Hello" }),
            configured("127.0.0.1:9"),
        )
        .await;
        assert!(
            result.starts_with("Failed to send email: [Code: "),
            "{result}"
        );
    }

    #[tokio::test]
    async fn reports_an_unreadable_attachment_and_an_invalid_address_before_sending() {
        let smtp = MockSmtp::start(vec!["250-mock\r\n250 AUTH PLAIN LOGIN".to_string()]).await;
        let result = execute(
            json!({ "to": "a@example.com", "subject": "Hi", "body": "Hello", "attachments": ["missing.pdf"] }),
            configured(&smtp.address),
        )
        .await;
        assert!(
            result.starts_with(
                "Failed to send email: [Code: EMESSAGE] cannot read attachment missing.pdf"
            ),
            "{result}"
        );

        let result = execute(
            json!({ "to": "not an address", "subject": "Hi", "body": "Hello" }),
            configured(&smtp.address),
        )
        .await;
        assert!(result.contains("invalid recipient address"), "{result}");
        assert!(smtp.conversation().await.is_empty(), "nothing was sent");
    }

    #[test]
    fn mime_types_follow_the_extension() {
        assert_eq!(mime_name("a.pdf"), "application/pdf");
        assert_eq!(mime_name("a.PNG"), "image/png");
        assert_eq!(mime_name("a.unknownext"), "application/octet-stream");
        assert_eq!(content_type("a.txt"), ContentType::TEXT_PLAIN);
    }
}
