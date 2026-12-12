use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use chromiumoxide::browser::Browser;
use chromiumoxide::cdp::browser_protocol::input::{
    DispatchKeyEventParams, DispatchKeyEventType, DispatchMouseEventParams, DispatchMouseEventType,
    InsertTextParams, MouseButton,
};
use chromiumoxide::Page;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use crate::discovery::CdpTargetInfo;

const CDP_DOM_TIMEOUT: Duration = Duration::from_secs(15);

async fn with_cdp_timeout<T, Fut>(cancel: &CancellationToken, label: &str, fut: Fut) -> Result<T>
where
    Fut: std::future::Future<Output = Result<T>>,
{
    tokio::select! {
        _ = cancel.cancelled() => Err(anyhow!("operation cancelled by kill switch during {label}")),
        res = timeout(CDP_DOM_TIMEOUT, fut) => match res {
            Ok(inner) => inner,
            Err(_) => Err(anyhow!("CDP `{label}` timed out after {}s", CDP_DOM_TIMEOUT.as_secs())),
        },
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DomRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DomElement {
    pub cue_id: String,
    pub tag: String,
    pub role: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub selector: String,
    pub bounds: DomRect,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DomPageSnapshot {
    pub target_id: String,
    pub title: String,
    pub url: String,
    pub total_matched: usize,
    pub elements: Vec<DomElement>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdpDomActionRequest {
    pub target_id: String,
    /// One of: "click", "double_click", "right_click", "hover", "type_text", "press_key", "scroll".
    pub action: String,
    pub selector: Option<String>,
    /// Match visible DOM element by text/title/aria-label (e.g. "软件设计师", "资源声明.txt", "下载").
    pub text_match: Option<String>,
    #[serde(default)]
    pub exact_match: bool,
    pub input_text: Option<String>,
    pub key: Option<String>,
    pub delta_y: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdpDomActionResult {
    pub target_id: String,
    pub action: String,
    pub matched_text: Option<String>,
    pub click_point: Option<(f64, f64)>,
    pub detail: String,
}

/// Silently inspects interactive/visible DOM elements inside any Electron/Chromium window over CDP.
/// Does NOT steal OS focus or move the physical mouse.
pub async fn observe_cdp_dom(
    target: &CdpTargetInfo,
    query: Option<&str>,
    max_elements: usize,
    cancel: CancellationToken,
) -> Result<DomPageSnapshot> {
    if cancel.is_cancelled() {
        return Err(anyhow!("operation cancelled by kill switch"));
    }

    let (mut browser, mut handler) = with_cdp_timeout(&cancel, "Browser::connect", async {
        Browser::connect(&target.browser_ws_url)
            .await
            .with_context(|| format!("failed to connect to CDP at {}", target.browser_ws_url))
    })
    .await?;

    let handler_task = tokio::spawn(async move {
        while let Some(ev) = handler.next().await {
            if ev.is_err() {
                break;
            }
        }
    });

    let res = with_cdp_timeout(&cancel, "observe_cdp_dom", async {
        let _ = browser.fetch_targets().await;
        let mut pages = browser.pages().await.context("failed to list CDP pages")?;
        if pages.is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            pages = browser.pages().await.context("failed to list CDP pages")?;
        }
        let page = select_page(&pages, target)
            .ok_or_else(|| anyhow!("no matching CDP page for target {}", target.target_id))?;

        let query_json = serde_json::to_string(&query.unwrap_or(""))?;
        let limit = max_elements.clamp(1, 200);

        let script = format!(
            r#"(() => {{
                const query = ({query_json}).trim().toLowerCase();
                const limit = {limit};
                // Collect elements across light DOM and open Shadow DOM roots
                const all = [];
                function collect(root) {{
                    const nodes = root.querySelectorAll('*');
                    for (const el of nodes) {{
                        all.push(el);
                        if (el.shadowRoot) collect(el.shadowRoot);
                    }}
                }}
                collect(document);
                const results = [];
                let seq = 0;

                function isVisible(el) {{
                    const rect = el.getBoundingClientRect();
                    if (rect.width < 2 || rect.height < 2) return false;
                    const style = window.getComputedStyle(el);
                    if (style.display === 'none' || style.visibility === 'hidden' || Number(style.opacity) === 0) return false;
                    return rect.bottom > 0 && rect.right > 0 && rect.top < window.innerHeight + 200 && rect.left < window.innerWidth + 200;
                }}

                function directOrShortText(el) {{
                    const t = (el.innerText || el.textContent || '').replace(/\s+/g, ' ').trim();
                    if (t.length > 0 && t.length <= 160) return t;
                    return (el.getAttribute('aria-label') || el.getAttribute('title') || el.getAttribute('placeholder') || '').trim();
                }}

                const seen = new Set();
                for (const el of all) {{
                    const tag = el.tagName.toLowerCase();
                    if (['script','style','svg','path','meta','link','head','html','body'].includes(tag)) continue;
                    if (!isVisible(el)) continue;

                    const role = (el.getAttribute('role') || '').toLowerCase();
                    const titleAttr = (el.getAttribute('title') || el.getAttribute('aria-label') || '').trim();
                    const text = directOrShortText(el);
                    const isInteractive =
                        ['button','a','input','textarea','select','li','tr'].includes(tag) ||
                        ['button','link','menuitem','option','row','treeitem','tab','checkbox','textbox'].includes(role) ||
                        el.onclick != null ||
                        window.getComputedStyle(el).cursor === 'pointer';

                    const combined = (text + ' ' + titleAttr).toLowerCase();
                    if (query) {{
                        if (!combined.includes(query)) continue;
                        // Prefer deepest matching nodes so we don't emit huge wrapper divs
                        const hasMatchingChild = Array.from(el.children).some(ch => {{
                            const ct = ((ch.innerText || ch.textContent || '') + ' ' + (ch.getAttribute('title') || '')).toLowerCase();
                            return ct.includes(query);
                        }});
                        if (hasMatchingChild) continue;
                    }} else {{
                        if (!isInteractive && !titleAttr) continue;
                        if (!text && !titleAttr && tag !== 'input' && tag !== 'textarea') continue;
                        // Avoid duplicating identical text from wrapper + inner span
                        if (el.children.length > 0 && !['button','a','input','textarea'].includes(tag)) {{
                            const childSame = Array.from(el.children).some(ch => ((ch.innerText || '').replace(/\s+/g,' ').trim()) === text && text.length > 0);
                            if (childSame) continue;
                        }}
                    }}

                    const rect = el.getBoundingClientRect();
                    const dedupKey = `${{text}}|${{Math.round(rect.x/4)}}|${{Math.round(rect.y/4)}}`;
                    if (seen.has(dedupKey)) continue;
                    seen.add(dedupKey);

                    const cueId = `cue-${{seq++}}`;
                    el.setAttribute('data-cue-id', cueId);
                    results.push({{
                        cue_id: cueId,
                        tag,
                        role: role || tag,
                        text,
                        title: titleAttr || null,
                        selector: `[data-cue-id="${{cueId}}"]`,
                        bounds: {{
                            x: Math.round(rect.x),
                            y: Math.round(rect.y),
                            width: Math.round(rect.width),
                            height: Math.round(rect.height)
                        }}
                    }});
                    if (results.length >= limit) break;
                }}

                return JSON.stringify({{
                    total_matched: results.length,
                    elements: results
                }});
            }})()"#
        );

        let raw: String = page
            .evaluate(script)
            .await
            .context("failed to evaluate DOM observation script")?
            .into_value()
            .unwrap_or_else(|_| r#"{"total_matched":0,"elements":[]}"#.into());

        #[derive(Deserialize)]
        struct RawSnap {
            total_matched: usize,
            elements: Vec<DomElement>,
        }
        let parsed: RawSnap = serde_json::from_str(&raw)?;

        Ok(DomPageSnapshot {
            target_id: target.target_id.clone(),
            title: target.title.clone(),
            url: target.url.clone(),
            total_matched: parsed.total_matched,
            elements: parsed.elements,
        })
    })
    .await;

    handler_task.abort();
    res
}

/// Silently performs a real CDP mouse/keyboard/DOM action inside an Electron/Chromium window.
/// Never moves the physical OS mouse cursor, never steals OS focus, never touches the clipboard.
pub async fn perform_cdp_action(
    target: &CdpTargetInfo,
    req: &CdpDomActionRequest,
    cancel: CancellationToken,
) -> Result<CdpDomActionResult> {
    if cancel.is_cancelled() {
        return Err(anyhow!("operation cancelled by kill switch"));
    }

    // Validate action & required arguments BEFORE opening any CDP connection or mutating DOM!
    let action = req.action.trim().to_lowercase();
    match action.as_str() {
        "new_tab" => {
            if req
                .input_text
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
            {
                return Err(anyhow!("`input_text` (URL) is required for new_tab"));
            }
        }
        "press_key" => {
            if req.key.as_deref().map(str::trim).unwrap_or("").is_empty() {
                return Err(anyhow!("`key` is required for press_key"));
            }
        }
        "type_text" => {
            if req.input_text.is_none() {
                return Err(anyhow!("`input_text` is required for type_text"));
            }
            if req.selector.is_none() && req.text_match.is_none() {
                return Err(anyhow!(
                    "`selector` or `text_match` is required for type_text"
                ));
            }
        }
        "click" | "double_click" | "right_click" | "hover" => {
            if req.selector.is_none() && req.text_match.is_none() {
                return Err(anyhow!(
                    "`selector` or `text_match` is required for `{action}`"
                ));
            }
        }
        "scroll" => {}
        other => {
            return Err(anyhow!(
                "unsupported cdp_action `{other}`; expected click, double_click, right_click, hover, type_text, press_key, scroll, or new_tab"
            ));
        }
    }

    let (mut browser, mut handler) = with_cdp_timeout(&cancel, "Browser::connect", async {
        Browser::connect(&target.browser_ws_url)
            .await
            .with_context(|| format!("failed to connect to CDP at {}", target.browser_ws_url))
    })
    .await?;

    let handler_task = tokio::spawn(async move {
        while let Some(ev) = handler.next().await {
            if ev.is_err() {
                break;
            }
        }
    });

    let res = with_cdp_timeout(&cancel, "perform_cdp_action", async {

        if action == "new_tab" {
            let url = req
                .input_text
                .as_deref()
                .ok_or_else(|| anyhow!("`input_text` (URL) is required for new_tab"))?;
            let page = browser
                .new_page(url)
                .await
                .with_context(|| format!("failed to open CDP tab `{url}`"))?;
            let tid: String = page.target_id().clone().into();
            return Ok(CdpDomActionResult {
                target_id: format!("{}:{tid}", target.port),
                action,
                matched_text: Some(url.to_string()),
                click_point: None,
                detail: format!("Opened background CDP tab `{url}` silently"),
            });
        }

        let _ = browser.fetch_targets().await;
        let mut pages = browser.pages().await.context("failed to list CDP pages")?;
        if pages.is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            pages = browser.pages().await.context("failed to list CDP pages")?;
        }
        let page = select_page(&pages, target)
            .ok_or_else(|| anyhow!("no matching CDP page for target {}", target.target_id))?;

        if action == "press_key" {
            let key = req
                .key
                .as_deref()
                .ok_or_else(|| anyhow!("`key` is required for press_key"))?;
            let down = DispatchKeyEventParams::builder()
                .r#type(DispatchKeyEventType::KeyDown)
                .key(key.to_string())
                .build()
                .map_err(|e| anyhow!("{e}"))?;
            let up = DispatchKeyEventParams::builder()
                .r#type(DispatchKeyEventType::KeyUp)
                .key(key.to_string())
                .build()
                .map_err(|e| anyhow!("{e}"))?;
            page.execute(down).await?;
            page.execute(up).await?;
            return Ok(CdpDomActionResult {
                target_id: target.target_id.clone(),
                action,
                matched_text: None,
                click_point: None,
                detail: format!("Dispatched CDP key `{key}` silently"),
            });
        }

        if action == "scroll" && req.selector.is_none() && req.text_match.is_none() {
            let dy = req.delta_y.unwrap_or(400.0);
            let script = format!("window.scrollBy(0, {dy}); true;");
            let _ = page.evaluate(script).await?;
            return Ok(CdpDomActionResult {
                target_id: target.target_id.clone(),
                action,
                matched_text: None,
                click_point: None,
                detail: format!("Scrolled window by delta_y={dy}"),
            });
        }

        // Locate target element by selector or visible text match, scroll into view, return center coords
        let located = locate_element(
            page,
            req.selector.as_deref(),
            req.text_match.as_deref(),
            req.exact_match,
        )
        .await?;

        match action.as_str() {
            "click" => {
                dispatch_cdp_click(page, located.x, located.y, MouseButton::Left, 1).await?;
            }
            "double_click" => {
                dispatch_cdp_click(page, located.x, located.y, MouseButton::Left, 1).await?;
                dispatch_cdp_click(page, located.x, located.y, MouseButton::Left, 2).await?;
            }
            "right_click" => {
                dispatch_cdp_click(page, located.x, located.y, MouseButton::Right, 1).await?;
            }
            "hover" => {
                let mv = DispatchMouseEventParams::builder()
                    .r#type(DispatchMouseEventType::MouseMoved)
                    .x(located.x)
                    .y(located.y)
                    .build()
                    .map_err(|e| anyhow!("{e}"))?;
                page.execute(mv).await?;
            }
            "type_text" => {
                let text = req
                    .input_text
                    .as_deref()
                    .ok_or_else(|| anyhow!("`input_text` is required for type_text"))?;
                dispatch_cdp_click(page, located.x, located.y, MouseButton::Left, 1).await?;
                page.execute(InsertTextParams::new(text.to_string())).await?;
            }
            "scroll" => {
                let dy = req.delta_y.unwrap_or(400.0).clamp(-10_000.0, 10_000.0);
                let sel_json = serde_json::to_string(&located.cue_selector)?;
                let script = format!(
                    "(() => {{ const el = document.querySelector({sel_json}); if (el) {{ el.scrollBy(0, {dy}); el.removeAttribute('data-cue-last-target'); }} return true; }})()"
                );
                let _ = page.evaluate(script).await?;
            }
            other => {
                return Err(anyhow!(
                    "unsupported cdp_action `{other}`; expected click, double_click, right_click, hover, type_text, press_key, or scroll"
                ));
            }
        }

        Ok(CdpDomActionResult {
            target_id: target.target_id.clone(),
            action,
            matched_text: Some(located.text),
            click_point: Some((located.x, located.y)),
            detail: "Dispatched silent background CDP input event (no OS focus/mouse hijack)".into(),
        })
    })
    .await;

    handler_task.abort();
    res
}

#[derive(Deserialize)]
struct LocatedElement {
    x: f64,
    y: f64,
    text: String,
    cue_selector: String,
}

async fn locate_element(
    page: &Page,
    selector: Option<&str>,
    text_match: Option<&str>,
    exact_match: bool,
) -> Result<LocatedElement> {
    let sel_json = serde_json::to_string(&selector.unwrap_or(""))?;
    let txt_json = serde_json::to_string(&text_match.unwrap_or(""))?;
    let exact = if exact_match { "true" } else { "false" };

    let script = format!(
        r#"(() => {{
            const selector = {sel_json};
            const textMatch = ({txt_json}).trim();
            const exact = {exact};

            function collectAll(root, out) {{
                for (const node of root.querySelectorAll('*')) {{
                    out.push(node);
                    if (node.shadowRoot) collectAll(node.shadowRoot, out);
                }}
            }}
            function queryDeep(root, sel) {{
                try {{
                    const direct = root.querySelector(sel);
                    if (direct) return direct;
                }} catch (e) {{
                    throw new Error('invalid CSS selector: ' + e.message);
                }}
                for (const node of root.querySelectorAll('*')) {{
                    if (node.shadowRoot) {{
                        const nested = queryDeep(node.shadowRoot, sel);
                        if (nested) return nested;
                    }}
                }}
                return null;
            }}

            let el = null;
            if (selector) {{
                el = queryDeep(document, selector);
            }}

            if (!el && textMatch) {{
                const needle = textMatch.toLowerCase();
                const allNodes = [];
                collectAll(document, allNodes);
                const candidates = allNodes.filter(node => {{
                    const tag = node.tagName.toLowerCase();
                    if (['script','style','svg','path','head','html','body'].includes(tag)) return false;
                    const rect = node.getBoundingClientRect();
                    if (rect.width < 2 || rect.height < 2) return false;
                    const st = window.getComputedStyle(node);
                    if (st.display === 'none' || st.visibility === 'hidden' || Number(st.opacity) === 0) return false;

                    const t = (node.innerText || node.textContent || '').replace(/\s+/g, ' ').trim();
                    const title = (node.getAttribute('title') || '').trim();
                    const aria = (node.getAttribute('aria-label') || '').trim();

                    if (exact) {{
                        return t.toLowerCase() === needle || title.toLowerCase() === needle || aria.toLowerCase() === needle;
                    }}
                    return t.toLowerCase().includes(needle) || title.toLowerCase().includes(needle) || aria.toLowerCase().includes(needle);
                }});

                // Choose the deepest (most specific) visible node with smallest area
                const leafCandidates = candidates.filter(node => {{
                    return !candidates.some(other => other !== node && node.contains(other));
                }});
                const pool = leafCandidates.length > 0 ? leafCandidates : candidates;
                pool.sort((a, b) => {{
                    const ra = a.getBoundingClientRect();
                    const rb = b.getBoundingClientRect();
                    return (ra.width * ra.height) - (rb.width * rb.height);
                }});
                el = pool[0] || null;
            }}

            if (!el) return JSON.stringify({{ found: false }});

            // Clear any stale target marker before tagging the newly located element
            const oldMarkers = [];
            collectAll(document, oldMarkers);
            for (const m of oldMarkers) {{
                if (m.hasAttribute('data-cue-last-target')) {{
                    m.removeAttribute('data-cue-last-target');
                }}
            }}

            el.scrollIntoView({{ block: 'center', inline: 'center' }});
            el.setAttribute('data-cue-last-target', '1');
            const rect = el.getBoundingClientRect();
            return JSON.stringify({{
                found: true,
                x: rect.left + rect.width / 2,
                y: rect.top + rect.height / 2,
                text: (el.innerText || el.getAttribute('title') || el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim().slice(0, 120),
                cue_selector: '[data-cue-last-target="1"]'
            }});
        }})()"#
    );

    let raw: String = page
        .evaluate(script)
        .await
        .context("failed to evaluate locate_element")?
        .into_value()
        .unwrap_or_else(|_| r#"{"found":false}"#.into());

    let val: serde_json::Value = serde_json::from_str(&raw)?;
    if val["found"].as_bool() != Some(true) {
        return Err(anyhow!(
            "element not found (selector={:?}, text_match={:?})",
            selector,
            text_match
        ));
    }

    Ok(LocatedElement {
        x: val["x"].as_f64().unwrap_or(0.0),
        y: val["y"].as_f64().unwrap_or(0.0),
        text: val["text"].as_str().unwrap_or("").to_string(),
        cue_selector: val["cue_selector"]
            .as_str()
            .unwrap_or("[data-cue-last-target=\"1\"]")
            .to_string(),
    })
}

async fn dispatch_cdp_click(
    page: &Page,
    x: f64,
    y: f64,
    button: MouseButton,
    click_count: i64,
) -> Result<()> {
    let move_ev = DispatchMouseEventParams::builder()
        .r#type(DispatchMouseEventType::MouseMoved)
        .x(x)
        .y(y)
        .build()
        .map_err(|e| anyhow!("{e}"))?;
    page.execute(move_ev).await?;

    let down_ev = DispatchMouseEventParams::builder()
        .r#type(DispatchMouseEventType::MousePressed)
        .x(x)
        .y(y)
        .button(button.clone())
        .click_count(click_count)
        .build()
        .map_err(|e| anyhow!("{e}"))?;
    page.execute(down_ev).await?;

    let up_ev = DispatchMouseEventParams::builder()
        .r#type(DispatchMouseEventType::MouseReleased)
        .x(x)
        .y(y)
        .button(button)
        .click_count(click_count)
        .build()
        .map_err(|e| anyhow!("{e}"))?;
    page.execute(up_ev).await?;

    Ok(())
}

fn select_page<'a>(pages: &'a [Page], target: &CdpTargetInfo) -> Option<&'a Page> {
    pages
        .iter()
        .find(|p| p.target_id().as_ref() == target.page_id)
}
