use serde::{Deserialize, Serialize};

/// Declarative DOM profile for an Electron/Chromium-based AI desktop application.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppProfile {
    pub id: String,
    pub display_name: String,
    pub title_keywords: Vec<String>,
    pub url_keywords: Vec<String>,
    /// Ordered candidate CSS selectors for the chat prompt input (`textarea` or `contenteditable`).
    pub input_selectors: Vec<String>,
    /// Ordered candidate CSS selectors for the submit/send button.
    pub submit_selectors: Vec<String>,
    /// Ordered candidate CSS selectors that exist while the AI is actively streaming/generating.
    pub generating_selectors: Vec<String>,
    /// Ordered candidate CSS selectors matching assistant response blocks (the last one is read).
    pub response_selectors: Vec<String>,
    /// Milliseconds the response text must stay unchanged (with no generating indicator) to complete.
    pub stability_window_ms: u64,
    /// Poll interval while waiting for generation to finish.
    pub poll_interval_ms: u64,
}

impl AppProfile {
    pub fn builtin_profiles() -> Vec<Self> {
        vec![
            Self {
                id: "antigravity".into(),
                display_name: "Antigravity".into(),
                title_keywords: vec!["antigravity".into()],
                url_keywords: vec!["antigravity".into()],
                input_selectors: vec![
                    "[data-testid='chat-input']".into(),
                    "div[contenteditable='true'][role='textbox']".into(),
                    "textarea[placeholder*='Ask']".into(),
                    "textarea".into(),
                ],
                submit_selectors: vec![
                    "button[data-testid='send-button']".into(),
                    "button[aria-label*='Send']".into(),
                    "button[type='submit']".into(),
                ],
                generating_selectors: vec![
                    "button[aria-label*='Stop']".into(),
                    "[data-testid='stop-button']".into(),
                    "[data-streaming='true']".into(),
                ],
                response_selectors: vec![
                    "[data-message-author='assistant']".into(),
                    ".assistant-message".into(),
                    ".markdown-body".into(),
                    "article".into(),
                ],
                stability_window_ms: 1400,
                poll_interval_ms: 350,
            },
            Self {
                id: "claude-desktop".into(),
                display_name: "Claude Desktop".into(),
                title_keywords: vec!["claude".into()],
                url_keywords: vec!["claude.ai".into(), "claude".into()],
                input_selectors: vec![
                    "div.ProseMirror[contenteditable='true']".into(),
                    "div[contenteditable='true']".into(),
                    "textarea".into(),
                ],
                submit_selectors: vec![
                    "button[aria-label='Send Message']".into(),
                    "button[aria-label*='Send']".into(),
                ],
                generating_selectors: vec![
                    "button[aria-label='Stop Response']".into(),
                    "button[aria-label*='Stop']".into(),
                    "[data-is-streaming='true']".into(),
                ],
                response_selectors: vec![
                    "[data-testid='assistant-message']".into(),
                    ".font-claude-message".into(),
                    ".prose".into(),
                ],
                stability_window_ms: 1500,
                poll_interval_ms: 400,
            },
            Self {
                id: "cursor".into(),
                display_name: "Cursor".into(),
                title_keywords: vec!["cursor".into()],
                url_keywords: vec!["cursor".into()],
                input_selectors: vec![
                    ".aislash-editor-input[contenteditable='true']".into(),
                    "div[contenteditable='true'][role='textbox']".into(),
                    "textarea".into(),
                ],
                submit_selectors: vec![
                    "button[aria-label*='Send']".into(),
                    "button[aria-label*='Submit']".into(),
                ],
                generating_selectors: vec![
                    "button[aria-label*='Stop']".into(),
                    ".codicon-debug-stop".into(),
                ],
                response_selectors: vec![
                    ".composer-rendered-message".into(),
                    ".markdown-root".into(),
                ],
                stability_window_ms: 1500,
                poll_interval_ms: 400,
            },
            Self {
                id: "chatgpt".into(),
                display_name: "ChatGPT".into(),
                title_keywords: vec!["chatgpt".into()],
                url_keywords: vec!["chatgpt.com".into(), "chat.openai.com".into()],
                input_selectors: vec![
                    "#prompt-textarea".into(),
                    "div[contenteditable='true']".into(),
                    "textarea".into(),
                ],
                submit_selectors: vec![
                    "button[data-testid='send-button']".into(),
                    "button[aria-label*='Send']".into(),
                ],
                generating_selectors: vec![
                    "button[data-testid='stop-button']".into(),
                    "button[aria-label*='Stop']".into(),
                ],
                response_selectors: vec![
                    "[data-message-author-role='assistant']".into(),
                    ".markdown".into(),
                ],
                stability_window_ms: 1400,
                poll_interval_ms: 350,
            },
        ]
    }

    pub fn generic() -> Self {
        Self {
            id: "generic-electron".into(),
            display_name: "Generic Electron/Chromium App".into(),
            title_keywords: vec![],
            url_keywords: vec![],
            input_selectors: vec![
                "div[contenteditable='true'][role='textbox']".into(),
                "div[contenteditable='true']".into(),
                "textarea".into(),
            ],
            submit_selectors: vec![
                "button[aria-label*='Send']".into(),
                "button[type='submit']".into(),
            ],
            generating_selectors: vec![
                "button[aria-label*='Stop']".into(),
                "[data-streaming='true']".into(),
            ],
            response_selectors: vec![
                "[data-message-author='assistant']".into(),
                ".markdown-body".into(),
                ".prose".into(),
                "article".into(),
            ],
            stability_window_ms: 1500,
            poll_interval_ms: 400,
        }
    }

    pub fn by_id(id: &str) -> Option<Self> {
        let lower = id.to_lowercase();
        if lower == "generic-electron" || lower == "generic" {
            return Some(Self::generic());
        }
        Self::builtin_profiles().into_iter().find(|p| p.id == lower)
    }

    pub fn detect(title: &str, url: &str) -> Self {
        let title_l = title.to_lowercase();
        let url_l = url.to_lowercase();
        for profile in Self::builtin_profiles() {
            if profile
                .url_keywords
                .iter()
                .any(|kw| !kw.is_empty() && url_l.contains(kw))
                || profile
                    .title_keywords
                    .iter()
                    .any(|kw| !kw.is_empty() && title_l.contains(kw))
            {
                return profile;
            }
        }
        Self::generic()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_known_ai_apps_and_falls_back_to_generic() {
        assert_eq!(
            AppProfile::detect("Antigravity - Workspace", "vscode-file://antigravity").id,
            "antigravity"
        );
        assert_eq!(
            AppProfile::detect("Claude", "https://claude.ai/chat/123").id,
            "claude-desktop"
        );
        assert_eq!(
            AppProfile::detect("Random Electron Window", "http://localhost:3000").id,
            "generic-electron"
        );
    }
}
