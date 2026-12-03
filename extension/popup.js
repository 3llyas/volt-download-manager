'use strict';
const $ = (id) => document.getElementById(id);
chrome.runtime.sendMessage('status', (s) => {
  if (!s) return;
  $('dot').classList.toggle('ok', s.connected);
  $('dot').title = s.connected ? 'Connected' : 'Not connected';
  $('status').textContent = s.connected ? `Connected to Strata ${s.info.version}` : 'Strata is not running (or uses another port).';
  $('enabled').checked = s.config.enabled;
  $('port').value = s.config.port;
  chrome.tabs.query({ active: true, currentWindow: true }, ([tab]) => {
    $('video').disabled = !s.connected || !/^https?:/i.test(tab?.url || '');
    $('video').onclick = () => chrome.runtime.sendMessage({ type: 'video', url: tab.url, title: tab.title }, (r) => {
      if (r?.ok) window.close();
      else $('videoNote').textContent = r?.error || 'Strata did not answer.';
    });
  });
});
chrome.storage.local.get({ videoButton: true }, (c) => { $('videoButton').checked = c.videoButton !== false; });
$('videoButton').addEventListener('change', (e) => chrome.storage.local.set({ videoButton: e.target.checked }));
$('enabled').addEventListener('change', (e) => chrome.storage.local.set({ enabled: e.target.checked }));
$('port').addEventListener('change', (e) => chrome.storage.local.set({ port: Number(e.target.value) || 6830 }));
