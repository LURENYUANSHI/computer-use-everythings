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

async function callBackend(cmd, args, outputEl, triggerBtn) {
  if (!invoke) {
    outputEl.textContent = `Preview mode (outside Tauri runtime). Would invoke: ${cmd}(${JSON.stringify(args || {})})`;
    return;
  }
  if (triggerBtn) triggerBtn.disabled = true;
  try {
    outputEl.textContent = 'Running...';
    const res = await invoke(cmd, args || {});
    outputEl.textContent = JSON.stringify(res, null, 2);
  } catch (err) {
    outputEl.textContent = `Error: ${err}`;
  } finally {
    if (triggerBtn) triggerBtn.disabled = false;
  }
}

document.getElementById('btn-check-perms').addEventListener('click', (e) => {
  callBackend('check_permissions', {}, document.getElementById('perm-output'), e.currentTarget);
});

document.getElementById('btn-request-perms').addEventListener('click', (e) => {
  callBackend(
    'request_permissions',
    { openSettings: true },
    document.getElementById('perm-output'),
    e.currentTarget
  );
});

// Automatically run permission preflight and resolve absolute cue-mcp binary path on open
window.addEventListener('DOMContentLoaded', async () => {
  callBackend('check_permissions', {}, document.getElementById('perm-output'));
  if (invoke) {
    try {
      const resolved = await invoke('default_binary_path', {});
      const input = document.getElementById('binary-path');
      if (resolved && !input.value.trim()) {
        input.value = resolved;
      }
    } catch (_) {
      // Leave placeholder if unresolved
    }
  }
});

document.getElementById('btn-scan-cdp').addEventListener('click', (e) => {
  callBackend('scan_cdp_targets', {}, document.getElementById('cdp-output'), e.currentTarget);
});

document.querySelectorAll('.launch-btn').forEach((btn) => {
  btn.addEventListener('click', () => {
    callBackend(
      'launch_app_with_cdp',
      { app: btn.dataset.app, port: Number(btn.dataset.port) },
      document.getElementById('cdp-output'),
      btn
    );
  });
});

document.querySelectorAll('.config-btn').forEach((btn) => {
  btn.addEventListener('click', () => {
    const output = document.getElementById('config-output');
    const binaryPath = document.getElementById('binary-path').value.trim();
    if (!binaryPath) {
      output.textContent = 'Error: please enter the absolute path to your compiled `cue-mcp` binary first.';
      return;
    }
    callBackend(
      'write_mcp_config',
      { client: btn.dataset.client, binaryPath, dryRun: false },
      output,
      btn
    );
  });
});

document.getElementById('kill-switch-btn').addEventListener('click', (e) => {
  const killOut = document.getElementById('kill-output');
  killOut.classList.remove('hidden');
  callBackend(
    'trigger_emergency_stop',
    { reason: 'Emergency Stop pressed in cue-desktop UI' },
    killOut,
    e.currentTarget
  );
});
