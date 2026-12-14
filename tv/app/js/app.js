// Padwing TV — UI controller. Talks to the WASM core (core/client.cc) through
// the exported pw_* functions and the Module.onEvent JSON events.
'use strict';

var VERSION = '0.2.0';

// Development builds only (DEVLOG set by build.sh): mirror the console to a PC.
if (typeof DEVLOG === 'string' && DEVLOG) {
  ['log', 'warn', 'error'].forEach(function (lvl) {
    var orig = console[lvl].bind(console);
    console[lvl] = function () {
      var msg = Array.prototype.map.call(arguments, function (a) { return typeof a === 'string' ? a : JSON.stringify(a); }).join(' ');
      orig(msg);
      try { var x = new XMLHttpRequest(); x.open('POST', 'http://' + DEVLOG + '/log'); x.send(lvl + ': ' + msg); } catch (e) {}
    };
  });
  window.onerror = function (m, src, line) { console.error('uncaught ' + m + ' at ' + src + ':' + line); };
}
var KEY = { LEFT: 37, UP: 38, RIGHT: 39, DOWN: 40, ENTER: 13, BACK: 10009, ESC: 27, BACKSPACE: 8 };

// ------------------------------------------------------------------ storage

function load(k, d) { try { var v = localStorage.getItem('pw.' + k); return v ? JSON.parse(v) : d; } catch (e) { return d; } }
function save(k, v) { try { localStorage.setItem('pw.' + k, JSON.stringify(v)); } catch (e) {} }

var settings = Object.assign({ res: 'auto', audio: 1, stats: 0, tipDone: false, profile: 0 }, load('settings', {}));
// v2: resolution follows the panel unless the user picks one (v1 saved 1080p by default).
if (settings.v !== 2) { settings.res = 'auto'; settings.v = 2; save('settings', settings); }

// Native size of the TV panel; 8K panels get 4K (the decoder's comfortable limit).
function panelRes() {
  try {
    if (webapis.productinfo.is8KPanelSupported && webapis.productinfo.is8KPanelSupported()) return '3840x2160';
    if (webapis.productinfo.isUdPanelSupported()) return '3840x2160';
  } catch (e) {}
  return '1920x1080';
}
var paired = load('hosts', {});          // id -> {id, name, fp, ip, port, last}
var lastHostId = load('last', null);

// ------------------------------------------------------------------ state

var core = null;                // set when the WASM core is ready
var found = {};                 // discovered hosts by id
var screen = 'home';
var session = null;             // {target, hostName, state}
var streaming = false;
var stats = null, cfg = null;
var autoTimer = null, autoLeft = 0, autoCancelled = false;
var panelTimer = null, toastTimer = null;
var entryMode = null, entryValue = '', entryMax = 0;
var pads = {};                  // gamepad index -> {buttons, axes, name}

// ------------------------------------------------------------------ helpers

function $(id) { return document.getElementById(id); }
function qa(sel, root) { return Array.prototype.slice.call((root || document).querySelectorAll(sel)); }
function call(name, types, args) { return core ? Module.ccall(name, null, types, args) : null; }

function translate() {
  qa('[data-t]').forEach(function (el) { el.textContent = t(el.getAttribute('data-t')); });
  qa('[data-aria]').forEach(function (el) { el.setAttribute('aria-label', t(el.getAttribute('data-aria'))); });
  document.documentElement.lang = LANG === 'pt' ? 'pt-BR' : 'en';
}

function show(name) {
  console.log('screen ' + name);
  if (name !== 'home') stopAuto();
  screen = name;
  ['home', 'entry', 'connecting', 'failed', 'settings'].forEach(function (s) { $(s).hidden = s !== name; });
  call('pw_discover', ['number'], [name === 'home' ? 1 : 0]);
  if (name === 'home') renderHosts();
  if (name === 'settings') renderSettings();
  focusFirst();
}

// ------------------------------------------------------------------ focus (spatial navigation)

var focused = null;

function visible(el) { return el.offsetParent !== null || getComputedStyle(el).position === 'fixed'; }

function focusables() {
  var layer = null;
  if (!$('panel').hidden) layer = $('panel');
  else if (!$('tip').hidden) layer = $('tip');
  else if (!streaming) layer = $(screen);
  if (!layer) return [];
  return qa('.focusable', layer).filter(function (el) { return !el.disabled && visible(el); });
}

function setFocus(el) {
  if (focused) focused.classList.remove('focused');
  focused = el;
  if (el) { el.classList.add('focused'); el.focus(); if (el.scrollIntoView) el.scrollIntoView({ block: 'nearest' }); }
}

function focusFirst() {
  var list = focusables();
  var sel = list.filter(function (e) { return e.classList.contains('selected'); });
  setFocus(list.length ? list[0] : null);
  if (screen === 'entry' && !streaming) setFocus(list.filter(function (e) { return e.textContent === '1'; })[0] || list[0]);
  return sel;
}

function move(dir) {
  var list = focusables();
  if (!list.length) return;
  if (!focused || list.indexOf(focused) < 0) { setFocus(list[0]); return; }
  var a = focused.getBoundingClientRect();
  var ax = a.left + a.width / 2, ay = a.top + a.height / 2;
  var best = null, bestScore = Infinity;
  list.forEach(function (el) {
    if (el === focused) return;
    var b = el.getBoundingClientRect();
    var bx = b.left + b.width / 2, by = b.top + b.height / 2;
    var dx = bx - ax, dy = by - ay;
    var ok = (dir === KEY.LEFT && dx < -4) || (dir === KEY.RIGHT && dx > 4) || (dir === KEY.UP && dy < -4) || (dir === KEY.DOWN && dy > 4);
    if (!ok) return;
    var along = (dir === KEY.LEFT || dir === KEY.RIGHT) ? Math.abs(dx) : Math.abs(dy);
    var across = (dir === KEY.LEFT || dir === KEY.RIGHT) ? Math.abs(dy) : Math.abs(dx);
    var score = along + across * 2.5;
    if (score < bestScore) { bestScore = score; best = el; }
  });
  if (best) setFocus(best);
}

// ------------------------------------------------------------------ home

function hostList() {
  var all = {};
  Object.keys(paired).forEach(function (id) { all[id] = Object.assign({ paired: true, online: false }, paired[id]); });
  Object.keys(found).forEach(function (id) {
    var f = found[id];
    all[id] = Object.assign(all[id] || {}, { id: id, name: f.name, ip: f.ip, port: f.port, shortFp: f.fp, online: true, paired: !!paired[id] });
  });
  return Object.keys(all).map(function (k) { return all[k]; })
    .sort(function (a, b) { return (b.online - a.online) || ((b.last || 0) - (a.last || 0)); });
}

function renderHosts() {
  var ul = $('hosts');
  var keep = focused && focused.parentNode === ul ? focused.getAttribute('data-id') : null;
  ul.innerHTML = '';
  var hosts = hostList();
  hosts.forEach(function (h) {
    var li = document.createElement('li');
    li.className = 'focusable';
    li.tabIndex = 0;
    li.setAttribute('data-id', h.id);
    li.setAttribute('role', 'listitem');
    var name = document.createElement('span'); name.className = 'name'; name.textContent = h.name || h.ip;
    var meta = document.createElement('span'); meta.className = 'meta'; meta.textContent = h.ip + (h.online ? '' : ' · offline');
    var tag = document.createElement('span'); tag.className = 'tag' + (h.paired ? ' paired' : '');
    tag.textContent = (h.paired ? '✓ ' : '') + t(h.paired ? 'paired_tag' : 'new_tag');
    li.appendChild(name); li.appendChild(meta); li.appendChild(tag);
    li.onclick = function () { connectTo(h); };
    ul.appendChild(li);
    if (keep === h.id) setFocus(li);
  });
  $('nohosts').hidden = hosts.length > 0;
  if (!focused || !document.body.contains(focused)) focusFirst();
  maybeAuto(hosts);
}

// One paired computer online: connect by itself after 2 s (cancellable).
function maybeAuto(hosts) {
  if (autoTimer || autoCancelled || screen !== 'home' || session) return;
  var online = hosts.filter(function (h) { return h.online; });
  if (online.length !== 1 || !online[0].paired) return;
  var h = online[0];
  autoLeft = 2;
  var banner = $('autoconnect');
  var tick = function () {
    banner.hidden = false;
    banner.textContent = t('autoconnect', { name: h.name, n: autoLeft });
    if (autoLeft-- <= 0) { stopAuto(); connectTo(h); return; }
    autoTimer = setTimeout(tick, 1000);
  };
  tick();
}

function stopAuto() {
  if (autoTimer) clearTimeout(autoTimer);
  autoTimer = null;
  $('autoconnect').hidden = true;
}

// ------------------------------------------------------------------ number entry (IP and PIN)

function openEntry(mode, opts) {
  entryMode = mode;
  entryValue = '';
  entryMax = mode === 'pin' ? 6 : 15;
  $('entry-title').textContent = t(mode === 'pin' ? 'pin_title' : 'ip_title');
  $('entry-hint').textContent = mode === 'pin' ? t('pin_hint', { host: opts.host }) : t('ip_hint');
  $('entry-error').textContent = opts && opts.error ? opts.error : '';
  $('key-dot').disabled = mode === 'pin';
  $('key-dot').style.visibility = mode === 'pin' ? 'hidden' : 'visible';
  if (mode === 'ip') entryValue = load('lastIp', '');
  renderEntry();
  show('entry');
  if (opts && opts.error) { var b = $('entry-boxes'); b.classList.remove('shake'); void b.offsetWidth; b.classList.add('shake'); }
}

function renderEntry() {
  var b = $('entry-boxes');
  b.innerHTML = '';
  b.className = 'boxes' + (entryMode === 'ip' ? ' ip' : '');
  if (entryMode === 'ip') {
    var d = document.createElement('div'); d.className = 'box cursor'; d.textContent = entryValue || ' ';
    b.appendChild(d);
  } else {
    for (var i = 0; i < 6; i++) {
      var c = document.createElement('div');
      c.className = 'box' + (i === entryValue.length ? ' cursor' : '');
      c.textContent = entryValue[i] || '';
      b.appendChild(c);
    }
  }
}

function entryKey(ch) {
  if (ch === 'del') entryValue = entryValue.slice(0, -1);
  else if (entryValue.length < entryMax && (ch !== '.' || entryMode === 'ip')) entryValue += ch;
  $('entry-error').textContent = '';
  renderEntry();
  if (entryMode === 'pin' && entryValue.length === 6) entryOk();
}

function entryOk() {
  if (entryMode === 'pin') {
    if (entryValue.length !== 6) return;
    call('pw_pin', ['string'], [entryValue]);
    show('connecting');
    setSteps('connecting');
    return;
  }
  var ip = entryValue.trim();
  if (!/^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.test(ip) || ip.split('.').some(function (p) { return +p > 255; })) {
    $('entry-error').textContent = t('ip_invalid');
    return;
  }
  save('lastIp', ip);
  var known = null;
  Object.keys(paired).forEach(function (id) { if (paired[id].ip === ip) known = paired[id]; });
  connectTo(known ? Object.assign({ paired: true }, known) : { id: null, name: ip, ip: ip, port: 47800 });
}

function entryCancel() {
  if (entryMode === 'pin') { call('pw_stop', [], []); session = null; }
  show('home');
}

// ------------------------------------------------------------------ session

function connectTo(h) {
  stopAuto();
  var res = (settings.res === 'auto' ? panelRes() : settings.res).split('x');
  session = { target: h, hostName: h.name || h.ip, state: 'connecting' };
  lastHostId = h.id;
  save('last', lastHostId);
  $('conn-title').textContent = t('connecting_to', { host: session.hostName });
  setSteps('connecting');
  show('connecting');
  var expected = h.id && paired[h.id] ? paired[h.id].fp : '';
  call('pw_connect', ['string', 'number', 'string', 'string', 'number', 'number', 'number', 'number'],
       [h.ip, h.port || 47800, expected, expected ? '' : (h.shortFp || ''), +res[0], +res[1], settings.profile, settings.audio]);
}

function setSteps(now) {
  var order = ['connecting', 'creating', 'starting'];
  var idx = order.indexOf(now);
  qa('#steps li').forEach(function (li, i) {
    li.className = i < idx ? 'done' : i === idx ? 'now' : '';
  });
}

function disconnect() {
  call('pw_stop', [], []);
  endStreaming();
  session = null;
  show('home');
}

function startStreaming() {
  streaming = true;
  pads = {};  // announce every controller to the new session
  document.body.classList.add('streaming');
  setFocus(null);
  try { webapis.appcommon.setScreenSaver(webapis.appcommon.AppCommonScreenSaverState.SCREEN_SAVER_OFF); } catch (e) {}
  if (!settings.tipDone) { $('tip').hidden = false; focusFirst(); }
  $('stats').hidden = !settings.stats;
}

function endStreaming() {
  streaming = false;
  document.body.classList.remove('streaming');
  closePanel();
  $('tip').hidden = true;
  $('toast').hidden = true;
  $('stats').hidden = true;
  try { webapis.appcommon.setScreenSaver(webapis.appcommon.AppCommonScreenSaverState.SCREEN_SAVER_ON); } catch (e) {}
}

function failMessage(e) {
  var key = 'err_' + e.code;
  var msg = e.msg && (e.code === 'busy' || e.code === 'pairing' || e.code === 'rejected' || e.code === 'host_ended') ? e.msg : null;
  return msg || t(key, { host: e.msg || (session && session.hostName) || '' });
}

function toast(text, ms) {
  var el = $('toast');
  el.textContent = text;
  el.hidden = false;
  if (toastTimer) clearTimeout(toastTimer);
  toastTimer = ms ? setTimeout(function () { el.hidden = true; }, ms) : null;
}

// ------------------------------------------------------------------ core events

function onEvent(json) {
  var e;
  try { e = JSON.parse(json); } catch (x) { return; }
  if (typeof DEVLOG === 'string' && DEVLOG && e.t !== 'identity') console.log('event ' + json.slice(0, 300));
  switch (e.t) {
    case 'identity':
      save('identity', { key: e.key, cert: e.cert });
      break;
    case 'ready':
      core = { ultraLow: e.ultraLow, fp: e.fp };
      show('home');
      autoStart();
      break;
    case 'fatal':
      $('fail-msg').textContent = t('err_core');
      show('failed');
      break;
    case 'host':
      var isNew = !found[e.id];
      found[e.id] = { name: e.name, fp: e.fp, ip: e.ip, port: e.port, seen: Date.now() };
      if (paired[e.id] && paired[e.id].ip !== e.ip) { paired[e.id].ip = e.ip; save('hosts', paired); }
      if (screen === 'home' && isNew) renderHosts();
      break;
    case 'paired':
      paired[e.id] = { id: e.id, name: e.name, fp: e.fp, ip: e.ip, port: e.port, last: Date.now() };
      save('hosts', paired);
      lastHostId = e.id;
      save('last', e.id);
      if (session) session.hostName = e.name;
      break;
    case 'state':
      onState(e);
      break;
    case 'config':
      cfg = e;
      break;
    case 'stats':
      stats = e;
      if (streaming) {
        if (e.q === 0) toast(t('unstable'), 3000);
        if (settings.stats) $('stats').textContent =
          e.fps + ' fps  ' + e.mbps + ' Mbit/s\nrede ' + e.rtt + ' ms  atraso ~' + e.lat + ' ms\nperdidos ' + e.drop + (cfg ? '\n' + cfg.w + 'x' + cfg.h + ' ' + cfg.codec : '');
        if (!$('panel').hidden) renderPanel();
      }
      break;
    case 'player_error':
      console.log('player error', e.code, e.msg);
      if (streaming) toast(t('err_player', { code: e.code + ' ' + e.msg }), 5000);
      break;
    case 'status':
      if (streaming && e.msg) toast(e.msg, 5000);
      break;
    case 'log':
      console.log('core:', e.msg);
      break;
  }
}

function onState(e) {
  if (!session && e.s !== 'ended') return;
  if (session) session.state = e.s;
  if (e.host && session) session.hostName = e.host;
  switch (e.s) {
    case 'connecting':
    case 'creating':
    case 'starting':
      if (streaming) break;
      $('conn-title').textContent = t('connecting_to', { host: session.hostName });
      setSteps(e.s);
      if (screen !== 'connecting') show('connecting');
      break;
    case 'pin':
      var err = e.wrong ? (e.attempts === 1 ? t('pin_wrong1') : t('pin_wrong', { n: e.attempts })) : '';
      openEntry('pin', { host: session.hostName, error: err });
      break;
    case 'streaming':
      $('toast').hidden = true;
      if (!streaming) startStreaming();
      break;
    case 'reconnecting':
      if (streaming) toast(t('reconnecting'));
      break;
    case 'failed':
      endStreaming();
      $('fail-msg').textContent = failMessage(e);
      $('fail-retry').hidden = !e.retry;
      show('failed');
      break;
    case 'ended':
      endStreaming();
      session = null;
      if (screen !== 'home') show('home');
      break;
  }
}

// ------------------------------------------------------------------ quick panel

function openPanel() {
  $('panel').hidden = false;
  renderPanel();
  qa('#p-profile .opt').forEach(function (b) { b.classList.toggle('selected', +b.getAttribute('data-v') === settings.profile); });
  focusFirst();
  setFocus($('p-close'));
  armPanelTimer();
}

function armPanelTimer() {
  if (panelTimer) clearTimeout(panelTimer);
  panelTimer = setTimeout(closePanel, 5000);
}

function closePanel() {
  if (panelTimer) clearTimeout(panelTimer);
  panelTimer = null;
  $('panel').hidden = true;
  if (streaming) setFocus(null);
}

function renderPanel() {
  $('panel-host').textContent = session ? session.hostName : '';
  var q = stats ? stats.q : 2;
  $('q-bars').className = 'bars q' + q;
  $('q-text').textContent = t('q' + q);
  $('p-lat').textContent = stats && stats.lat ? '~' + stats.lat + ' ms' : '—';
  $('p-rtt').textContent = stats ? stats.rtt + ' ms' : '—';
  $('p-res').textContent = cfg ? cfg.w + '×' + cfg.h + ' · ' + (stats ? stats.fps : cfg.fps) + ' qps' : '—';
  var names = Object.keys(pads).map(function (i) { return pads[i].name; });
  $('p-pads').textContent = names.length ? names.join(', ') : t('none');
}

// ------------------------------------------------------------------ settings

function renderSettings() {
  var mark = function (id, v) { qa('#' + id + ' .opt').forEach(function (b) { b.classList.toggle('selected', b.getAttribute('data-v') === String(v)); }); };
  mark('set-res', settings.res);
  mark('set-audio', settings.audio);
  mark('set-stats', settings.stats);
  var ul = $('paired');
  ul.innerHTML = '';
  var ids = Object.keys(paired);
  if (!ids.length) { var li0 = document.createElement('li'); li0.textContent = t('none_paired'); ul.appendChild(li0); }
  ids.forEach(function (id) {
    var li = document.createElement('li');
    li.className = 'focusable';
    li.tabIndex = 0;
    var n = document.createElement('span'); n.className = 'name'; n.textContent = paired[id].name;
    var r = document.createElement('span'); r.className = 'tag'; r.textContent = t('remove');
    li.appendChild(n); li.appendChild(r);
    li.onclick = function () { delete paired[id]; save('hosts', paired); renderSettings(); focusFirst(); };
    ul.appendChild(li);
  });
  $('about').textContent = t('about_text', { v: VERSION, ll: t(core && core.ultraLow ? 'yes' : 'no'), fp: core ? core.fp.slice(0, 16) : '—' });
}

function choose(groupId, el) {
  var v = el.getAttribute('data-v');
  if (groupId === 'set-res') settings.res = v;
  if (groupId === 'set-audio') settings.audio = +v;
  if (groupId === 'set-stats') settings.stats = +v;
  if (groupId === 'p-profile') { settings.profile = +v; call('pw_set_profile', ['number'], [+v]); armPanelTimer(); }
  save('settings', settings);
  qa('#' + groupId + ' .opt').forEach(function (b) { b.classList.toggle('selected', b === el); });
}

// ------------------------------------------------------------------ input

function activate(el) {
  if (!el) return;
  if (el.classList.contains('key')) {
    entryKey(el.id === 'key-del' ? 'del' : el.textContent);
    return;
  }
  var group = el.parentNode && el.parentNode.classList.contains('choice') ? el.parentNode.id : null;
  if (group) { choose(group, el); return; }
  el.click();
}

function back() {
  if (!$('tip').hidden) { dismissTip(); return; }
  if (streaming) {
    if ($('panel').hidden) openPanel(); else closePanel();
    return;
  }
  switch (screen) {
    case 'home':
      if (autoTimer) { autoCancelled = true; stopAuto(); return; }
      try { tizen.application.getCurrentApplication().hide(); } catch (e) {}
      break;
    case 'entry': entryCancel(); break;
    case 'connecting': disconnect(); break;
    default: show('home');
  }
}

function dismissTip() {
  settings.tipDone = true;
  save('settings', settings);
  $('tip').hidden = true;
  setFocus(null);
}

document.addEventListener('keydown', function (ev) {
  var k = ev.keyCode;
  if (!$('panel').hidden) armPanelTimer();
  if (k === KEY.BACK || k === KEY.ESC) { ev.preventDefault(); back(); return; }
  if (streaming && $('panel').hidden && $('tip').hidden) {
    // During the game the remote only opens the quick panel.
    if (k === KEY.ENTER) openPanel();
    return;
  }
  if (k >= 48 && k <= 57 && screen === 'entry') { entryKey(String(k - 48)); ev.preventDefault(); return; }
  if (k === KEY.BACKSPACE && screen === 'entry') { entryKey('del'); ev.preventDefault(); return; }
  if (k === 190 && screen === 'entry') { entryKey('.'); ev.preventDefault(); return; }
  if (k === KEY.LEFT || k === KEY.RIGHT || k === KEY.UP || k === KEY.DOWN) { ev.preventDefault(); move(k); return; }
  if (k === KEY.ENTER) { ev.preventDefault(); activate(focused); }
});

function registerKeys() {
  try {
    ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'Minus', 'ColorF0Red', 'MediaPlayPause'].forEach(function (k) {
      try { tizen.tvinputdevice.registerKey(k); } catch (e) {}
    });
  } catch (e) {}
}

// ------------------------------------------------------------------ gamepads
//
// Standard mapping (W3C): buttons 0..16 -> bits; axes 0..3 sticks; buttons
// 6/7 analog triggers. Sent only on change. Outside a session the gamepad
// also navigates the UI.

var padNav = {};
var BACK_HOLD = {};

function axis(v) { return Math.max(-32767, Math.min(32767, Math.round(v * 32767))); }

function pollPads() {
  var list = navigator.getGamepads ? navigator.getGamepads() : [];
  var seen = {};
  for (var i = 0; i < list.length && i < 4; i++) {
    var g = list[i];
    if (!g || !g.connected) continue;
    seen[i] = true;
    var mask = 0;
    for (var b = 0; b < g.buttons.length && b < 32; b++) if (g.buttons[b].pressed) mask |= (1 << b);
    var lt = g.buttons[6] ? Math.round(g.buttons[6].value * 32767) : 0;
    var rt = g.buttons[7] ? Math.round(g.buttons[7].value * 32767) : 0;
    var ax = [axis(g.axes[0] || 0), axis(g.axes[1] || 0), axis(g.axes[2] || 0), axis(g.axes[3] || 0), lt, rt];
    var p = pads[i];
    if (!p) {
      p = pads[i] = { name: g.id.replace(/\s*\(.*\)\s*$/, '') || 'Gamepad', mask: -1, ax: [] };
      if (streaming) call('pw_gamepad_attach', ['number', 'number', 'string'], [i, 1, p.name]);
    }
    var changed = mask !== p.mask || ax.some(function (v, j) { return v !== p.ax[j]; });
    if (streaming && $('panel').hidden && $('tip').hidden) {
      // Select + Start held 1 s opens the quick panel (both are also sent to the game).
      if ((mask & 0x300) === 0x300) { if (!BACK_HOLD[i]) BACK_HOLD[i] = Date.now(); else if (Date.now() - BACK_HOLD[i] > 1000) { BACK_HOLD[i] = 0; openPanel(); } }
      else BACK_HOLD[i] = 0;
      var held = mask !== 0 || ax.some(function (v) { return v !== 0; });
      if (changed || (held && Date.now() - (p.sent || 0) > 100)) sendPad(i, p, mask, ax);
    } else {
      // The game must not see a button stuck while the panel has the controller.
      if (streaming && p.live) sendPad(i, p, 0, [0, 0, 0, 0, 0, 0]);
      navWithPad(i, mask, ax);
    }
    p.mask = mask;
    p.ax = ax;
  }
  Object.keys(pads).forEach(function (i) {
    if (!seen[i]) {
      if (streaming) call('pw_gamepad_attach', ['number', 'number', 'string'], [+i, 0, pads[i].name]);
      delete pads[i];
    }
  });
  requestAnimationFrame(pollPads);
}

function sendPad(i, p, mask, ax) {
  call('pw_gamepad_state', ['number', 'number', 'number', 'number', 'number', 'number', 'number', 'number'],
       [i, mask >>> 0, ax[0], ax[1], ax[2], ax[3], ax[4], ax[5]]);
  p.sent = Date.now();
  p.live = mask !== 0 || ax.some(function (v) { return v !== 0; });
}

// A = OK, B = Back, D-pad or left stick = arrows (with key repeat).
function navWithPad(i, mask, ax) {
  var st = padNav[i] || (padNav[i] = { prev: 0, dir: 0, next: 0 });
  var pressed = mask & ~st.prev;
  st.prev = mask;
  if (pressed & 1) activate(focused);
  if (pressed & 2) back();
  var dir = (mask & 0x1000) || ax[1] < -20000 ? KEY.UP : (mask & 0x2000) || ax[1] > 20000 ? KEY.DOWN :
            (mask & 0x4000) || ax[0] < -20000 ? KEY.LEFT : (mask & 0x8000) || ax[0] > 20000 ? KEY.RIGHT : 0;
  var now = Date.now();
  if (dir && (dir !== st.dir || now >= st.next)) { move(dir); st.next = now + (dir !== st.dir ? 400 : 150); }
  st.dir = dir;
}

// Re-announce controllers when a session starts streaming.
function announcePads() {
  Object.keys(pads).forEach(function (i) { call('pw_gamepad_attach', ['number', 'number', 'string'], [+i, 1, pads[i].name]); pads[i].mask = -1; });
}

// ------------------------------------------------------------------ lifecycle

function autoStart() {
  // Reopened while a computer was paired and recently used: reconnect fast.
  var h = lastHostId && paired[lastHostId];
  if (h && Date.now() - (h.last || 0) < 7 * 24 * 3600 * 1000) {
    // Discovery gets the current IP; maybeAuto connects. Fallback: stored IP after 3 s.
    setTimeout(function () {
      if (screen === 'home' && !session && !autoCancelled && !found[h.id]) connectTo(Object.assign({ paired: true }, h));
    }, 3000);
  }
}

document.addEventListener('visibilitychange', function () {
  if (document.hidden) {
    if (session) { call('pw_stop', [], []); endStreaming(); session = null; }
    call('pw_discover', ['number'], [0]);
  } else if (core) {
    autoCancelled = false;
    found = {};
    show('home');
    autoStart();
  }
});

// ------------------------------------------------------------------ wiring

function wire() {
  $('btn-ip').onclick = function () { openEntry('ip'); };
  $('btn-settings').onclick = function () { show('settings'); };
  $('entry-ok').onclick = entryOk;
  $('entry-cancel').onclick = entryCancel;
  $('conn-cancel').onclick = disconnect;
  $('fail-retry').onclick = function () { if (session) connectTo(session.target); else show('home'); };
  $('fail-back').onclick = function () { session = null; show('home'); };
  $('settings-back').onclick = function () { show('home'); };
  $('p-disconnect').onclick = disconnect;
  $('p-close').onclick = closePanel;
  $('tip-ok').onclick = dismissTip;
}

var origOnState = onState;
onState = function (e) {
  var was = streaming;
  origOnState(e);
  if (!was && streaming) announcePads();
};

translate();
wire();
registerKeys();
requestAnimationFrame(pollPads);

// WASM core: core.js reads this Module object.
var Module = {
  onEvent: onEvent,
  onCoreLoaded: function () {
    var id = load('identity', {});
    var model = 'Samsung TV', name = LANG === 'pt' ? 'TV Samsung' : 'Samsung TV';
    try { model = webapis.productinfo.getRealModel() || webapis.productinfo.getModelCode(); } catch (e) {}
    Module.ccall('pw_init', null, ['string', 'string', 'string', 'string'], [id.key || '', id.cert || '', name, model]);
  },
  print: function (s) { console.log(s); },
  printErr: function (s) { console.warn(s); },
  onAbort: function () { $('fail-msg').textContent = t('err_core'); show('failed'); }
};
(function () {
  var s = document.createElement('script');
  s.src = 'core.js';
  s.onerror = Module.onAbort;
  document.body.appendChild(s);
})();
