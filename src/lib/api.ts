// Thin typed bridge to the engine (through the Electron preload).
export interface Bridge {
  call: (method: string, params?: unknown) => Promise<any>;
  onEvent: (cb: (msg: { event: string; data: any }) => void) => () => void;
  win: (action: string, arg?: unknown) => Promise<any>;
  onWindowState: (cb: (s: { maximized: boolean; fullscreen: boolean }) => void) => () => void;
  dialog: (kind: 'folder' | 'open' | 'save' | 'confirm', opts?: any) => Promise<any>;
  /** Shows a save dialog and writes the given image/text data to the chosen file. Returns the path, or null if cancelled. */
  saveFile: (opts: { title?: string; defaultPath?: string; filters?: { name: string; extensions: string[] }[]; data_b64?: string; data?: string }) => Promise<string | null>;
  /** Sizes of Chromium's throwaway caches in the Electron profile folder. */
  browserCacheInfo: () => Promise<BrowserCacheInfo>;
  /** Clears HTTP, code and GPU/shader caches; returns how much was freed. */
  clearBrowserCaches: () => Promise<{ before: number; after: number; freed: number; remaining: number; files: number; pendingRestart: boolean }>;
  /** Opens a file or folder with the system's default application. */
  openPath: (p: string) => Promise<string>;
  openEditor: (ids: number[], tab?: string) => Promise<void>;
  onEditorLoad: (cb: (d: { ids: number[]; tab?: string }) => void) => () => void;
  /** Opens (or refills) the "Find lyrics online" review window. */
  openLyrics: (ids: number[]) => Promise<void>;
  lyricsIds: () => Promise<number[]>;
  onLyricsLoad: (cb: (d: { ids: number[] }) => void) => () => void;
  reveal: (p: string) => Promise<void>;
  readImage: (p: string) => Promise<string>;
  /** Cached cover thumbnail of a track as a data: URL, or '' when it has no artwork. */
  artDataUrl: (fileId: number) => Promise<string>;
  /** Image on the clipboard (copied picture or copied image file), or null. */
  clipboardImage: () => Promise<ClipboardImage | null>;
  zoom: (factor: number) => Promise<void>;
  broadcast: (channel: string, payload: unknown) => void;
  onBroadcast: (channel: string, cb: (d: any) => void) => () => void;
  platform: string;
}

export interface BrowserCacheInfo {
  root: string;
  bytes: number;
  files: number;
  dirs: { name: string; bytes: number; files: number }[];
}

export interface ClipboardImage {
  data_b64: string;
  mime: string;
  width: number;
  height: number;
  source: 'image' | 'file';
  path?: string;
}

declare global {
  interface Window {
    mothtune: Bridge;
  }
}

export const bridge: Bridge = window.mothtune;

export function call<T = any>(method: string, params?: unknown): Promise<T> {
  return bridge.call(method, params);
}

type Handler = (data: any) => void;
const handlers = new Map<string, Set<Handler>>();
bridge?.onEvent((msg) => {
  handlers.get(msg.event)?.forEach((h) => h(msg.data));
  handlers.get('*')?.forEach((h) => h(msg));
});

export function on(event: string, h: Handler): () => void {
  if (!handlers.has(event)) handlers.set(event, new Set());
  handlers.get(event)!.add(h);
  return () => handlers.get(event)!.delete(h);
}

export const artUrl = (fileId: number | null | undefined, kind: 'thumb' | 'full' | 'bg' = 'thumb', bust = 0) =>
  fileId ? `nart://art/${fileId}/${kind}${bust ? '?v=' + bust : ''}` : '';

/** A playlist's own cover image (`cover` is its stored file name, used to bust the cache). */
export const playlistCoverUrl = (p: { id: number; cover?: string | null }) => (p.cover ? `nart://pl/${p.id}/${encodeURIComponent(p.cover)}` : '');
