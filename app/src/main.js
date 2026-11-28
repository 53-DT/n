import './polyfills';
import { applyDocLang, t } from './i18n';
import { start, api } from './api';
import { startBrowser, showFatal } from './browser';

applyDocLang();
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
