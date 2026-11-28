import './polyfills';
import { applyDocLang, t } from './i18n';
import { start, api } from './api';
import { startBrowser, showFatal } from './browser';

applyDocLang();
(function () {
  var c = document.getElementById('content');
  if (c) c.innerHTML = '<div class="center"><div class="big">Starting service…</div></div>';
})();
start()
  .then(() => {
    let conns = [];
    try { conns = JSON.parse(localStorage.getItem('nf.conns') || '[]'); } catch (e) { /* ignore */ }
    return api.setConnections(conns);
  })
  .then(() => startBrowser())
  .catch((e) => {
    startBrowser();
    showFatal(t('serviceError', { e: e.message }));
  });
