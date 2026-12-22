//! `generate_image`: images from an OpenAI-compatible image API —
//! text-to-image, variations of an image, or edits of one with a prompt and
//! an optional mask — saved under the working directory.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use super::core::arg_str;
use super::{ToolEnv, ToolSpec};
use crate::llm::LlmClient;

/// Sizes DALL-E 3 and DALL-E 2 accept, for the validation before a request.
const DALL_E_3_SIZES: &[&str] = &["1024x1024", "1024x1792", "1792x1024"];
const DALL_E_2_SIZES: &[&str] = &["256x256", "512x512", "1024x1024"];

pub static IMAGE_TOOL: ToolSpec = ToolSpec {
    module_name: "Image Generation",
    function_name: "generate_image",
    definition: || {
        json!({
            "type": "function",
            "function": {
                "name": "generate_image",
                "description": "Generates or edits images using AI models (DALL-E 3/2). Supports text-to-image, image variation, and image editing. Allows control over size, resolution (quality), and model selection.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "prompt": { "type": "string", "description": "Text description of the desired image. Required for text-to-image and edit modes." },
                        "image_path": { "type": "string", "description": "Path to an existing image file (local path). Required for variation and editing modes." },
                        "mask_path": { "type": "string", "description": "Path to a mask image file (local path). Optional, used only for editing." },
                        "mode": { "type": "string", "enum": ["text-to-image", "variation", "edit"], "description": "Operation mode. Inferred if not provided." },
                        "model": { "type": "string", "description": "The AI model to use. 'dall-e-3' for high quality (default), 'dall-e-2' for editing, or a custom model like 'doubao-seedream-4-5-251128'.", "default": "dall-e-3" },
                        "n": { "type": "integer", "description": "Number of images to generate. Default is 1.", "default": 1 },
                        "size": { "type": "string", "description": "Resolution/Aspect Ratio. YOU should infer the best size based on the prompt content.\n- DALL-E 3: '1024x1024' (Square), '1792x1024' (Landscape), '1024x1792' (Portrait).\n- Doubao/High-Res: MUST be >3.6M pixels. Use '2048x2048' (Square), '2560x1440' (Landscape), '1440x2560' (Portrait).", "default": "1024x1024" },
                        "quality": { "type": "string", "enum": ["standard", "hd"], "description": "Image quality (DALL-E 3 only). 'hd' creates more detailed images. Default is 'standard'.", "default": "standard" },
                        "style": { "type": "string", "enum": ["vivid", "natural"], "description": "Image style (DALL-E 3 only). Default is 'vivid'.", "default": "vivid" },
                        "output_dir": { "type": "string", "description": "Directory to save the generated images. Defaults to current directory." }
                    },
                    "required": []
                }
            }
        })
    },
    is_available: Some(|config| {
        ["imageApiKey", "apiKey"]
            .iter()
            .any(|key| config.string(key).is_some_and(|value| !value.is_empty()))
    }),
    handler: |args, env| Box::pin(generate(args, env)),
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    TextToImage,
    Variation,
    Edit,
}

impl Mode {
    fn parse(name: &str) -> Option<Mode> {
        match name {
            "text-to-image" => Some(Mode::TextToImage),
            "variation" => Some(Mode::Variation),
            "edit" => Some(Mode::Edit),
            _ => None,
        }
    }

    fn file_prefix(self) -> &'static str {
        match self {
            Mode::TextToImage => "generated",
            Mode::Variation => "variation",
            Mode::Edit => "edited",
        }
    }
}

/// What one call asks for, after the defaults and the model's rules.
#[derive(Debug, PartialEq, Eq)]
struct Plan {
    mode: Mode,
    model: String,
    size: String,
    quality: String,
    style: String,
    n: u64,
}

/// Decides the mode, model, size, quality and count from the arguments and
/// the configuration, or explains why the request cannot be made.
fn plan(args: &Value, env: &ToolEnv) -> Result<Plan, String> {
    let config = &env.config;
    let text = |key: &str| config.string(key).filter(|value| !value.is_empty());
    let arg = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };
    let n = args
        .get("n")
        .and_then(Value::as_u64)
        .or_else(|| config.number("imageN").map(|n| n as u64))
        .unwrap_or(1)
        .max(1);

    // A model named in the arguments wins, unless it is the default and the
    // configuration names another.
    let mut model = arg("model").map(str::to_string);
    if let Some(configured) = text("imageModel") {
        if model.as_deref().is_none_or(|model| model == "dall-e-3") {
            model = Some(configured);
        }
    }
    let model = model.unwrap_or_else(|| "dall-e-3".to_string());
    let default_size = if model.to_lowercase().contains("doubao") {
        "2048x2048"
    } else {
        "1024x1024"
    };
    let size = arg("size")
        .or(text("imageSize").as_deref())
        .unwrap_or(default_size)
        .to_string();
    let quality = arg("quality")
        .or(text("imageQuality").as_deref())
        .unwrap_or("standard")
        .to_string();
    let style = arg("style")
        .or(text("imageStyle").as_deref())
        .unwrap_or("vivid")
        .to_string();

    // Without a mode, the files decide: image and mask mean an edit, an
    // image alone a variation, nothing a generation.
    let mode = match arg("mode") {
        Some(name) => Mode::parse(name).ok_or_else(|| format!("Error: Unknown mode '{name}'."))?,
        None if arg("image_path").is_some() && arg("mask_path").is_some() => Mode::Edit,
        None if arg("image_path").is_some() => Mode::Variation,
        None => Mode::TextToImage,
    };

    let mut model = model;
    match mode {
        Mode::TextToImage => {
            let valid = if model == "dall-e-3" {
                DALL_E_3_SIZES
            } else if model == "dall-e-2" {
                DALL_E_2_SIZES
            } else {
                return Ok(Plan {
                    mode,
                    model,
                    size,
                    quality,
                    style,
                    n,
                });
            };
            if !valid.contains(&size.as_str()) {
                let label = if model == "dall-e-3" {
                    "DALL-E 3"
                } else {
                    "DALL-E 2"
                };
                return Err(format!(
                    "Error: Invalid size '{size}' for {label}. Supported sizes are: {}.",
                    valid.join(", ")
                ));
            }
        }
        Mode::Variation | Mode::Edit => {
            // Only DALL-E 2 varies or edits.
            if model == "dall-e-3" {
                env.log(
                    "Note: DALL-E 3 does not support variation/edit. Falling back to DALL-E 2.",
                );
                model = "dall-e-2".to_string();
            }
        }
    }
    Ok(Plan {
        mode,
        model,
        size,
        quality,
        style,
        n,
    })
}

async fn generate(args: Value, env: ToolEnv) -> String {
    let api_key = ["imageApiKey", "apiKey"]
        .iter()
        .find_map(|key| env.config.string(key).filter(|value| !value.is_empty()))
        .unwrap_or_default();
    if api_key.is_empty() {
        return "Error: Image Service API Key is missing. Please configure it in .autoclaw/setting.json (imageApiKey or apiKey).".to_string();
    }
    let plan = match plan(&args, &env) {
        Ok(plan) => plan,
        Err(message) => return message,
    };
    let image_path = arg_str(&args, "image_path");
    let mask_path = arg_str(&args, "mask_path");
    let prompt = arg_str(&args, "prompt");
    match plan.mode {
        Mode::TextToImage if prompt.is_empty() => {
            return "Error: 'prompt' is required for text-to-image mode.".to_string();
        }
        Mode::Variation if image_path.is_empty() => {
            return "Error: 'image_path' is required for variation mode.".to_string();
        }
        Mode::Edit if image_path.is_empty() => {
            return "Error: 'image_path' is required for edit mode.".to_string();
        }
        Mode::Edit if prompt.is_empty() => {
            return "Error: 'prompt' is required for edit mode.".to_string();
        }
        Mode::TextToImage | Mode::Variation | Mode::Edit => {}
    }
    if !image_path.is_empty() && !Path::new(image_path).is_file() {
        return format!("Error: Image file not found at {image_path}");
    }

    let base_url = env
        .config
        .string("imageBaseUrl")
        .or_else(|| env.config.string("baseUrl"))
        .filter(|base| !base.is_empty());
    let client = match LlmClient::new(&api_key, base_url.as_deref()) {
        Ok(client) => client,
        Err(err) => return format!("Error generating image: {}", err.message),
    };
    // The output directory is relative to the working directory; the
    // default is the working directory itself.
    let requested = arg_str(&args, "output_dir");
    let output_dir = std::env::current_dir()
        .unwrap_or_default()
        .join(if requested.is_empty() { "." } else { requested });
    if let Err(err) = std::fs::create_dir_all(&output_dir) {
        return format!(
            "Error generating image: cannot create {}: {err}",
            output_dir.display()
        );
    }

    env.log(match plan.mode {
        Mode::TextToImage => format!(
            "Generating {} image(s) with {} ({}, {})...",
            plan.n, plan.model, plan.size, plan.quality
        ),
        Mode::Variation => format!("Generating {} variation(s) with {}...", plan.n, plan.model),
        Mode::Edit => format!("Editing image with {}...", plan.model),
    });

    let generated = match plan.mode {
        Mode::TextToImage => generate_images(&client, &plan, prompt, &output_dir).await,
        Mode::Variation => vary_image(&client, &plan, n_of(plan.n), image_path, &output_dir).await,
        Mode::Edit => edit_image(&client, &plan, prompt, image_path, mask_path, &output_dir).await,
    };
    match generated {
        Ok(files) => format!(
            "Successfully generated {} image(s):\n{}",
            files.len(),
            files.join("\n")
        ),
        Err(message) => {
            env.log(crate::ui::red(format!(
                "Image Generation Failed: {message}"
            )));
            format!("Error generating image: {message}")
        }
    }
}

fn n_of(n: u64) -> String {
    n.to_string()
}

/// Text to image. DALL-E 3 answers one image per call, so `n` images take
/// `n` calls; every other model takes `n` in one.
async fn generate_images(
    client: &LlmClient,
    plan: &Plan,
    prompt: &str,
    output_dir: &Path,
) -> Result<Vec<String>, String> {
    let url = format!("{}/images/generations", client.base_url());
    let mut files = Vec::new();
    if plan.model == "dall-e-3" {
        let body = json!({
            "model": "dall-e-3",
            "prompt": prompt,
            "n": 1,
            "size": plan.size,
            "quality": plan.quality,
            "style": plan.style,
            "response_format": "url"
        });
        for index in 0..plan.n {
            let data = post_json(client, &url, &body).await?;
            for entry in &data {
                let path = output_dir.join(format!(
                    "{}-{}-{}.png",
                    plan.mode.file_prefix(),
                    now_millis(),
                    index + 1
                ));
                save(client, entry, &path).await?;
                files.push(path.display().to_string());
            }
        }
    } else {
        let body = json!({
            "model": plan.model,
            "prompt": prompt,
            "n": plan.n,
            "size": plan.size,
            "response_format": "url"
        });
        let data = post_json(client, &url, &body).await?;
        return save_all(client, data, plan, output_dir).await;
    }
    Ok(files)
}

async fn vary_image(
    client: &LlmClient,
    plan: &Plan,
    n: String,
    image_path: &str,
    output_dir: &Path,
) -> Result<Vec<String>, String> {
    let url = format!("{}/images/variations", client.base_url());
    let form = multipart(plan, n, image_path, None, None).await?;
    let data = post_multipart(client, &url, form).await?;
    save_all(client, data, plan, output_dir).await
}

async fn edit_image(
    client: &LlmClient,
    plan: &Plan,
    prompt: &str,
    image_path: &str,
    mask_path: &str,
    output_dir: &Path,
) -> Result<Vec<String>, String> {
    let url = format!("{}/images/edits", client.base_url());
    let mask = (!mask_path.is_empty() && Path::new(mask_path).is_file()).then_some(mask_path);
    let form = multipart(plan, n_of(plan.n), image_path, mask, Some(prompt)).await?;
    let data = post_multipart(client, &url, form).await?;
    save_all(client, data, plan, output_dir).await
}

/// The form of a variation or an edit: the image, the optional mask and
/// prompt, and the shared fields.
async fn multipart(
    plan: &Plan,
    n: String,
    image_path: &str,
    mask_path: Option<&str>,
    prompt: Option<&str>,
) -> Result<reqwest::multipart::Form, String> {
    let form = reqwest::multipart::Form::new()
        .text("model", "dall-e-2")
        .text("n", n)
        .text("size", plan.size.clone())
        .text("response_format", "url");
    let mut form = match prompt {
        Some(prompt) => form.text("prompt", prompt.to_string()),
        None => form,
    };
    let image = read_part(image_path)?;
    form = form.part(
        "image",
        reqwest::multipart::Part::bytes(image.bytes).file_name(image.file_name),
    );
    if let Some(mask_path) = mask_path {
        let mask = read_part(mask_path)?;
        form = form.part(
            "mask",
            reqwest::multipart::Part::bytes(mask.bytes).file_name(mask.file_name),
        );
    }
    Ok(form)
}

struct FilePart {
    bytes: Vec<u8>,
    file_name: String,
}

fn read_part(path: &str) -> Result<FilePart, String> {
    let bytes = std::fs::read(path).map_err(|err| format!("cannot read {path}: {err}"))?;
    let file_name = Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "image.png".to_string());
    Ok(FilePart { bytes, file_name })
}

async fn post_json(client: &LlmClient, url: &str, body: &Value) -> Result<Vec<Value>, String> {
    let response = client
        .http_client()
        .post(url)
        .timeout(Duration::from_secs(120))
        .bearer_auth(client.api_key())
        .json(body)
        .send()
        .await
        .map_err(|_| CONNECTION_ERROR.to_string())?;
    read_data(response).await
}

async fn post_multipart(
    client: &LlmClient,
    url: &str,
    form: reqwest::multipart::Form,
) -> Result<Vec<Value>, String> {
    let response = client
        .http_client()
        .post(url)
        .timeout(Duration::from_secs(120))
        .bearer_auth(client.api_key())
        .multipart(form)
        .send()
        .await
        .map_err(|_| CONNECTION_ERROR.to_string())?;
    read_data(response).await
}

/// What the OpenAI SDK says when the endpoint cannot be reached.
const CONNECTION_ERROR: &str = "Connection error.";

/// The `data` array of an image answer, or the API's error message.
async fn read_data(response: reqwest::Response) -> Result<Vec<Value>, String> {
    let status = response.status().as_u16();
    let text = response
        .text()
        .await
        .map_err(|_| CONNECTION_ERROR.to_string())?;
    let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if status >= 400 {
        return Err(value
            .pointer("/error/message")
            .and_then(Value::as_str)
            .map(|message| format!("{status} {message}"))
            .unwrap_or_else(|| format!("{status} {text}")));
    }
    Ok(value
        .get("data")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default())
}

async fn save_all(
    client: &LlmClient,
    data: Vec<Value>,
    plan: &Plan,
    output_dir: &Path,
) -> Result<Vec<String>, String> {
    let mut files = Vec::new();
    for (index, entry) in data.iter().enumerate() {
        let path = output_dir.join(format!(
            "{}-{}-{}.png",
            plan.mode.file_prefix(),
            now_millis(),
            index + 1
        ));
        save(client, entry, &path).await?;
        files.push(path.display().to_string());
    }
    Ok(files)
}

/// Writes one image of an answer to `path`: a URL is downloaded, inline
/// base64 is decoded.
async fn save(client: &LlmClient, entry: &Value, path: &Path) -> Result<(), String> {
    let bytes = if let Some(url) = entry.get("url").and_then(Value::as_str) {
        let response = super::core::get(client.http_client(), url)
            .timeout(Duration::from_secs(120))
            .send()
            .await
            .map_err(|err| format!("Failed to download image: {err}"))?;
        if !response.status().is_success() {
            return Err(format!("Failed to download image: {}", response.status()));
        }
        response
            .bytes()
            .await
            .map_err(|err| format!("Failed to download image: {err}"))?
            .to_vec()
    } else if let Some(encoded) = entry.get("b64_json").and_then(Value::as_str) {
        // Standard base64 with padding, as the API documents.
        base64_decode(encoded)?
    } else {
        return Err("the API returned neither a URL nor image data".to_string());
    };
    std::fs::write(path, bytes).map_err(|err| format!("cannot write {}: {err}", path.display()))
}

/// Decodes standard base64; the dependency-free reader keeps the image
/// tools from pulling in a crate for one field.
fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    fn value(byte: u8) -> Option<u32> {
        match byte {
            b'A'..=b'Z' => Some(u32::from(byte - b'A')),
            b'a'..=b'z' => Some(u32::from(byte - b'a') + 26),
            b'0'..=b'9' => Some(u32::from(byte - b'0') + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::new();
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in text.bytes().filter(|byte| !byte.is_ascii_whitespace()) {
        if byte == b'=' {
            break;
        }
        let Some(value) = value(byte) else {
            return Err("the image data is not base64".to_string());
        };
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Ok(out)
}

fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::testsupport::MockHttp;

    /// The bytes the mock serves as a generated image.
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfake image";

    /// An environment whose image API is the mock: `/img.png` is served as
    /// `PNG`, every other path is answered with `status` and `api_body`,
    /// with the image's URL pointing at the mock.
    async fn env_with(status: u16, api_body: Value) -> (ToolEnv, MockHttp) {
        let mock = MockHttp::start(move |recorded| {
            if recorded.path == "/img.png" {
                return (200, PNG.to_vec());
            }
            let mut body = api_body.clone();
            if let Some(data) = body.get_mut("data").and_then(Value::as_array_mut) {
                for entry in data.iter_mut() {
                    if let Some(url) = entry.get("url").and_then(Value::as_str) {
                        if url == "MOCK" {
                            entry["url"] = json!(format!(
                                "http://{}/img.png",
                                recorded.header("host").unwrap_or("127.0.0.1")
                            ));
                        }
                    }
                }
            }
            (status, body.to_string().into_bytes())
        })
        .await;
        let mut config = AppConfig::default();
        config.set("apiKey", "key");
        config.set("imageBaseUrl", format!("{}/v1", mock.base_url));
        (ToolEnv::new(config), mock)
    }

    fn one_image() -> Value {
        json!({ "data": [{ "url": "MOCK" }] })
    }

    async fn execute(args: Value, env: ToolEnv) -> String {
        (IMAGE_TOOL.handler)(args, env).await
    }

    /// Writes an input image and a mask for the variation and edit modes.
    fn inputs() -> (tempfile::TempDir, String, String) {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("cat.png");
        let mask = dir.path().join("mask.png");
        std::fs::write(&image, b"original").unwrap();
        std::fs::write(&mask, b"mask").unwrap();
        (dir, image.display().to_string(), mask.display().to_string())
    }

    #[tokio::test]
    async fn returns_a_configuration_error_when_no_key_is_available() {
        let result = execute(
            json!({ "prompt": "cat" }),
            ToolEnv::new(AppConfig::default()),
        )
        .await;
        assert!(
            result.contains("Image Service API Key is missing"),
            "{result}"
        );
        assert!(!IMAGE_TOOL.is_available.unwrap()(&AppConfig::default()));
        let mut config = AppConfig::default();
        config.set("imageApiKey", "k");
        assert!(IMAGE_TOOL.is_available.unwrap()(&config));
    }

    #[tokio::test]
    async fn validates_the_size_before_any_request() {
        let (env, mock) = env_with(200, one_image()).await;
        let result = execute(json!({ "prompt": "cat", "size": "256x256" }), env).await;
        assert!(
            result.starts_with("Error: Invalid size '256x256' for DALL-E 3. Supported sizes are: 1024x1024, 1024x1792, 1792x1024."),
            "{result}"
        );
        assert!(mock.requests().await.is_empty());
    }

    #[tokio::test]
    async fn generates_and_saves_an_image_from_text() {
        let (env, mock) = env_with(200, one_image()).await;
        let dir = tempfile::tempdir().unwrap();
        let result = execute(
            json!({ "prompt": "a cat", "output_dir": dir.path().to_string_lossy(), "quality": "hd" }),
            env,
        )
        .await;
        assert!(
            result.starts_with("Successfully generated 1 image(s):\n"),
            "{result}"
        );
        let files: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(files.len(), 1, "{files:?}");
        assert!(
            files[0].starts_with("generated-") && files[0].ends_with("-1.png"),
            "{files:?}"
        );
        assert_eq!(std::fs::read(dir.path().join(&files[0])).unwrap(), PNG);

        let requests = mock.requests().await;
        assert_eq!(requests[0].path, "/v1/images/generations");
        assert_eq!(requests[0].header("authorization"), Some("Bearer key"));
        let body = requests[0].json();
        assert_eq!(
            body,
            json!({
                "model": "dall-e-3", "prompt": "a cat", "n": 1, "size": "1024x1024",
                "quality": "hd", "style": "vivid", "response_format": "url"
            })
        );
        assert_eq!(requests[1].method, "GET");
        assert_eq!(requests[1].path, "/img.png");
    }

    #[tokio::test]
    async fn loops_dall_e_3_calls_for_more_than_one_image() {
        let (env, mock) = env_with(200, one_image()).await;
        let dir = tempfile::tempdir().unwrap();
        let result = execute(
            json!({ "prompt": "x", "n": 2, "output_dir": dir.path().to_string_lossy() }),
            env,
        )
        .await;
        assert!(
            result.starts_with("Successfully generated 2 image(s):\n"),
            "{result}"
        );
        let generations = mock
            .requests()
            .await
            .iter()
            .filter(|recorded| recorded.path == "/v1/images/generations")
            .count();
        assert_eq!(generations, 2);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[tokio::test]
    async fn a_custom_model_takes_the_count_in_one_request_with_its_own_default_size() {
        let (env, mock) = env_with(200, one_image()).await;
        let dir = tempfile::tempdir().unwrap();
        let result = execute(
            json!({ "prompt": "x", "model": "doubao-seedream-4-5", "n": 3, "output_dir": dir.path().to_string_lossy() }),
            env,
        )
        .await;
        assert!(
            result.starts_with("Successfully generated 1 image(s):\n"),
            "{result}"
        );
        let requests = mock.requests().await;
        assert_eq!(
            requests
                .iter()
                .filter(|recorded| recorded.path == "/v1/images/generations")
                .count(),
            1
        );
        let body = requests[0].json();
        assert_eq!(body["model"], "doubao-seedream-4-5");
        assert_eq!(body["n"], 3);
        assert_eq!(body["size"], "2048x2048");
        assert!(
            body.get("quality").is_none(),
            "DALL-E 3 fields stay off other models"
        );
    }

    #[tokio::test]
    async fn saves_an_image_that_comes_back_inline() {
        let (env, _) = env_with(200, json!({ "data": [{ "b64_json": "aGVsbG8=" }] })).await;
        let dir = tempfile::tempdir().unwrap();
        let result = execute(
            json!({ "prompt": "x", "output_dir": dir.path().to_string_lossy() }),
            env,
        )
        .await;
        assert!(
            result.starts_with("Successfully generated 1 image(s):\n"),
            "{result}"
        );
        let file = std::fs::read_dir(dir.path())
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(std::fs::read(file).unwrap(), b"hello");
    }

    #[tokio::test]
    async fn creates_a_variation_of_an_image() {
        let (_inputs, image, _) = inputs();
        let (env, mock) = env_with(200, one_image()).await;
        let dir = tempfile::tempdir().unwrap();
        let result = execute(
            json!({ "image_path": image, "output_dir": dir.path().to_string_lossy() }),
            env,
        )
        .await;
        assert!(
            result.starts_with("Successfully generated 1 image(s):\n"),
            "{result}"
        );
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names[0].starts_with("variation-") && names[0].ends_with("-1.png"),
            "{names:?}"
        );

        let requests = mock.requests().await;
        assert_eq!(requests[0].path, "/v1/images/variations");
        let content_type = requests[0].header("content-type").expect("a content type");
        assert!(
            content_type.starts_with("multipart/form-data; boundary="),
            "{content_type}"
        );
        let form = requests[0].text();
        for expected in [
            "name=\"image\"; filename=\"cat.png\"",
            "name=\"model\"",
            "dall-e-2",
            "name=\"n\"",
            "name=\"size\"",
            "name=\"response_format\"",
        ] {
            assert!(form.contains(expected), "{expected} missing from {form:?}");
        }
        assert!(form.contains("original"), "the image's bytes");
    }

    #[tokio::test]
    async fn edits_an_image_with_a_prompt_and_a_mask() {
        let (_inputs, image, mask) = inputs();
        let (env, mock) = env_with(200, one_image()).await;
        let dir = tempfile::tempdir().unwrap();
        let result = execute(
            json!({ "image_path": image, "mask_path": mask, "prompt": "add a hat", "output_dir": dir.path().to_string_lossy() }),
            env,
        )
        .await;
        assert!(
            result.starts_with("Successfully generated 1 image(s):\n"),
            "{result}"
        );
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names[0].starts_with("edited-") && names[0].ends_with("-1.png"),
            "{names:?}"
        );

        let requests = mock.requests().await;
        assert_eq!(requests[0].path, "/v1/images/edits");
        let form = requests[0].text();
        assert!(
            form.contains("name=\"prompt\"") && form.contains("add a hat"),
            "{form:?}"
        );
        assert!(
            form.contains("name=\"image\"; filename=\"cat.png\""),
            "{form:?}"
        );
        assert!(
            form.contains("name=\"mask\"; filename=\"mask.png\""),
            "{form:?}"
        );
    }

    #[tokio::test]
    async fn rejects_an_unknown_mode_and_missing_files() {
        let (env, mock) = env_with(200, one_image()).await;
        let result = execute(json!({ "prompt": "x", "mode": "teleport" }), env).await;
        assert_eq!(result, "Error: Unknown mode 'teleport'.");
        assert!(mock.requests().await.is_empty());

        for (args, expected) in [
            (
                json!({ "prompt": "x", "mode": "variation", "image_path": "missing.png" }),
                "Error: Image file not found at missing.png",
            ),
            (
                json!({ "mode": "text-to-image" }),
                "Error: 'prompt' is required for text-to-image mode.",
            ),
            (
                json!({ "mode": "variation" }),
                "Error: 'image_path' is required for variation mode.",
            ),
            (
                json!({ "mode": "edit", "image_path": "missing.png", "prompt": "x" }),
                "Error: Image file not found at missing.png",
            ),
        ] {
            let (env, _) = env_with(200, one_image()).await;
            assert_eq!(execute(args, env).await, expected);
        }
    }

    #[tokio::test]
    async fn surfaces_provider_errors_as_readable_messages() {
        let (env, _) = env_with(402, json!({ "error": { "message": "billing issue" } })).await;
        let dir = tempfile::tempdir().unwrap();
        let result = execute(
            json!({ "prompt": "x", "output_dir": dir.path().to_string_lossy() }),
            env,
        )
        .await;
        assert!(
            result.starts_with("Error generating image: 402 billing issue"),
            "{result}"
        );
    }

    #[test]
    fn decodes_base64() {
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode("aGVsbG8gd29ybGQ=").unwrap(), b"hello world");
        assert_eq!(base64_decode("").unwrap(), b"");
        assert_eq!(base64_decode("+/8=").unwrap(), [0xfb, 0xff]);
        assert!(base64_decode("a*").is_err());
    }
}
