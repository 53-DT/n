'use strict';
// Builds dist/app (web UI), dist/service (launcher + Rust binary) and the IPK.
//   node tools/build.js            -> IPK in the project root
//   NETFILES_BIN=path node ...     -> use another netfiles-server binary
const fs = require('fs');
const path = require('path');
const { execFileSync } = require('child_process');
const esbuild = require('esbuild');

const root = path.join(__dirname, '..');
const dist = path.join(root, 'dist');
const appinfo = JSON.parse(fs.readFileSync(path.join(root, 'app/appinfo.json'), 'utf8'));
const version = appinfo.version;
const TARGET = 'armv7-unknown-linux-musleabi';
const bin = process.env.NETFILES_BIN || path.join(root, 'server/target', TARGET, 'release/netfiles-server');

function cp(from, to) { fs.mkdirSync(path.dirname(to), { recursive: true }); fs.copyFileSync(from, to); }

// Older webOS Chromium (53/68): no flex "gap", no "inset".
function compatCss(css) {
  css = css.replace(/inset:\s*([^;}]+);/g, (m, v) => {
    const p = v.trim().split(/\s+/);
    let t, r, b, l;
    if (p.length === 1) t = r = b = l = p[0];
    else if (p.length === 2) { t = b = p[0]; r = l = p[1]; }
    else if (p.length === 3) { t = p[0]; r = l = p[1]; b = p[2]; }
    else { t = p[0]; r = p[1]; b = p[2]; l = p[3]; }
    return 'top:' + t + ';right:' + r + ';bottom:' + b + ';left:' + l + ';';
  });
  let extra = '';
  css.replace(/([^{}]+)\{([^{}]*)\}/g, (m, sel, body) => {
    if (/^\s*@/.test(sel) || !/display:\s*(inline-)?flex/.test(body)) return m;
    const g = /(?:^|[;\s])gap:\s*(\d+)px\s*(?:;|$)/.exec(body);
    if (!g) return m;
    const col = /flex-direction:\s*column/.test(body);
    const sels = sel.split(',').map((s) => s.trim()).filter(Boolean);
    const a = sels.map((s) => s + ' > * + *').join(',');
    const r = sels.map((s) => '[dir=rtl] ' + s + ' > * + *').join(',');
    if (col) extra += a + '{margin-top:' + g[1] + 'px}\n';
    else extra += a + '{margin-left:' + g[1] + 'px}\n' + r + '{margin-left:0;margin-right:' + g[1] + 'px}\n';
    return m;
  });
  return css + '\n/* webOS 4 flex-gap fallback */\n' + extra;
}

fs.rmSync(dist, { recursive: true, force: true });
const appOut = path.join(dist, 'app');
const svcOut = path.join(dist, 'service');

esbuild.buildSync({
  entryPoints: [path.join(root, 'app/src/main.js')],
  bundle: true, minify: true, format: 'iife', target: ['chrome53'],
  define: { __VERSION__: JSON.stringify(version) },
  outfile: path.join(appOut, 'app.js'), logLevel: 'warning',
});
const css = compatCss(fs.readFileSync(path.join(root, 'app/style.css'), 'utf8'));
fs.mkdirSync(appOut, { recursive: true });
fs.writeFileSync(path.join(appOut, 'style.css'), esbuild.transformSync(css, { loader: 'css', minify: true, target: 'chrome53' }).code);
for (const f of ['index.html', 'icon.png', 'largeIcon.png', 'appinfo.json']) cp(path.join(root, 'app', f), path.join(appOut, f));
cp(path.join(root, 'node_modules/vazirmatn/fonts/webfonts/Vazirmatn[wght].woff2'), path.join(appOut, 'fonts/Vazirmatn.woff2'));
cp(path.join(root, 'node_modules/vazirmatn/OFL.txt'), path.join(appOut, 'fonts/OFL.txt'));

for (const f of ['index.js', 'services.json', 'package.json']) cp(path.join(root, 'service', f), path.join(svcOut, f));
if (!fs.existsSync(bin)) { console.error('Rust binary not found: ' + bin); process.exit(1); }
cp(bin, path.join(svcOut, 'bin/netfiles-server'));
fs.chmodSync(path.join(svcOut, 'bin/netfiles-server'), 0o755);

console.log('built dist/ (version ' + version + ')');
execFileSync(path.join(root, 'node_modules/.bin/ares-package'), ['--no-minify', '-o', root, appOut, svcOut], { stdio: 'inherit' });
