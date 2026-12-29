// Client-side cache of track rows, loaded lazily in batches.
import { useEffect, useReducer } from 'react';
import { call } from './api';

export interface Track {
  id: number;
  path: string;
  folder: string;
  filename: string;
  status: number;
  uuid: string | null;
  identity: string;
  title: string | null;
  artist: string | null;
  album: string | null;
  albumartist: string | null;
  genre: string | null;
  composer: string | null;
  date: string | null;
  year: number | null;
  tracknumber: number | null;
  discnumber: number | null;
  comment: string | null;
  label: string | null;
  format: string;
  codec: string | null;
  bitrate: number | null;
  samplerate: number | null;
  bitdepth: number | null;
  channels: number | null;
  duration: number | null;
  size: number;
  pictures: number;
  has_lyrics: boolean;
  playcount: number;
  rating: number;
  last_played: number | null;
  added: number;
  rg_track_gain: number | null;
  rg_album_gain: number | null;
  totaltracks: number | null;
  tags: Record<string, string[]>;
}

const cache = new Map<number, Track>();
const inflight = new Set<number>();
const listeners = new Set<() => void>();
let queued = new Set<number>();
let timer: number | undefined;
export let artVersion = 0;

function notify() {
  listeners.forEach((l) => l());
}

function flush() {
  timer = undefined;
  const ids = [...queued].filter((i) => !inflight.has(i));
  queued = new Set();
  for (let i = 0; i < ids.length; i += 400) {
    const chunk = ids.slice(i, i + 400);
    chunk.forEach((id) => inflight.add(id));
    call<Track[]>('tracks.get', { ids: chunk })
      .then((rows) => {
        for (const r of rows) cache.set(r.id, r);
      })
      .finally(() => {
        chunk.forEach((id) => inflight.delete(id));
        notify();
      });
  }
}

export function request(ids: number[]) {
  let added = false;
  for (const id of ids) {
    if (!cache.has(id) && !inflight.has(id)) {
      queued.add(id);
      added = true;
    }
  }
  if (added && timer === undefined) timer = window.setTimeout(flush, 16);
}

export function getTrack(id: number | null | undefined): Track | undefined {
  if (id == null) return undefined;
  const t = cache.get(id);
  if (!t) request([id]);
  return t;
}

export async function fetchTracks(ids: number[]): Promise<Track[]> {
  const missing = ids.filter((i) => !cache.has(i));
  if (missing.length) {
    for (let i = 0; i < missing.length; i += 1000) {
      const rows = await call<Track[]>('tracks.get', { ids: missing.slice(i, i + 1000) });
      for (const r of rows) cache.set(r.id, r);
    }
  }
  return ids.map((i) => cache.get(i)).filter(Boolean) as Track[];
}

export function invalidateTracks(ids?: number[]) {
  if (!ids || !ids.length) cache.clear();
  else ids.forEach((i) => cache.delete(i));
  artVersion++;
  notify();
}

/** Re-render when cached rows change. */
export function useTrackCache() {
  const [, force] = useReducer((x: number) => x + 1, 0);
  useEffect(() => {
    listeners.add(force);
    return () => {
      listeners.delete(force);
    };
  }, []);
}

export function useTrack(id: number | null | undefined): Track | undefined {
  useTrackCache();
  return getTrack(id);
}

export function displayTitle(t: Track | undefined): string {
  if (!t) return '';
  if (t.title) return t.title;
  const n = t.filename;
  const i = n.lastIndexOf('.');
  return i > 0 ? n.slice(0, i) : n;
}
