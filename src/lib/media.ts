// OS media integration (media keys, MPRIS on Linux, media overlay on Windows,
// Now Playing on macOS).
//
// On Linux the main process publishes a native MPRIS service (electron/mpris.cjs)
// that talks to the engine directly, so this renderer-side Media Session bridge
// is only used on Windows and macOS. Chromium only publishes a media session
// while a media element is playing, so a silent looping element mirrors the
// engine's play state; all real audio still comes from the engine.
import { useEffect } from 'react';
import { bridge, call } from './api';
import { useStore } from './store';
import { displayAlbum } from './meta';
import { useTrack, displayTitle, getTrack, Track, artVersion } from './tracks';

let el: HTMLAudioElement | null = null;

function silentWav(): string {
  // 1 second of silence, 8 kHz mono 8-bit
  const n = 8000;
  const buf = new ArrayBuffer(44 + n);
  const v = new DataView(buf);
  const w = (o: number, s: string) => [...s].forEach((c, i) => v.setUint8(o + i, c.charCodeAt(0)));
  w(0, 'RIFF');
  v.setUint32(4, 36 + n, true);
  w(8, 'WAVE');
  w(12, 'fmt ');
  v.setUint32(16, 16, true);
  v.setUint16(20, 1, true);
  v.setUint16(22, 1, true);
  v.setUint32(24, 8000, true);
  v.setUint32(28, 8000, true);
  v.setUint16(32, 1, true);
  v.setUint16(34, 8, true);
  w(36, 'data');
  v.setUint32(40, n, true);
  for (let i = 0; i < n; i++) v.setUint8(44 + i, 128);
  return URL.createObjectURL(new Blob([buf], { type: 'audio/wav' }));
}

/** Current interpolated playback position in seconds. */
function currentPosition(): number {
  const p = useStore.getState().player;
  if (!p) return 0;
  let pos = p.position || 0;
  if (p.playing) pos += (Date.now() - (p.ts || Date.now())) / 1000;
  if (p.duration) pos = Math.min(p.duration, pos);
  return Math.max(0, pos);
}

function seekTo(position: number) {
  const p = useStore.getState().player;
  if (!p) return;
  let target = Math.max(0, position);
  if (p.duration) target = Math.min(p.duration, target);
  call('player.seek', { position: target });
  // Optimistic update so the UI and the system seek bar respond immediately.
  useStore.setState((s) => (s.player ? { player: { ...s.player, position: target, ts: Date.now() } } : {}));
  try {
    if (p.duration) navigator.mediaSession.setPositionState({ duration: p.duration, position: target, playbackRate: 1 });
  } catch {
    /* ignore */
  }
}

const artCache = new Map<string, string>();

async function artworkDataUrl(t: Track, lib: number): Promise<string> {
  const key = `${t.id}:${lib}:${artVersion}`;
  const cached = artCache.get(key);
  if (cached !== undefined) return cached;
  try {
    // The main process reads the engine's cached thumbnail: a fetch of the
    // nart:// scheme from the renderer is blocked by CSP/CORS, and the OS
    // media stack cannot load nart:// URLs itself.
    const url = await bridge.artDataUrl(t.id);
    if (url) {
      artCache.set(key, url);
      if (artCache.size > 24) artCache.delete(artCache.keys().next().value as string);
    }
    return url;
  } catch {
    return '';
  }
}

function publishMetadata(t: Track | undefined, art: string): MediaMetadata | null {
  if (!t) return null;
  const artwork: MediaImage[] = [];
  if (art) artwork.push({ src: art, sizes: '320x320', type: 'image/jpeg' });
  const artists = (t.artist || '')
    .split(';')
    .map((s) => s.trim())
    .filter(Boolean);
  return new MediaMetadata({
    title: displayTitle(t),
    artist: artists.join(', '),
    album: displayAlbum(t.album),
    artwork,
  });
}

export function useMediaSession(enabled: boolean) {
  // Linux uses the native MPRIS service in the main process.
  const supported = typeof window !== 'undefined' && window.mothtune?.platform !== 'linux' && typeof navigator !== 'undefined' && 'mediaSession' in navigator;
  const p = useStore((s) => s.player);
  const lib = useStore((s) => s.libVersion);
  const t = useTrack(p?.file_id);

  // Action handlers (media keys, lock screen / system overlay controls).
  useEffect(() => {
    if (!enabled || !supported) return;
    const ms = navigator.mediaSession;
    const set = (action: MediaSessionAction, handler: MediaSessionActionHandler | null) => {
      try {
        ms.setActionHandler(action, handler);
      } catch {
        /* not supported on this platform */
      }
    };
    set('play', () => {
      call('player.play');
    });
    set('pause', () => {
      call('player.pause');
    });
    set('stop', () => {
      call('player.stop');
    });
    set('previoustrack', () => {
      call('player.prev');
    });
    set('nexttrack', () => {
      call('player.next');
    });
    set('seekto', (d) => {
      if (d.seekTime == null) return;
      seekTo(d.seekTime);
    });
    set('seekbackward', (d) => {
      seekTo(currentPosition() - (d.seekOffset ?? 10));
    });
    set('seekforward', (d) => {
      seekTo(currentPosition() + (d.seekOffset ?? 10));
    });
    return () => {
      for (const a of ['play', 'pause', 'stop', 'previoustrack', 'nexttrack', 'seekto', 'seekbackward', 'seekforward'] as MediaSessionAction[]) {
        set(a, null);
      }
    };
  }, [enabled, supported]);

  // Keep the silent media element in step with the engine (only needed to
  // make Chromium publish a session on Windows/macOS).
  useEffect(() => {
    if (!enabled || !supported) return;
    if (!el) {
      el = new Audio(silentWav());
      el.loop = true;
      el.volume = 0.0001;
    }
    return () => {
      el?.pause();
    };
  }, [enabled, supported]);

  useEffect(() => {
    if (!enabled || !supported) return;
    if (p?.playing) el?.play().catch(() => {});
    else el?.pause();
  }, [enabled, supported, p?.playing]);

  // Playback state and metadata. Metadata is rebuilt when the track or its
  // cached row changes; artwork is converted to a data URL because the OS
  // media stack cannot fetch the app's custom nart:// scheme.
  useEffect(() => {
    if (!enabled || !supported) return;
    const ms = navigator.mediaSession;
    ms.playbackState = p?.file_id ? (p.playing ? 'playing' : 'paused') : 'none';
    if (!t) {
      ms.metadata = null;
      return;
    }
    let cancelled = false;
    ms.metadata = publishMetadata(t, '');
    artworkDataUrl(t, lib).then((art) => {
      if (cancelled || !art) return;
      if (useStore.getState().player?.file_id !== t.id) return;
      const latest = getTrack(t.id) || t;
      navigator.mediaSession.metadata = publishMetadata(latest, art);
    });
    return () => {
      cancelled = true;
    };
  }, [enabled, supported, p?.file_id, p?.playing, t, lib]);

  // Accurate seek bar: refresh the position state from the engine's timeline
  // (the engine reports a fresh position about twice a second while playing).
  useEffect(() => {
    if (!enabled || !supported) return;
    const p = useStore.getState().player;
    if (!p?.file_id || !p.duration || p.duration <= 0) return;
    let pos = p.position || 0;
    if (p.playing) pos += (Date.now() - (p.ts || Date.now())) / 1000;
    pos = Math.max(0, Math.min(p.duration, pos));
    try {
      navigator.mediaSession.setPositionState({ duration: p.duration, position: pos, playbackRate: 1 });
    } catch {
      /* ignore invalid state (e.g. duration not finite yet) */
    }
  }, [enabled, supported, p?.file_id, p?.playing, p?.duration, p?.position, p?.ts]);
}
