use std::time::Duration;

use anyhow::anyhow;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RiskLevel {
    Medium,
    High,
    Critical,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub request_id: String,
    pub action_summary: String,
    pub risk_level: RiskLevel,
    pub detail: String,
    pub created_at: DateTime<Utc>,
}

impl ApprovalRequest {
    pub fn new(
        action_summary: impl Into<String>,
        risk_level: RiskLevel,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            request_id: format!("apr-{}", &Uuid::new_v4().to_string()[..8]),
            action_summary: action_summary.into(),
            risk_level,
            detail: detail.into(),
            created_at: Utc::now(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    Approved,
    Rejected { reason: String },
    TimedOut,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboundCommand {
    pub provider: String,
    pub sender_id: String,
    pub text: String,
    pub received_at: DateTime<Utc>,
}

/// Pluggable IM Gateway interface for mobile command dispatch and high-risk card approvals.
#[async_trait]
pub trait ImGateway: Send + Sync {
    fn provider_name(&self) -> &'static str;

    async fn request_approval(&self, req: &ApprovalRequest) -> anyhow::Result<ApprovalDecision>;

    async fn send_notification(&self, title: &str, body: &str) -> anyhow::Result<()>;
}

/// Safe default policy when no IM approval channel is configured.
pub struct DenyByDefaultGateway;

#[async_trait]
impl ImGateway for DenyByDefaultGateway {
    fn provider_name(&self) -> &'static str {
        "deny-by-default"
    }

    async fn request_approval(&self, req: &ApprovalRequest) -> anyhow::Result<ApprovalDecision> {
        Ok(ApprovalDecision::Rejected {
            reason: format!(
                "High-risk operation `{}` ({:?}) blocked by default. Configure Feishu/Telegram IM gateway or approve explicitly.",
                req.action_summary, req.risk_level
            ),
        })
    }

    async fn send_notification(&self, title: &str, body: &str) -> anyhow::Result<()> {
        tracing::info!(title, body, "IM notification (no gateway configured)");
        Ok(())
    }
}

/// Feishu (Lark) WebSocket long-connection gateway & interactive approval card builder.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeishuConfig {
    pub app_id: String,
    pub app_secret: String,
    pub chat_id: Option<String>,
    pub webhook_url: Option<String>,
}

pub struct FeishuGateway {
    config: FeishuConfig,
    http: reqwest::Client,
}

impl FeishuGateway {
    pub fn new(config: FeishuConfig) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { config, http }
    }

    fn sanitize_code_block(s: &str) -> String {
        s.replace("```", "'''")
    }

    /// Builds a Feishu Interactive Card JSON payload for approving/rejecting a high-risk action.
    pub fn build_approval_card_payload(req: &ApprovalRequest) -> Value {
        let header_color = match req.risk_level {
            RiskLevel::Critical => "red",
            RiskLevel::High => "orange",
            RiskLevel::Medium => "yellow",
        };
        let safe_summary = Self::sanitize_code_block(&req.action_summary);
        let safe_detail = Self::sanitize_code_block(&req.detail);
        json!({
            "msg_type": "interactive",
            "card": {
                "config": { "wide_screen_mode": true },
                "header": {
                    "template": header_color,
                    "title": {
                        "tag": "plain_text",
                        "content": format!("[CUE Approval] {:?} Risk Action", req.risk_level)
                    }
                },
                "elements": [
                    {
                        "tag": "markdown",
                        "content": format!(
                            "**Request ID:** `{}`\n**Action:** {}\n**Detail:**\n```\n{}\n```",
                            req.request_id, safe_summary, safe_detail
                        )
                    },
                    {
                        "tag": "action",
                        "actions": [
                            {
                                "tag": "button",
                                "text": { "tag": "plain_text", "content": "Approve" },
                                "type": "primary",
                                "value": { "request_id": req.request_id, "decision": "approve" }
                            },
                            {
                                "tag": "button",
                                "text": { "tag": "plain_text", "content": "Reject" },
                                "type": "danger",
                                "value": { "request_id": req.request_id, "decision": "reject" }
                            }
                        ]
                    }
                ]
            }
        })
    }
}

#[async_trait]
impl ImGateway for FeishuGateway {
    fn provider_name(&self) -> &'static str {
        "feishu-lark"
    }

    async fn request_approval(&self, req: &ApprovalRequest) -> anyhow::Result<ApprovalDecision> {
        let payload = Self::build_approval_card_payload(req);
        if let Some(webhook) = &self.config.webhook_url {
            let resp = self
                .http
                .post(webhook)
                .json(&payload)
                .send()
                .await?
                .error_for_status()?;
            let body: Value = resp.json().await.unwrap_or_default();
            if let Some(code) = body.get("code").and_then(Value::as_i64) {
                if code != 0 {
                    return Err(anyhow!(
                        "Feishu webhook returned error code {code}: {}",
                        body.get("msg").and_then(Value::as_str).unwrap_or("unknown")
                    ));
                }
            }
        }
        // Fail-closed: webhook delivery notifies operators; interactive callback approval
        // requires an external WebSocket listener implementing ImGateway.
        Ok(ApprovalDecision::Rejected {
            reason: format!(
                "Feishu approval card `{}` dispatched (app_id={}); fail-closed until callback approval is implemented.",
                req.request_id, self.config.app_id
            ),
        })
    }

    async fn send_notification(&self, title: &str, body: &str) -> anyhow::Result<()> {
        if let Some(webhook) = &self.config.webhook_url {
            let payload = json!({
                "msg_type": "text",
                "content": { "text": format!("[{title}]\n{body}") }
            });
            let resp = self
                .http
                .post(webhook)
                .json(&payload)
                .send()
                .await?
                .error_for_status()?;
            let parsed: Value = resp.json().await.unwrap_or_default();
            if let Some(code) = parsed.get("code").and_then(Value::as_i64) {
                if code != 0 {
                    return Err(anyhow!(
                        "Feishu notification error code {code}: {}",
                        parsed
                            .get("msg")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown")
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Telegram Bot API gateway skeleton for international users.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelegramConfig {
    pub bot_token: String,
    pub chat_id: String,
}

pub struct TelegramGateway {
    config: TelegramConfig,
}

impl TelegramGateway {
    pub fn new(config: TelegramConfig) -> Self {
        Self { config }
    }

    pub fn build_approval_keyboard(req: &ApprovalRequest) -> Value {
        json!({
            "inline_keyboard": [[
                { "text": "Approve", "callback_data": format!("approve:{}", req.request_id) },
                { "text": "Reject", "callback_data": format!("reject:{}", req.request_id) }
            ]]
        })
    }
}

#[async_trait]
impl ImGateway for TelegramGateway {
    fn provider_name(&self) -> &'static str {
        "telegram"
    }

    async fn request_approval(&self, req: &ApprovalRequest) -> anyhow::Result<ApprovalDecision> {
        let _kb = Self::build_approval_keyboard(req);
        Ok(ApprovalDecision::Rejected {
            reason: format!(
                "Telegram approval request `{}` prepared for chat `{}`; awaiting callback listener.",
                req.request_id, self.config.chat_id
            ),
        })
    }

    async fn send_notification(&self, title: &str, body: &str) -> anyhow::Result<()> {
        tracing::info!(chat_id = %self.config.chat_id, title, body, "Telegram notification");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feishu_card_contains_request_id_and_buttons() {
        let req = ApprovalRequest::new("exec_command", RiskLevel::Critical, "rm -rf /tmp/test");
        let card = FeishuGateway::build_approval_card_payload(&req);
        assert_eq!(card["msg_type"], "interactive");
        assert_eq!(card["card"]["header"]["template"], "red");
        let serialized = card.to_string();
        assert!(serialized.contains(&req.request_id));
        assert!(serialized.contains("Approve"));
        assert!(serialized.contains("Reject"));
    }

    #[tokio::test]
    async fn deny_by_default_rejects_high_risk() {
        let gw = DenyByDefaultGateway;
        let req = ApprovalRequest::new("shutdown", RiskLevel::High, "shutdown -h now");
        let decision = gw.request_approval(&req).await.unwrap();
        assert!(matches!(decision, ApprovalDecision::Rejected { .. }));
    }
}
