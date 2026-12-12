const invoke = window.__TAURI__?.core?.invoke;

const steps = document.querySelectorAll('.step');
steps.forEach((btn) => {
  btn.addEventListener('click', () => {
    steps.forEach((b) => b.classList.remove('active'));
    btn.classList.add('active');
    const id = btn.dataset.step;
    document.querySelectorAll('section.card').forEach((panel) => panel.classList.add('hidden'));
    document.getElementById(`panel-${id}`).classList.remove('hidden');
  });
});

async function callBackend(cmd, args, outputEl) {
  if (!invoke) {
    outputEl.textContent = `Preview mode (outside Tauri runtime). Would invoke: ${cmd}(${JSON.stringify(args || {})})`;
    return;
  }
  try {
    outputEl.textContent = 'Running...';
    const res = await invoke(cmd, args || {});
    outputEl.textContent = JSON.stringify(res, null, 2);
  } catch (err) {
    outputEl.textContent = `Error: ${err}`;
  }
}

document.getElementById('btn-check-perms').addEventListener('click', () => {
  callBackend('check_permissions', {}, document.getElementById('perm-output'));
});

document.getElementById('btn-request-perms').addEventListener('click', () => {
  callBackend('request_permissions', { openSettings: true }, document.getElementById('perm-output'));
});

// Automatically run permission preflight immediately on window open
window.addEventListener('DOMContentLoaded', () => {
  callBackend('check_permissions', {}, document.getElementById('perm-output'));
});

document.getElementById('btn-scan-cdp').addEventListener('click', () => {
  callBackend('scan_cdp_targets', {}, document.getElementById('cdp-output'));
});

document.querySelectorAll('.launch-btn').forEach((btn) => {
  btn.addEventListener('click', () => {
    callBackend(
      'launch_app_with_cdp',
      { app: btn.dataset.app, port: Number(btn.dataset.port) },
      document.getElementById('cdp-output')
    );
  });
});

document.querySelectorAll('.config-btn').forEach((btn) => {
  btn.addEventListener('click', () => {
    const binaryPath = document.getElementById('binary-path').value.trim();
    callBackend(
      'write_mcp_config',
      { client: btn.dataset.client, binaryPath, dryRun: false },
      document.getElementById('config-output')
    );
  });
});

document.getElementById('kill-switch-btn').addEventListener('click', () => {
  alert('Emergency Kill Switch triggered! In MCP mode, call the `kill_switch` tool with action="trigger" to immediately cancel all active tokens.');
});
