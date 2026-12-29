// Exposes a minimal, explicit API to the UI (no Node access in the renderer).
const { contextBridge, ipcRenderer } = require('electron');

contextBridge.exposeInMainWorld('mothtune', {
  call: (method, params) => ipcRenderer.invoke('engine', method, params),
  onEvent: (cb) => {
    const h = (_e, msg) => cb(msg);
    ipcRenderer.on('engine-event', h);
    return () => ipcRenderer.removeListener('engine-event', h);
  },
  win: (action, arg) => ipcRenderer.invoke('win', action, arg),
  onWindowState: (cb) => {
    const h = (_e, s) => cb(s);
    ipcRenderer.on('window-state', h);
    return () => ipcRenderer.removeListener('window-state', h);
  },
  dialog: (kind, opts) => ipcRenderer.invoke('dialog', kind, opts),
  saveFile: (opts) => ipcRenderer.invoke('save-file', opts),
  browserCacheInfo: () => ipcRenderer.invoke('browser-cache-info'),
  clearBrowserCaches: () => ipcRenderer.invoke('clear-browser-caches'),
  openPath: (p) => ipcRenderer.invoke('open-path', p),
  openEditor: (ids, tab) => ipcRenderer.invoke('open-editor', ids, tab),
  onEditorLoad: (cb) => {
    const h = (_e, d) => cb(d);
    ipcRenderer.on('editor-load', h);
    return () => ipcRenderer.removeListener('editor-load', h);
  },
  openLyrics: (ids) => ipcRenderer.invoke('open-lyrics', ids),
  lyricsIds: () => ipcRenderer.invoke('lyrics-ids'),
  onLyricsLoad: (cb) => {
    const h = (_e, d) => cb(d);
    ipcRenderer.on('lyrics-load', h);
    return () => ipcRenderer.removeListener('lyrics-load', h);
  },
  reveal: (p) => ipcRenderer.invoke('reveal', p),
  readImage: (p) => ipcRenderer.invoke('read-image', p),
  artDataUrl: (fileId) => ipcRenderer.invoke('art-data-url', fileId),
  clipboardImage: () => ipcRenderer.invoke('clipboard-image'),
  zoom: (factor) => ipcRenderer.invoke('zoom', factor),
  broadcast: (channel, payload) => ipcRenderer.send('broadcast', channel, payload),
  onBroadcast: (channel, cb) => {
    const h = (_e, d) => cb(d);
    ipcRenderer.on('ui-' + channel, h);
    return () => ipcRenderer.removeListener('ui-' + channel, h);
  },
  platform: process.platform,
});
