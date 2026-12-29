// Metadata presentation: one definition of every displayable field, used by
// the grid, hybrid and list views and the right sidebar, plus user styles.
import { Track, displayTitle } from './tracks';
import { basename, fmtDate, fmtRate, fmtSize, fmtTime } from './format';

export type Area = 'grid' | 'hybrid' | 'list' | 'sidebar';

export interface FieldStyle {
  color?: string;
  weight?: number;
  italic?: boolean;
  size?: number; // relative, 1 = normal
  upper?: boolean;
  opacity?: number;
}

export interface Column {
  field: string;
  width: number;
}

export interface Presentation {
  styles: Record<string, FieldStyle>;
  areaStyles: Partial<Record<Area, Record<string, FieldStyle>>>;
  grid: string[][];
  hybrid: string[][];
  list: Column[];
  sidebar: string[][];
  sidebarDetails: string[];
  separator: string;
}

export interface DisplayField {
  name: string;
  label: string;
  sortField?: string; // engine sort field (if sortable)
  align?: 'right';
}

export const DISPLAY_FIELDS: DisplayField[] = [
  { name: 'title', label: 'Title', sortField: 'title' },
  { name: 'artist', label: 'Artist', sortField: 'artist' },
  { name: 'albumartist', label: 'Album artist', sortField: 'albumartist' },
  { name: 'album', label: 'Album', sortField: 'album' },
  { name: 'genre', label: 'Genre', sortField: 'genre' },
  { name: 'composer', label: 'Composer', sortField: 'composer' },
  { name: 'date', label: 'Date', sortField: 'date' },
  { name: 'year', label: 'Year', sortField: 'year', align: 'right' },
  { name: 'tracknumber', label: '#', sortField: 'tracknumber', align: 'right' },
  { name: 'discnumber', label: 'Disc', sortField: 'discnumber', align: 'right' },
  { name: 'duration', label: 'Length', sortField: 'duration', align: 'right' },
  { name: 'rating', label: 'Rating', sortField: 'rating' },
  { name: 'playcount', label: 'Plays', sortField: 'playcount', align: 'right' },
  { name: 'last_played', label: 'Last played', sortField: 'last_played' },
  { name: 'added', label: 'Added', sortField: 'added' },
  { name: 'quality', label: 'Quality' },
  { name: 'format', label: 'Format', sortField: 'format' },
  { name: 'codec', label: 'Codec', sortField: 'codec' },
  { name: 'bitrate', label: 'Bitrate', sortField: 'bitrate', align: 'right' },
  { name: 'samplerate', label: 'Sample rate', sortField: 'samplerate', align: 'right' },
  { name: 'bitdepth', label: 'Bit depth', sortField: 'bitdepth', align: 'right' },
  { name: 'channels', label: 'Channels', sortField: 'channels', align: 'right' },
  { name: 'size', label: 'Size', sortField: 'size', align: 'right' },
  { name: 'filename', label: 'File name', sortField: 'filename' },
  { name: 'foldername', label: 'Folder', sortField: 'folder' },
  { name: 'path', label: 'Path', sortField: 'path' },
  { name: 'label', label: 'Label', sortField: 'label' },
  { name: 'comment', label: 'Comment', sortField: 'comment' },
  { name: 'uuid', label: 'UUID', sortField: 'uuid' },
  { name: 'replaygain', label: 'ReplayGain' },
];

export const defaultPresentation: Presentation = {
  styles: {
    title: { weight: 600 },
    artist: { opacity: 0.72 },
    quality: { opacity: 0.5, size: 0.86 },
    playcount: { opacity: 0.6 },
    foldername: { opacity: 0.55, size: 0.9 },
    duration: { opacity: 0.6 },
  },
  areaStyles: {
    sidebar: { title: { weight: 700, size: 1.45 }, artist: { size: 1.08, opacity: 0.8 } },
  },
  grid: [['title'], ['artist']],
  hybrid: [['title'], ['artist', 'genre'], ['foldername', 'quality']],
  list: [
    { field: 'tracknumber', width: 44 },
    { field: 'title', width: 320 },
    { field: 'artist', width: 220 },
    { field: 'genre', width: 120 },
    { field: 'duration', width: 70 },
    { field: 'rating', width: 92 },
    { field: 'playcount', width: 60 },
    { field: 'quality', width: 150 },
  ],
  sidebar: [['title'], ['artist'], ['genre', 'year']],
  sidebarDetails: ['foldername', 'filename', 'quality', 'bitrate', 'duration', 'playcount', 'last_played', 'replaygain'],
  separator: ' · ',
};

export function fieldLabel(name: string): string {
  if (name.startsWith('tag:')) return name.slice(4);
  return DISPLAY_FIELDS.find((f) => f.name === name)?.label ?? name;
}

export function quality(t: Track): string {
  const parts: string[] = [t.format.toUpperCase()];
  if (t.bitdepth && t.bitdepth > 1 && t.samplerate) parts.push(`${t.bitdepth}/${+(t.samplerate / 1000).toFixed(1)}`);
  else if (t.bitdepth === 1 && t.samplerate) parts.push(`DSD ${+(t.samplerate / 1000).toFixed(1)}k`);
  else if (t.samplerate) parts.push(fmtRate(t.samplerate));
  if (t.bitrate && !(t.bitdepth && t.bitdepth > 1)) parts.push(`${t.bitrate} kbps`);
  return parts.join(' · ');
}

/** Fields whose value can hold a `;`-separated list of multiple values. */
const MULTI_VALUE_FIELDS = new Set(['artist', 'albumartist', 'album', 'genre', 'composer', 'label']);
const FREE_TEXT_TAGS = new Set(['TITLE', 'COMMENT', 'DESCRIPTION', 'COPYRIGHT', 'LYRICS', 'UNSYNCEDLYRICS']);

/** Splits a multi-value tag on `;`, trimming and de-duplicating values. */
export function splitTagValues(text: string | null | undefined): string[] {
  const out: string[] = [];
  for (const part of String(text ?? '').split(';')) {
    const v = part.trim();
    if (v && !out.includes(v)) out.push(v);
  }
  return out;
}

/** Clean display for a multi-value tag: "A, B" instead of the raw "A; B". */
export function displayMulti(text: string | null | undefined): string {
  return splitTagValues(text).join(', ');
}

// Track identity can live in the album tag; a UUID there is not an album name.
const UUID_RE = /^\{?[0-9a-f]{8}-?([0-9a-f]{4}-?){3}[0-9a-f]{12}\}?$/i;
export function displayAlbum(album: string | null | undefined): string {
  const a = (album || '').trim();
  return a && !UUID_RE.test(a) ? a : '';
}

function isMultiValueField(name: string): boolean {
  if (MULTI_VALUE_FIELDS.has(name)) return true;
  if (!name.startsWith('tag:')) return false;
  const k = name.slice(4).toUpperCase();
  return !FREE_TEXT_TAGS.has(k) && !k.startsWith('LYRICS') && !k.startsWith('COMMENT') && !k.startsWith('ENCOD');
}

/** Raw stored value of a field (used for tag context menus where `;` matters). */
export function fieldRaw(t: Track | undefined, name: string): string {
  if (!t) return '';
  if (name === 'title') return displayTitle(t);
  if (name.startsWith('tag:')) return (t.tags?.[name.slice(4).toUpperCase()] || []).join('; ');
  const v = (t as any)[name];
  return v == null ? '' : String(v);
}

export function fieldText(t: Track | undefined, name: string): string {
  if (!t) return '';
  switch (name) {
    case 'title':
      return displayTitle(t);
    case 'artist':
    case 'albumartist':
    case 'album':
    case 'genre':
    case 'composer':
    case 'label':
      return displayMulti((t as any)[name]);
    case 'duration':
      return t.duration ? fmtTime(t.duration) : '';
    case 'quality':
      return quality(t);
    case 'format':
      return t.format.toUpperCase();
    case 'bitrate':
      return t.bitrate ? `${t.bitrate} kbps` : '';
    case 'samplerate':
      return fmtRate(t.samplerate);
    case 'bitdepth':
      return t.bitdepth ? (t.bitdepth === 1 ? 'DSD' : `${t.bitdepth}-bit`) : '';
    case 'channels':
      return t.channels ? (t.channels === 1 ? 'Mono' : t.channels === 2 ? 'Stereo' : `${t.channels} ch`) : '';
    case 'size':
      return fmtSize(t.size);
    case 'foldername':
      return basename(t.folder);
    case 'last_played':
      return t.last_played ? fmtDate(t.last_played) : '';
    case 'added':
      return fmtDate(t.added);
    case 'playcount':
      return t.playcount ? String(t.playcount) : '';
    case 'rating':
      return t.rating ? '★'.repeat(t.rating) : '';
    case 'replaygain': {
      const g = [];
      if (t.rg_track_gain != null) g.push(`T ${t.rg_track_gain.toFixed(2)} dB`);
      if (t.rg_album_gain != null) g.push(`A ${t.rg_album_gain.toFixed(2)} dB`);
      return g.join(' · ');
    }
    case 'tracknumber':
      return t.tracknumber ? String(t.tracknumber) : '';
    case 'discnumber':
      return t.discnumber ? String(t.discnumber) : '';
    default: {
      if (name.startsWith('tag:')) {
        const raw = (t.tags?.[name.slice(4).toUpperCase()] || []).join('; ');
        return isMultiValueField(name) ? displayMulti(raw) : raw;
      }
      const v = (t as any)[name];
      return v == null ? '' : String(v);
    }
  }
}

export function styleFor(p: Presentation, area: Area, field: string): React.CSSProperties {
  const s: FieldStyle = { ...(p.styles[field] || {}), ...(p.areaStyles[area]?.[field] || {}) };
  const css: React.CSSProperties = {};
  if (s.color) css.color = s.color;
  if (s.weight) css.fontWeight = s.weight;
  if (s.italic) css.fontStyle = 'italic';
  if (s.size && s.size !== 1) css.fontSize = `${s.size}em`;
  if (s.upper) {
    css.textTransform = 'uppercase';
    css.letterSpacing = '0.06em';
  }
  if (s.opacity != null && s.opacity !== 1) css.opacity = s.opacity;
  return css;
}
