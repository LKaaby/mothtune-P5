// Mothtune main process: window management, the engine process bridge and
// the artwork protocol. All audio/library work happens in the Rust engine.
const { app, BrowserWindow, ipcMain, dialog, protocol, net, shell, screen, clipboard, nativeImage, session } = require('electron');
const path = require('path');
const fs = require('fs');
const os = require('os');
const { spawn, execFile } = require('child_process');
const { pathToFileURL } = require('url');
const readline = require('readline');
const { startMpris } = require('./mpris.cjs');

app.setPath('userData', path.join(app.getPath('appData'), 'Mothtune'));
const isDev = !!process.env.MOTHTUNE_DEV;
const ROOT = path.join(__dirname, '..');

// ------------------------------------------------------------------ windows
// Window appearance prefs are mirrored to a tiny JSON file so the main process
// can decide before startup whether the window needs the X11 (XWayland) ozone
// backend for compositor blur behind (KWin only accepts the blur region on
// X11/XWayland windows). The authoritative settings live in the engine's UI
// settings; the renderer syncs this mirror on boot and on every change.
const defaultAppearance = { transparent: false, opacity: 0.4, blur: false, blurStrength: 24 };
const clamp = (v, lo, hi) => Math.max(lo, Math.min(hi, v));
const appearancePath = () => path.join(app.getPath('userData'), 'appearance.json');
function readAppearance() {
  try {
    const raw = JSON.parse(fs.readFileSync(appearancePath(), 'utf8'));
    return {
      transparent: !!raw.transparent,
      opacity: clamp(Number(raw.opacity ?? defaultAppearance.opacity), 0, 1),
      blur: !!raw.blur,
      blurStrength: clamp(Number(raw.blurStrength ?? defaultAppearance.blurStrength), 0, 80),
    };
  } catch {
    return { ...defaultAppearance };
  }
}
const isWaylandSession = () =>
  process.platform === 'linux' && (process.env.XDG_SESSION_TYPE === 'wayland' || !!process.env.WAYLAND_DISPLAY);
let appearance = readAppearance();
// Chromium/Electron pick their Ozone backend before the main script runs, so
// `app.commandLine.appendSwitch` at startup is too late (it leaves the browser
// on Wayland and the renderer/GPU on X11). Launch with `--ozone-platform=x11`
// instead, which KWin accepts for `_KDE_NET_WM_BLUR_BEHIND_REGION`.
const x11Cli = () => app.commandLine.getSwitchValue('ozone-platform') === 'x11';
const wantsBlur = () => !!(appearance.transparent && appearance.blur);
if (process.platform === 'linux' && isWaylandSession() && wantsBlur() && process.env.DISPLAY && !x11Cli()) {
  relaunch(true);
  app.exit(0);
}
/** Starts the app again once this process has ended. */
function relaunch(wantX11) {
  const args = relaunchArgs(wantX11);
  const { APPIMAGE, PORTABLE_EXECUTABLE_FILE } = process.env;
  if (APPIMAGE) {
    // Electron's own helper lives inside the AppImage, which is unmounted on exit
    const wait = 'while kill -0 "$0" 2>/dev/null; do sleep 0.2; done; exec "$@"';
    spawn('/bin/sh', ['-c', wait, String(process.pid), APPIMAGE, ...args], { detached: true, stdio: 'ignore', cwd: os.homedir() }).unref();
  } else {
    app.relaunch({ args, ...(PORTABLE_EXECUTABLE_FILE ? { execPath: PORTABLE_EXECUTABLE_FILE } : {}) });
  }
}
function relaunchArgs(wantX11) {
  const args = process.argv.slice(1).filter((a) => !a.startsWith('--ozone-platform='));
  if (wantX11) args.push('--ozone-platform=x11');
  return args;
}
const linuxBackend = () => {
  if (process.platform !== 'linux') return 'other';
  if (x11Cli() || !isWaylandSession()) return 'x11';
  return 'wayland';
};

// DWM system backdrops (acrylic) need Windows 11 22H2 (build 22621) or later.
const winBuild = () => {
  if (process.platform !== 'win32') return 0;
  const m = /^\d+\.\d+\.(\d+)/.exec(os.release());
  return m ? Number(m[1]) : 0;
};
const acrylicSupported = () => winBuild() >= 22621;

protocol.registerSchemesAsPrivileged([
  { scheme: 'nart', privileges: { standard: true, secure: true, supportFetchAPI: true, corsEnabled: true, stream: true } },
]);

// ------------------------------------------------------------------ engine
let engine = null;
let nextId = 1;
const pending = new Map();
let restarts = 0;
const engineListeners = new Set();

/** Main-process listeners for engine events (OS media integration, etc.). */
function onEngineEvent(fn) {
  engineListeners.add(fn);
  return () => engineListeners.delete(fn);
}

function enginePath() {
  const exe = process.platform === 'win32' ? 'mothtune-engine.exe' : 'mothtune-engine';
  const candidates = [
    path.join(process.resourcesPath || '', 'engine', exe),
    path.join(ROOT, 'engine', 'target', 'release', exe),
    path.join(ROOT, 'engine', 'target', 'debug', exe),
  ];
  return candidates.find((p) => fs.existsSync(p));
}

function startEngine() {
  const exe = enginePath();
  if (!exe) {
    broadcast('engine-event', { event: 'fatal', data: { message: 'Audio engine not found. Build it with "npm run engine".' } });
    return;
  }
  engine = spawn(exe, [], { stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true });
  const rl = readline.createInterface({ input: engine.stdout, crlfDelay: Infinity });
  rl.on('line', (line) => {
    let msg;
    try {
      msg = JSON.parse(line);
    } catch {
      return;
    }
    if (msg.id !== undefined && msg.id !== null && pending.has(msg.id)) {
      const p = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.error !== undefined) p.reject(new Error(msg.error));
      else p.resolve(msg.result);
    } else if (msg.event) {
      for (const fn of engineListeners) {
        try {
          fn(msg.event, msg.data);
        } catch (err) {
          console.error('[engine-event listener]', err);
        }
      }
      broadcast('engine-event', msg);
    }
  });
  engine.stderr.on('data', (d) => process.stderr.write('[engine] ' + d));
  engine.on('exit', (code) => {
    for (const p of pending.values()) p.reject(new Error('engine stopped'));
    pending.clear();
    engine = null;
    if (quitting) return;
    broadcast('engine-event', { event: 'engine.restarting', data: { code } });
    // restart automatically; the database keeps all state
    if (restarts++ < 5) setTimeout(startEngine, 800);
  });
}

function call(method, params) {
  return new Promise((resolve, reject) => {
    if (!engine) return reject(new Error('engine not running'));
    const id = nextId++;
    pending.set(id, { resolve, reject });
    engine.stdin.write(JSON.stringify({ id, method, params: params ?? {} }) + '\n');
  });
}

function broadcast(channel, payload) {
  for (const w of BrowserWindow.getAllWindows()) {
    if (!w.isDestroyed()) w.webContents.send(channel, payload);
  }
}

// ------------------------------------------------------------------ browser caches
// Chromium keeps throwaway caches in the Electron userData folder. On Windows
// that folder is also the engine data folder, and Chromium's "Cache" directory
// contains the engine's "art" subfolder (case-insensitive file system), so the
// "art" entry is never measured or deleted here.
const BROWSER_CACHE_DIRS = [
  'Cache',
  'Code Cache',
  'GPUCache',
  'GPUPersistentCache',
  'GrShaderCache',
  'ShaderCache',
  'DawnCache',
  'DawnGraphiteCache',
  'DawnWebGPUCache',
];
const cacheRoot = () => app.getPath('userData');
const pendingSweepMarker = () => path.join(cacheRoot(), '.clear-browser-caches');
const isSharedArtDir = (cacheName, entryName) => cacheName === 'Cache' && entryName.toLowerCase() === 'art';

function walkSize(target) {
  let st;
  try {
    st = fs.statSync(target);
  } catch {
    return { bytes: 0, files: 0 };
  }
  if (!st.isDirectory()) return { bytes: st.size, files: 1 };
  let entries = [];
  try {
    entries = fs.readdirSync(target, { withFileTypes: true });
  } catch {
    return { bytes: 0, files: 0 };
  }
  let bytes = 0;
  let files = 0;
  for (const e of entries) {
    if (e.isSymbolicLink()) continue;
    const s = walkSize(path.join(target, e.name));
    bytes += s.bytes;
    files += s.files;
  }
  return { bytes, files };
}

function browserCacheInfo() {
  const root = cacheRoot();
  const dirs = [];
  let bytes = 0;
  let files = 0;
  for (const name of BROWSER_CACHE_DIRS) {
    const dir = path.join(root, name);
    let entries = [];
    try {
      entries = fs.readdirSync(dir, { withFileTypes: true });
    } catch {
      continue;
    }
    let db = 0;
    let df = 0;
    for (const e of entries) {
      if (e.isSymbolicLink() || isSharedArtDir(name, e.name)) continue;
      const s = walkSize(path.join(dir, e.name));
      db += s.bytes;
      df += s.files;
    }
    if (!df) continue;
    dirs.push({ name, bytes: db, files: df });
    bytes += db;
    files += df;
  }
  return { root, bytes, files, dirs };
}

function removeTree(target) {
  let st;
  try {
    st = fs.lstatSync(target);
  } catch {
    return;
  }
  if (st.isDirectory() && !st.isSymbolicLink()) {
    let entries = [];
    try {
      entries = fs.readdirSync(target);
    } catch {}
    for (const n of entries) removeTree(path.join(target, n));
    try {
      fs.rmdirSync(target);
    } catch {}
  } else {
    try {
      fs.unlinkSync(target);
    } catch {}
  }
}

function clearBrowserCacheFiles() {
  const root = cacheRoot();
  for (const name of BROWSER_CACHE_DIRS) {
    const dir = path.join(root, name);
    let entries = [];
    try {
      entries = fs.readdirSync(dir);
    } catch {
      continue;
    }
    for (const n of entries) {
      if (isSharedArtDir(name, n)) continue;
      removeTree(path.join(dir, n));
    }
  }
}

async function clearSessionCaches() {
  try {
    await session.defaultSession.clearCache();
  } catch {}
  try {
    if (typeof session.defaultSession.clearCodeCaches === 'function') await session.defaultSession.clearCodeCaches({ urls: [] });
  } catch {}
}

async function clearBrowserCaches() {
  const before = browserCacheInfo().bytes;
  await clearSessionCaches();
  clearBrowserCacheFiles();
  const afterInfo = browserCacheInfo();
  const after = afterInfo.bytes;
  const marker = pendingSweepMarker();
  try {
    if (after > 0) fs.writeFileSync(marker, '');
    else if (fs.existsSync(marker)) fs.unlinkSync(marker);
  } catch {}
  return { before, after, freed: Math.max(0, before - after), remaining: after, files: afterInfo.files, pendingRestart: after > 0 };
}

/** Retries a browser-cache clear that could not remove files in use last time. */
async function sweepPendingBrowserCaches() {
  const marker = pendingSweepMarker();
  if (!fs.existsSync(marker)) return;
  await clearSessionCaches();
  clearBrowserCacheFiles();
  // Chromium starts refilling its caches as soon as it boots, so an empty
  // folder is not a reliable success test. The old leftovers are unlocked at
  // this point; drop the marker so the sweep only runs once per request.
  try {
    fs.unlinkSync(marker);
  } catch {}
}

// ------------------------------------------------------------------ windows
let mainWin = null;
let quitting = false;
let mpris = null;
const statePath = () => path.join(app.getPath('userData'), 'window.json');

function loadBounds() {
  try {
    const b = JSON.parse(fs.readFileSync(statePath(), 'utf8'));
    const visible = screen.getAllDisplays().some((d) => {
      const a = d.workArea;
      return b.x < a.x + a.width && b.x + b.width > a.x && b.y < a.y + a.height && b.y + b.height > a.y;
    });
    return visible ? b : { width: b.width, height: b.height, maximized: b.maximized };
  } catch {
    return { width: 1440, height: 900 };
  }
}

// ------------------------------------------------------------------ window appearance
const blurTimers = new WeakMap();

function xidOf(win) {
  try {
    const h = win.getNativeWindowHandle();
    return h && h.length >= 4 ? h.readUInt32LE(0) : null;
  } catch {
    return null;
  }
}

function runXprop(args) {
  return new Promise((resolve) => {
    execFile('xprop', args, (err) => resolve(!err));
  });
}

function applyX11Blur(win, on) {
  const xid = xidOf(win);
  if (!xid) return Promise.resolve(false);
  const id = '0x' + xid.toString(16);
  if (!on) return runXprop(['-id', id, '-remove', '_KDE_NET_WM_BLUR_BEHIND_REGION']);
  let w;
  let h;
  try {
    const b = win.getBounds();
    const d = screen.getDisplayMatching(b);
    const s = d.scaleFactor || 1;
    // A region larger than the window is clipped to its surface, so scaling up
    // covers the window at any display scale.
    w = Math.max(1, Math.ceil(b.width * s));
    h = Math.max(1, Math.ceil(b.height * s));
  } catch {
    return Promise.resolve(false);
  }
  return runXprop(['-id', id, '-f', '_KDE_NET_WM_BLUR_BEHIND_REGION', '32c', '-set', '_KDE_NET_WM_BLUR_BEHIND_REGION', `0, 0, ${w}, ${h}`]);
}

function applyWindowAppearance(win) {
  if (!win || win.isDestroyed()) return;
  const on = !!(appearance.transparent && appearance.blur);
  if (process.platform === 'linux') {
    if (linuxBackend() !== 'x11') return;
    const prev = blurTimers.get(win);
    if (prev) clearTimeout(prev);
    blurTimers.set(
      win,
      setTimeout(() => {
        if (!win.isDestroyed()) applyX11Blur(win, on).catch(() => {});
      }, 40),
    );
  } else if (process.platform === 'win32') {
    try {
      win.setBackgroundMaterial && win.setBackgroundMaterial(on && acrylicSupported() ? 'acrylic' : 'none');
    } catch {}
  } else if (process.platform === 'darwin') {
    try {
      win.setVibrancy && win.setVibrancy(on ? 'under-window' : null);
    } catch {}
  }
}

function attachAppearance(win) {
  const update = () => applyWindowAppearance(win);
  for (const ev of ['resize', 'show', 'maximize', 'unmaximize', 'enter-full-screen', 'leave-full-screen']) win.on(ev, update);
  win.once('ready-to-show', update);
  update();
}

function appearanceEnv(wantBlur) {
  const platform = process.platform;
  if (platform === 'win32') {
    const wants = !!(wantBlur && appearance.transparent);
    const supported = acrylicSupported();
    return {
      platform,
      backend: 'win32',
      blur: wants && supported,
      restartNeeded: false,
      blurUnavailable: wants && !supported,
      canRestart: false,
    };
  }
  if (platform !== 'linux') {
    return {
      platform,
      backend: platform === 'darwin' ? 'darwin' : 'other',
      blur: !!(wantBlur && appearance.transparent),
      restartNeeded: false,
      blurUnavailable: false,
      canRestart: false,
    };
  }
  const backend = linuxBackend();
  if (backend === 'x11') {
    return { platform, backend, blur: !!(wantBlur && appearance.transparent), restartNeeded: false, blurUnavailable: false, canRestart: false };
  }
  const wants = !!(wantBlur && appearance.transparent);
  const canX = !!process.env.DISPLAY;
  return {
    platform,
    backend,
    blur: false,
    restartNeeded: wants && canX,
    blurUnavailable: wants && !canX,
    canRestart: canX,
  };
}

function loadUrl(win, hash = '') {
  if (isDev) win.loadURL('http://localhost:5199/' + (hash ? '#' + hash : ''));
  else win.loadFile(path.join(ROOT, 'dist', 'index.html'), { hash });
}

function windowOptions(extra) {
  const icon = path.join(ROOT, 'build', 'icon.png');
  return {
    frame: false,
    transparent: true,
    backgroundColor: '#00000000',
    show: false,
    minWidth: 900,
    minHeight: 600,
    icon: fs.existsSync(icon) ? icon : undefined,
    webPreferences: {
      preload: path.join(__dirname, 'preload.cjs'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
      backgroundThrottling: false,
    },
    ...extra,
  };
}

function createMain() {
  const b = loadBounds();
  mainWin = new BrowserWindow(windowOptions({ width: b.width, height: b.height, x: b.x, y: b.y, title: 'Mothtune' }));
  attachAppearance(mainWin);
  if (b.maximized) mainWin.maximize();
  mainWin.once('ready-to-show', () => mainWin.show());
  const save = () => {
    if (!mainWin || mainWin.isDestroyed()) return;
    const nb = mainWin.getNormalBounds();
    fs.writeFileSync(statePath(), JSON.stringify({ ...nb, maximized: mainWin.isMaximized() }));
  };
  mainWin.on('close', save);
  for (const ev of ['maximize', 'unmaximize', 'enter-full-screen', 'leave-full-screen']) {
    mainWin.on(ev, () => mainWin.webContents.send('window-state', { maximized: mainWin.isMaximized(), fullscreen: mainWin.isFullScreen() }));
  }
  mainWin.on('closed', () => {
    mainWin = null;
    // closing the main window quits the app (editor windows included)
    for (const w of BrowserWindow.getAllWindows()) w.close();
  });
  mainWin.webContents.setWindowOpenHandler(({ url }) => {
    if (/^https?:/.test(url)) shell.openExternal(url);
    return { action: 'deny' };
  });
  loadUrl(mainWin);
}

let editorWin = null;
function openEditor(ids, tab) {
  const hash = `/editor?ids=${ids.join(',')}${tab ? '&tab=' + tab : ''}`;
  if (editorWin && !editorWin.isDestroyed()) {
    editorWin.webContents.send('editor-load', { ids, tab });
    editorWin.focus();
    return;
  }
  editorWin = new BrowserWindow(windowOptions({ width: 1100, height: 780, minWidth: 760, minHeight: 520, title: 'Edit metadata' }));
  attachAppearance(editorWin);
  editorWin.once('ready-to-show', () => editorWin.show());
  editorWin.on('closed', () => (editorWin = null));
  loadUrl(editorWin, hash);
}

let lyricsWin = null;
let lyricsIds = [];
function openLyrics(ids) {
  lyricsIds = ids;
  if (lyricsWin && !lyricsWin.isDestroyed()) {
    lyricsWin.webContents.send('lyrics-load', { ids });
    if (lyricsWin.isMinimized()) lyricsWin.restore();
    lyricsWin.focus();
    return;
  }
  lyricsWin = new BrowserWindow(windowOptions({ width: 1180, height: 800, minWidth: 820, minHeight: 540, title: 'Find lyrics online' }));
  attachAppearance(lyricsWin);
  lyricsWin.once('ready-to-show', () => lyricsWin.show());
  lyricsWin.on('closed', () => (lyricsWin = null));
  // the window asks for its track list ('lyrics-ids'): a large folder would make a very long URL
  loadUrl(lyricsWin, '/lyrics');
}

// ------------------------------------------------------------------ IPC
ipcMain.handle('engine', (_e, method, params) => call(method, params));
ipcMain.handle('win', (e, action, arg) => {
  const w = BrowserWindow.fromWebContents(e.sender);
  if (!w) return;
  if (action === 'minimize') w.minimize();
  else if (action === 'maximize') (w.isMaximized() ? w.unmaximize() : w.maximize());
  else if (action === 'close') w.close();
  else if (action === 'fullscreen') w.setFullScreen(!w.isFullScreen());
  else if (action === 'edit') {
    const c = w.webContents;
    if (arg === 'undo') c.undo();
    else if (arg === 'redo') c.redo();
    else if (arg === 'cut') c.cut();
    else if (arg === 'copy') c.copy();
    else if (arg === 'paste') c.paste();
    else if (arg === 'selectAll') c.selectAll();
  }
  else if (action === 'state') return { maximized: w.isMaximized(), fullscreen: w.isFullScreen(), visible: w.isVisible(), bounds: w.getBounds(), platform: process.platform };
  else if (action === 'appearance') {
    const a = arg || {};
    appearance = {
      transparent: !!a.transparent,
      opacity: clamp(Number(a.opacity ?? defaultAppearance.opacity), 0, 1),
      blur: !!a.blur,
      blurStrength: clamp(Number(a.blurStrength ?? defaultAppearance.blurStrength), 0, 80),
    };
    try {
      fs.writeFileSync(appearancePath(), JSON.stringify(appearance));
    } catch {}
    for (const win of BrowserWindow.getAllWindows()) applyWindowAppearance(win);
    return appearanceEnv(appearance.blur);
  } else if (action === 'restart') {
    const wantX11 = process.platform === 'linux' && isWaylandSession() && wantsBlur() && !!process.env.DISPLAY;
    // Give the renderer's debounced ui.set a moment to reach the engine so the
    // new transparency/blur settings survive the restart.
    setTimeout(() => {
      relaunch(wantX11);
      app.quit();
    }, 700);
  }
});
ipcMain.handle('dialog', async (e, kind, opts = {}) => {
  const w = BrowserWindow.fromWebContents(e.sender);
  if (kind === 'folder') {
    const r = await dialog.showOpenDialog(w, { properties: ['openDirectory', 'multiSelections'], title: opts.title });
    return r.canceled ? [] : r.filePaths;
  }
  if (kind === 'open') {
    const r = await dialog.showOpenDialog(w, { properties: ['openFile', ...(opts.multi ? ['multiSelections'] : [])], filters: opts.filters, title: opts.title });
    return r.canceled ? [] : r.filePaths;
  }
  if (kind === 'save') {
    const r = await dialog.showSaveDialog(w, { defaultPath: opts.defaultPath, filters: opts.filters, title: opts.title });
    return r.canceled ? null : r.filePath;
  }
  if (kind === 'confirm') {
    const r = await dialog.showMessageBox(w, {
      type: opts.type || 'question',
      buttons: opts.buttons || ['Cancel', 'OK'],
      defaultId: opts.defaultId ?? 1,
      cancelId: 0,
      title: opts.title || 'Mothtune',
      message: opts.message || '',
      detail: opts.detail,
    });
    return r.response;
  }
});
ipcMain.handle('save-file', async (e, opts = {}) => {
  const w = BrowserWindow.fromWebContents(e.sender);
  const r = await dialog.showSaveDialog(w, { defaultPath: opts.defaultPath, filters: opts.filters, title: opts.title });
  if (r.canceled || !r.filePath) return null;
  let data;
  if (typeof opts.data_b64 === 'string') data = Buffer.from(opts.data_b64, 'base64');
  else data = Buffer.from(typeof opts.data === 'string' ? opts.data : '', 'utf8');
  await fs.promises.writeFile(r.filePath, data);
  return r.filePath;
});
ipcMain.handle('browser-cache-info', () => browserCacheInfo());
ipcMain.handle('clear-browser-caches', () => clearBrowserCaches());
ipcMain.handle('open-path', (_e, p) => {
  if (typeof p !== 'string' || !p) return '';
  return shell.openPath(p);
});
ipcMain.handle('open-editor', (_e, ids, tab) => openEditor(ids, tab));
ipcMain.handle('open-lyrics', (_e, ids) => openLyrics(ids));
ipcMain.handle('lyrics-ids', () => lyricsIds);
ipcMain.handle('reveal', (_e, p) => {
  if (typeof p !== 'string' || !p) return;
  let target = p;
  if (process.platform === 'win32') {
    // `\\?\` verbatim paths (older databases) and forward slashes make
    // Explorer's "select in folder" silently fail.
    target = target.replace(/^\\\\\?\\UNC\\/i, '\\\\').replace(/^\\\\\?\\/, '');
    target = path.normalize(target);
  }
  shell.showItemInFolder(target);
});
ipcMain.handle('read-image', async (_e, p) => {
  const data = await fs.promises.readFile(p);
  return data.toString('base64');
});
// Cover thumbnail for the OS media session (Windows/macOS) as a data: URL.
// The renderer cannot fetch the nart:// scheme (blocked by CSP/CORS), and the
// OS media stack only accepts image URLs it can decode, so the main process
// hands over the cached JPEG directly.
ipcMain.handle('art-data-url', async (_e, fileId) => {
  const id = Number(fileId);
  if (!Number.isInteger(id) || id <= 0) return '';
  try {
    const r = await call('art.get', { file_id: id, kind: 'thumb' });
    if (!r || !r.path) return '';
    const data = await fs.promises.readFile(r.path);
    if (!data.length) return '';
    return 'data:image/jpeg;base64,' + data.toString('base64');
  } catch {
    return '';
  }
});
// Image on the clipboard: a copied picture, or a copied image file
// (Explorer / Nautilus / Dolphin / a path or file:// URL as text).
//
// Electron 45 replaced the synchronous clipboard calls (readImage, readBuffer,
// read(format)) with the asynchronous W3C-style clipboard.read(), which
// returns ClipboardItems. Raw OS formats show up in item.types as
// 'electron application/osclipboard;format="<name>"'. The old calls no longer
// exist, which is why "Use copied image as cover" silently did nothing.
const IMAGE_EXT = /\.(jpe?g|png|webp|gif|bmp)$/i;
const IMAGE_MIME = /^image\/(png|jpeg|jpg|webp|gif|bmp)$/i;
const RAW = /^electron application\/osclipboard;format="(.*)"$/;

/** File paths in a piece of clipboard text (one per line, plain or file:// URL). */
function pathsFromText(t) {
  const out = [];
  for (let line of String(t || '').split(/\r?\n|\0/)) {
    line = line.trim().replace(/^"(.*)"$/, '$1');
    if (!line || line === 'copy' || line === 'cut' || line.startsWith('#')) continue;
    if (line.startsWith('file://')) {
      try {
        line = require('url').fileURLToPath(line);
      } catch {
        continue;
      }
    }
    out.push(line);
  }
  return out;
}

/** Windows CF_HDROP: a DROPFILES header, then a double-0-terminated file list. */
function pathsFromHdrop(buf) {
  if (buf.length < 20) return [];
  const offset = buf.readUInt32LE(0);
  const wide = buf.readUInt32LE(16) !== 0;
  const body = buf.subarray(offset);
  return (wide ? body.toString('utf16le') : body.toString('latin1')).split('\0').filter(Boolean);
}

async function clipboardItems() {
  try {
    return await clipboard.read();
  } catch {
    return [];
  }
}

async function readClipboardImage() {
  // older Electron (synchronous API)
  if (typeof clipboard.readImage === 'function') {
    const img = clipboard.readImage();
    if (img && !img.isEmpty()) {
      const { width, height } = img.getSize();
      return { data_b64: img.toPNG().toString('base64'), mime: 'image/png', width, height, source: 'image' };
    }
  }
  const items = await clipboardItems();
  // 1. a copied picture
  for (const it of items) {
    const type = it.types.find((t) => IMAGE_MIME.test(t));
    if (!type) continue;
    try {
      const data = Buffer.from(await (await it.getType(type)).arrayBuffer());
      const ni = nativeImage.createFromBuffer(data);
      if (ni.isEmpty()) continue;
      const { width, height } = ni.getSize();
      // always hand PNG/JPEG to the engine; other formats go through nativeImage
      const keep = /png|jpe?g/i.test(type);
      return { data_b64: (keep ? data : ni.toPNG()).toString('base64'), mime: keep ? type : 'image/png', width, height, source: 'image' };
    } catch {}
  }
  // 2. a copied image file
  const paths = [];
  for (const it of items) {
    for (const t of it.types) {
      const raw = RAW.exec(t)?.[1] || '';
      const textual = t === 'text/uri-list' || t === 'text/plain' || /uri-list|copied-files|FileName/i.test(raw);
      if (!textual && !/HDROP/i.test(raw)) continue;
      try {
        const blob = await it.getType(t);
        const buf = Buffer.from(await blob.arrayBuffer());
        if (/HDROP/i.test(raw)) paths.push(...pathsFromHdrop(buf));
        else paths.push(...pathsFromText(/FileNameW/i.test(raw) ? buf.toString('utf16le') : buf.toString('utf8')));
      } catch {}
    }
  }
  if (!items.length && typeof clipboard.readText === 'function') {
    try {
      paths.push(...pathsFromText(await clipboard.readText()));
    } catch {}
  }
  for (const p of paths) {
    if (!IMAGE_EXT.test(p)) continue;
    try {
      const data = await fs.promises.readFile(p);
      const ni = nativeImage.createFromBuffer(data);
      const { width, height } = ni.isEmpty() ? { width: 0, height: 0 } : ni.getSize();
      const ext = p.split('.').pop().toLowerCase();
      return { data_b64: data.toString('base64'), mime: 'image/' + (ext === 'jpg' ? 'jpeg' : ext), width, height, source: 'file', path: p };
    } catch {}
  }
  return null;
}
ipcMain.handle('clipboard-image', () => readClipboardImage());
ipcMain.handle('zoom', (e, factor) => {
  const f = Math.max(0.6, Math.min(2, Number(factor) || 1));
  e.sender.setZoomFactor(f);
});
// cross-window UI messages (e.g. editor -> main)
ipcMain.on('broadcast', (_e, channel, payload) => broadcast('ui-' + channel, payload));

// ------------------------------------------------------------------ app
const gotLock = app.requestSingleInstanceLock();
if (!gotLock) {
  app.quit();
} else {
  app.on('second-instance', () => {
    if (mainWin) {
      if (mainWin.isMinimized()) mainWin.restore();
      mainWin.focus();
    }
  });
  app.whenReady().then(async () => {
    await sweepPendingBrowserCaches();
    // nart://art/<fileId>/<thumb|full|bg>, nart://pl/<playlistId>/<version>
    protocol.handle('nart', async (req) => {
      const u = new URL(req.url);
      const [, id, kind] = u.pathname.split('/');
      if (u.host === 'pl') {
        try {
          const p = await call('playlists.coverPath', { id: Number(id) });
          if (!p) return new Response(null, { status: 404 });
          return net.fetch(pathToFileURL(p).toString());
        } catch {
          return new Response(null, { status: 404 });
        }
      }
      try {
        const r = await call('art.get', { file_id: Number(id), kind: kind || 'thumb' });
        if (!r) return new Response(null, { status: 404 });
        return net.fetch(pathToFileURL(r.path).toString());
      } catch {
        return new Response(null, { status: 404 });
      }
    });
    startEngine();
    createMain();
    if (process.platform === 'linux') {
      mpris = startMpris({
        call,
        onEngineEvent,
        raiseWindow: () => {
          if (!mainWin || mainWin.isDestroyed()) return;
          if (mainWin.isMinimized()) mainWin.restore();
          mainWin.show();
          mainWin.focus();
        },
        quit: () => app.quit(),
      });
    }
  });
  app.on('before-quit', () => {
    quitting = true;
    if (mpris) mpris.stop();
    if (engine) engine.stdin.end();
  });
  app.on('window-all-closed', () => app.quit());
}
