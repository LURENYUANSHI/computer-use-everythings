use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use chromiumoxide::browser::Browser;
use chromiumoxide::cdp::browser_protocol::input::InsertTextParams;
use chromiumoxide::Page;
use futures::StreamExt;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

use crate::discovery::CdpTargetInfo;
use crate::profiles::AppProfile;
use crate::state_machine::{DomObservation, StabilityTracker, TaskState};

const CDP_OP_TIMEOUT: Duration = Duration::from_secs(15);

async fn run_cancellable<T, Fut>(
    cancel: &CancellationToken,
    limit: Duration,
    label: &str,
    fut: Fut,
) -> Result<T>
where
    Fut: std::future::Future<Output = Result<T>>,
{
    tokio::select! {
        _ = cancel.cancelled() => Err(anyhow!("cancelled during {label}")),
        res = timeout(limit, fut) => match res {
            Ok(inner) => inner,
            Err(_) => Err(anyhow!("CDP operation `{label}` timed out after {}s", limit.as_secs())),
        },
    }
}

/// Executes a single silent background prompt dispatch & completion-wait cycle over CDP.
///
/// Key invariants:
/// - Never touches the OS clipboard (`arboard`). Uses `Input.insertText` / DOM events directly.
/// - Never steals OS foreground window focus.
/// - Honors `CancellationToken` (Global Kill Switch) at every step.
pub async fn run_cdp_prompt<F>(
    target: &CdpTargetInfo,
    profile: &AppProfile,
    prompt: &str,
    timeout_ms: u64,
    cancel: CancellationToken,
    mut on_state: F,
) -> Result<String>
where
    F: FnMut(TaskState),
{
    if cancel.is_cancelled() {
        return Err(anyhow!("cancelled before CDP connect"));
    }

    on_state(TaskState::Dispatching);

    let (browser, mut handler) =
        run_cancellable(&cancel, CDP_OP_TIMEOUT, "Browser::connect", async {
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

    let result = execute_on_browser(
        &browser, target, profile, prompt, timeout_ms, cancel, on_state,
    )
    .await;
    handler_task.abort();
    result
}

async fn execute_on_browser<F>(
    browser: &Browser,
    target: &CdpTargetInfo,
    profile: &AppProfile,
    prompt: &str,
    timeout_ms: u64,
    cancel: CancellationToken,
    mut on_state: F,
) -> Result<String>
where
    F: FnMut(TaskState),
{
    let pages = run_cancellable(&cancel, CDP_OP_TIMEOUT, "browser.pages", async {
        browser.pages().await.context("failed to list CDP pages")
    })
    .await?;

    let page = select_page(&pages, target)
        .ok_or_else(|| anyhow!("no matching CDP page found for target {}", target.target_id))?;

    // 1. Capture baseline assistant messages before dispatching our prompt
    let baseline = run_cancellable(&cancel, CDP_OP_TIMEOUT, "observe_dom(baseline)", async {
        observe_dom(page, profile).await
    })
    .await
    .unwrap_or(DomObservation {
        response_count: 0,
        latest_text: String::new(),
        is_generating: false,
    });

    // 2. Focus the DOM input inside the webview (no OS window activation!)
    run_cancellable(&cancel, CDP_OP_TIMEOUT, "focus_input_dom", async {
        focus_input_dom(page, profile).await
    })
    .await?;

    // 3. Inject text silently via CDP Input.insertText (lock-free, no clipboard contention)
    let inserted = run_cancellable(&cancel, CDP_OP_TIMEOUT, "Input.insertText", async {
        page.execute(InsertTextParams::new(prompt.to_string()))
            .await
            .map_err(|e| anyhow!("{e}"))
    })
    .await;
    if let Err(err) = inserted {
        tracing::warn!("CDP Input.insertText fallback to DOM injection: {err}");
        run_cancellable(&cancel, CDP_OP_TIMEOUT, "inject_text_dom_fallback", async {
            inject_text_dom_fallback(page, profile, prompt).await
        })
        .await?;
    }

    // 4. Submit the prompt
    run_cancellable(&cancel, CDP_OP_TIMEOUT, "submit_prompt_dom", async {
        submit_prompt_dom(page, profile).await
    })
    .await?;
    on_state(TaskState::Generating);

    // 5. Run Generating -> Stabilizing -> Completed state machine
    let started = Instant::now();
    let deadline = Duration::from_millis(timeout_ms);
    let poll_interval = Duration::from_millis(profile.poll_interval_ms.max(150));
    let mut tracker = StabilityTracker::new(
        baseline.response_count,
        baseline.latest_text,
        profile.stability_window_ms,
    );
    let mut last_state = TaskState::Generating;

    loop {
        if cancel.is_cancelled() {
            on_state(TaskState::Cancelled);
            return Err(anyhow!("task cancelled by kill switch"));
        }

        let elapsed = started.elapsed();
        if elapsed >= deadline {
            return Err(anyhow!(
                "timed out after {}ms waiting for sub-agent response",
                timeout_ms
            ));
        }

        tokio::select! {
            _ = cancel.cancelled() => {
                on_state(TaskState::Cancelled);
                return Err(anyhow!("task cancelled by kill switch"));
            }
            _ = sleep(poll_interval) => {}
        }

        if let Ok(obs) = run_cancellable(&cancel, CDP_OP_TIMEOUT, "observe_dom(poll)", async {
            observe_dom(page, profile).await
        })
        .await
        {
            let next_state = tracker.update(&obs, started.elapsed().as_millis() as u64);
            if next_state != last_state {
                last_state = next_state;
                on_state(next_state);
            }
            if next_state == TaskState::Completed {
                return Ok(tracker.latest_text().to_string());
            }
        }
    }
}

fn select_page<'a>(pages: &'a [Page], target: &CdpTargetInfo) -> Option<&'a Page> {
    pages
        .iter()
        .find(|p| p.target_id().as_ref() == target.page_id)
}

async fn focus_input_dom(page: &Page, profile: &AppProfile) -> Result<()> {
    let selectors_json = serde_json::to_string(&profile.input_selectors)?;
    let script = format!(
        r#"(() => {{
            const selectors = {selectors_json};
            for (const sel of selectors) {{
                const el = document.querySelector(sel);
                if (el) {{
                    el.focus();
                    return true;
                }}
            }}
            return false;
        }})()"#
    );

    let found: bool = page
        .evaluate(script)
        .await
        .context("failed to evaluate focus_input_dom")?
        .into_value()
        .unwrap_or(false);

    if !found {
        return Err(anyhow!(
            "could not find prompt input element for profile `{}`",
            profile.id
        ));
    }
    Ok(())
}

async fn inject_text_dom_fallback(page: &Page, profile: &AppProfile, prompt: &str) -> Result<()> {
    let selectors_json = serde_json::to_string(&profile.input_selectors)?;
    let prompt_json = serde_json::to_string(prompt)?;
    let script = format!(
        r#"(() => {{
            const selectors = {selectors_json};
            const text = {prompt_json};
            for (const sel of selectors) {{
                const el = document.querySelector(sel);
                if (!el) continue;
                el.focus();
                if (el.tagName === 'TEXTAREA' || el.tagName === 'INPUT') {{
                    el.value = text;
                }} else {{
                    el.textContent = text;
                }}
                el.dispatchEvent(new Event('input', {{ bubbles: true }}));
                return true;
            }}
            return false;
        }})()"#
    );
    let _ = page.evaluate(script).await?;
    Ok(())
}

async fn submit_prompt_dom(page: &Page, profile: &AppProfile) -> Result<()> {
    let submit_json = serde_json::to_string(&profile.submit_selectors)?;
    let input_json = serde_json::to_string(&profile.input_selectors)?;
    let script = format!(
        r#"(() => {{
            const submitSelectors = {submit_json};
            for (const sel of submitSelectors) {{
                const btn = document.querySelector(sel);
                if (btn && !btn.disabled) {{
                    btn.click();
                    return 'clicked';
                }}
            }}
            const inputSelectors = {input_json};
            for (const sel of inputSelectors) {{
                const el = document.querySelector(sel);
                if (el) {{
                    el.dispatchEvent(new KeyboardEvent('keydown', {{ key: 'Enter', code: 'Enter', keyCode: 13, which: 13, bubbles: true }}));
                    return 'enter';
                }}
            }}
            return 'none';
        }})()"#
    );
    let _ = page.evaluate(script).await?;
    Ok(())
}

async fn observe_dom(page: &Page, profile: &AppProfile) -> Result<DomObservation> {
    let resp_json = serde_json::to_string(&profile.response_selectors)?;
    let gen_json = serde_json::to_string(&profile.generating_selectors)?;
    let script = format!(
        r#"(() => {{
            const respSelectors = {resp_json};
            const genSelectors = {gen_json};
            let nodes = [];
            for (const sel of respSelectors) {{
                const matched = Array.from(document.querySelectorAll(sel));
                if (matched.length > 0) {{
                    nodes = matched;
                    break;
                }}
            }}
            let isGenerating = false;
            for (const sel of genSelectors) {{
                const el = document.querySelector(sel);
                if (el && el.offsetParent !== null) {{
                    isGenerating = true;
                    break;
                }}
            }}
            const last = nodes.length > 0 ? nodes[nodes.length - 1] : null;
            const latestText = last ? (last.innerText || last.textContent || '').trim() : '';
            return JSON.stringify({{
                response_count: nodes.length,
                latest_text: latestText,
                is_generating: isGenerating
            }});
        }})()"#
    );

    let raw: String = page
        .evaluate(script)
        .await?
        .into_value()
        .unwrap_or_else(|_| {
            r#"{"response_count":0,"latest_text":"","is_generating":false}"#.into()
        });

    let obs: DomObservation = serde_json::from_str(&raw)?;
    Ok(obs)
}
