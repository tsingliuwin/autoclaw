//! Provider presets. Every listed provider exposes an OpenAI-compatible
//! endpoint, so a preset is pure data: a base URL, a default model and the
//! environment variable that may hold the key.

pub struct ProviderPreset {
    /// Human-readable name, shown by the setup wizard and doctor.
    #[allow(dead_code)] // read once the interactive commands land
    pub label: &'static str,
    pub base_url: &'static str,
    pub default_model: &'static str,
    pub api_key_env: Option<&'static str>,
}

const OPENAI: ProviderPreset = ProviderPreset {
    label: "OpenAI",
    base_url: "https://api.openai.com/v1",
    default_model: "gpt-5.6",
    api_key_env: Some("OPENAI_API_KEY"),
};

const DEEPSEEK: ProviderPreset = ProviderPreset {
    label: "DeepSeek",
    base_url: "https://api.deepseek.com/v1",
    default_model: "deepseek-v4-pro",
    api_key_env: Some("DEEPSEEK_API_KEY"),
};

const MOONSHOT: ProviderPreset = ProviderPreset {
    label: "Moonshot (Kimi)",
    base_url: "https://api.moonshot.cn/v1",
    default_model: "kimi-k3",
    api_key_env: Some("MOONSHOT_API_KEY"),
};

const DASHSCOPE: ProviderPreset = ProviderPreset {
    label: "Alibaba DashScope (Qwen)",
    base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1",
    default_model: "qwen3.8-max",
    api_key_env: Some("DASHSCOPE_API_KEY"),
};

const ZHIPU: ProviderPreset = ProviderPreset {
    label: "Zhipu (GLM)",
    base_url: "https://open.bigmodel.cn/api/paas/v4",
    default_model: "glm-5",
    api_key_env: Some("ZHIPU_API_KEY"),
};

const ARK: ProviderPreset = ProviderPreset {
    label: "Volcano Ark (Doubao/DeepSeek)",
    base_url: "https://ark.cn-beijing.volces.com/api/v3",
    default_model: "deepseek-v4-flash",
    api_key_env: Some("ARK_API_KEY"),
};

const SILICONFLOW: ProviderPreset = ProviderPreset {
    label: "SiliconFlow",
    base_url: "https://api.siliconflow.cn/v1",
    default_model: "deepseek-ai/DeepSeek-V4",
    api_key_env: Some("SILICONFLOW_API_KEY"),
};

const OPENROUTER: ProviderPreset = ProviderPreset {
    label: "OpenRouter",
    base_url: "https://openrouter.ai/api/v1",
    default_model: "openai/gpt-5.6",
    api_key_env: Some("OPENROUTER_API_KEY"),
};

const OLLAMA: ProviderPreset = ProviderPreset {
    label: "Ollama (local)",
    base_url: "http://localhost:11434/v1",
    default_model: "qwen3",
    api_key_env: None,
};

/// The presets in the order the setup wizard lists them.
pub const PROVIDER_PRESETS: &[(&str, ProviderPreset)] = &[
    ("openai", OPENAI),
    ("deepseek", DEEPSEEK),
    ("moonshot", MOONSHOT),
    ("dashscope", DASHSCOPE),
    ("zhipu", ZHIPU),
    ("ark", ARK),
    ("siliconflow", SILICONFLOW),
    ("openrouter", OPENROUTER),
    ("ollama", OLLAMA),
];

/// Resolves a preset by name, case-insensitively.
pub fn resolve_provider(name: Option<&str>) -> Option<&'static ProviderPreset> {
    let name = name?.trim();
    if name.is_empty() {
        return None;
    }
    PROVIDER_PRESETS
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, preset)| preset)
}

pub fn provider_names() -> Vec<&'static str> {
    PROVIDER_PRESETS.iter().map(|(key, _)| *key).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_presets_case_insensitively() {
        assert_eq!(
            resolve_provider(Some("deepseek")).unwrap().base_url,
            "https://api.deepseek.com/v1"
        );
        assert_eq!(
            resolve_provider(Some("DeepSeek")).unwrap().default_model,
            "deepseek-v4-pro"
        );
        assert!(resolve_provider(Some("MOONSHOT"))
            .unwrap()
            .label
            .contains("Kimi"));
    }

    #[test]
    fn returns_none_for_unknown_or_missing_names() {
        assert!(resolve_provider(Some("nope")).is_none());
        assert!(resolve_provider(None).is_none());
    }

    #[test]
    fn has_complete_presets_for_every_provider() {
        for (key, preset) in PROVIDER_PRESETS {
            assert!(preset.base_url.starts_with("http"), "{key} base URL");
            assert!(!preset.default_model.is_empty(), "{key} model");
            assert!(!preset.label.is_empty(), "{key} label");
            if *key != "ollama" {
                assert!(preset.api_key_env.is_some(), "{key} key env");
            }
        }
    }
}
