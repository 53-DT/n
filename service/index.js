'use strict';
// webOS 4 / Node 0.12-compatible service shim.
// webOS starts this JavaScript service; it launches the Rust HTTP server and
// reads {"port","token"} from the server's first stdout line.
var Service = require('webos-service');
var cp = require('child_process');
var fs = require('fs');
var os = require('os');
var path = require('path');
var crypto = require('crypto');

var service = new Service('com.netfiles.rust.service');
var BIN_DIR = path.join(__dirname, 'bin');
var BIN_NAME = 'netfiles-server';
var child = null, info = null, starting = null, subs = 0, idleTimer = null;

function prepare(dir) {
  var target = path.join(dir, BIN_NAME);
  if (dir !== BIN_DIR) {
    // fs.copyFileSync does not exist in the TV's Node 0.12 runtime.
    fs.writeFileSync(target, fs.readFileSync(path.join(BIN_DIR, BIN_NAME)));
  }
  fs.chmodSync(target, 493); // 0755
  return target;
}

function logFd() {
  try { return fs.openSync('/tmp/netfiles-rs.log', 'a'); } catch (e) { return 'ignore'; }
}

function log(m) {
  try { fs.appendFileSync('/tmp/netfiles-rs.log', new Date().toISOString() + ' ' + m + '\n'); } catch (e) { /* ignore */ }
}

function spawnAt(bin, token) {
  return new Promise(function (resolve, reject) {
    var p, buf = '', done = false, timer;
    function fail(e) {
      if (done) return;
      done = true;
      clearTimeout(timer);
      try { if (p) p.kill(); } catch (x) { /* gone */ }
      reject(e);
    }
    try {
      p = cp.spawn(bin, ['--port', '7791', '--token', token], { stdio: ['pipe', 'pipe', logFd()] });
    } catch (e) { return reject(e); }
    timer = setTimeout(function () { fail(new Error('timeout starting ' + bin)); }, 6000);
    p.on('error', fail);
    p.on('exit', function (code) {
      if (!done) fail(new Error('exit ' + code));
      else if (child === p) { child = null; info = null; }
    });
    p.stdout.on('data', function (d) {
      if (done) return;
      buf += d.toString();
      var i = buf.indexOf('\n');
      if (i < 0) return;
      try {
        var j = JSON.parse(buf.slice(0, i));
        if (!j || !j.port || !j.token) throw new Error('invalid server startup response');
        done = true;
        clearTimeout(timer);
        resolve({ proc: p, port: j.port, token: j.token });
      } catch (e) { fail(e); }
    });
  });
}

function ensure() {
  if (info) return Promise.resolve(info);
  if (!starting) {
    var token = crypto.randomBytes(16).toString('hex');
    var dirs = [BIN_DIR, '/media/developer/temp', os.tmpdir()];

    function attempt(index, lastError) {
      if (index >= dirs.length) {
        return Promise.reject(lastError || new Error('cannot start netfiles-server'));
      }
      var bin;
      try {
        bin = prepare(dirs[index]);
      } catch (copyError) {
        log('prepare failed in ' + dirs[index] + ': ' + (copyError && copyError.message));
        return attempt(index + 1, copyError);
      }
      return spawnAt(bin, token).then(function (r) {
        child = r.proc;
        info = { port: r.port, token: r.token };
        return info;
      }, function (e) {
        log('start failed in ' + dirs[index] + ': ' + (e && e.message));
        return attempt(index + 1, e);
      });
    }

    starting = attempt(0, null);
    var clear = function () { starting = null; };
    starting.then(clear, clear);
  }
  return starting;
}

function killChild() {
  if (child) { try { child.kill(); } catch (e) { /* gone */ } }
  child = null;
  info = null;
}

service.register('start', function (msg) {
  if (idleTimer) { clearTimeout(idleTimer); idleTimer = null; }
  ensure().then(
    function (i) { msg.respond({ returnValue: true, port: i.port, token: i.token }); },
    function (e) { msg.respond({ returnValue: false, errorText: String(e && e.message) }); }
  );
});

var keep = service.register('keepAlive', function (msg) {
  if (msg.isSubscription) {
    subs++;
    if (idleTimer) { clearTimeout(idleTimer); idleTimer = null; }
  }
  msg.respond({ returnValue: true, subscribed: !!msg.isSubscription });
});
keep.on('cancel', function () {
  subs = Math.max(0, subs - 1);
  if (subs === 0 && !idleTimer) idleTimer = setTimeout(killChild, 30000);
});

process.on('exit', killChild);
process.on('SIGTERM', function () { killChild(); process.exit(0); });
process.on('SIGINT', function () { killChild(); process.exit(0); });
process.on('uncaughtException', function (e) { log('uncaught: ' + (e && e.stack)); });

log('service loaded');
