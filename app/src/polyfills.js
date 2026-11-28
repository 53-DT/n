// Small polyfills for the older Chromium builds in webOS 4.x TVs.
if (!Promise.prototype.finally) {
  Promise.prototype.finally = function (f) {
    var P = this.constructor;
    return this.then(
      function (v) { return P.resolve(f()).then(function () { return v; }); },
      function (e) { return P.resolve(f()).then(function () { throw e; }); }
    );
  };
}
if (!Object.entries) Object.entries = function (o) { return Object.keys(o).map(function (k) { return [k, o[k]]; }); };
if (!Object.values) Object.values = function (o) { return Object.keys(o).map(function (k) { return o[k]; }); };
if (!String.prototype.padStart) {
  String.prototype.padStart = function (n, c) {
    var s = String(this); c = c === undefined ? ' ' : String(c);
    while (s.length < n) s = c + s;
    return s;
  };
}
