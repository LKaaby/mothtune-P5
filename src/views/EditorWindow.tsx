// Dedicated metadata editor window: tags (simple/advanced), artwork, lyrics.
// Nothing is written until Save; untouched fields keep each file's own value.
import { useEffect, useMemo, useState } from 'react';
import { bridge, call, on } from '../lib/api';
import { useStore } from '../lib/store';
import { fetchTracks, Track } from '../lib/tracks';
import { fmtSize, fmtTime } from '../lib/format';
import { Icon } from '../components/Icon';
import { confirmDialog, openMenu, Segmented } from '../components/ui';
import { Cover } from '../components/TrackView';
import { displayMulti, splitTagValues } from '../lib/meta';
import { RansomText } from '../theme/redline/RansomText';

const SIMPLE = ['TITLE', 'ARTIST', 'ALBUMARTIST', 'ALBUM', 'GENRE', 'DATE', 'TRACKNUMBER', 'DISCNUMBER', 'COMPOSER', 'COMMENT'];
const LABELS: Record<string, string> = {
  TITLE: 'Title', ARTIST: 'Artist', ALBUMARTIST: 'Album artist', ALBUM: 'Album', GENRE: 'Genre', DATE: 'Date / year',
  TRACKNUMBER: 'Track number', DISCNUMBER: 'Disc number', COMPOSER: 'Composer', COMMENT: 'Comment', LYRICS: 'Lyrics',
  LABEL: 'Label', BPM: 'BPM', ISRC: 'ISRC', CONDUCTOR: 'Conductor', LYRICIST: 'Lyricist', COPYRIGHT: 'Copyright', ENCODEDBY: 'Encoded by',
};

type PicOp =
  | { op: 'remove_all' }
  | { op: 'remove_type'; kind: string }
  | { op: 'remove_index'; index: number }
  | { op: 'add'; path?: string; data_b64?: string; kind: string; description: string; replace: boolean; max_size?: number; format?: string; preview?: string };

export function EditorWindow() {
  const params = new URLSearchParams(location.hash.split('?')[1] || '');
  const [ids, setIds] = useState<number[]>((params.get('ids') || '').split(',').map(Number).filter(Boolean));
  const [tab, setTab] = useState<string>(params.get('tab') || 'tags');
  const [data, setData] = useState<any>(null);
  const [tracks, setTracks] = useState<Track[]>([]);
  const [advanced, setAdvanced] = useState(false);
  const [edits, setEdits] = useState<Record<string, string[] | null>>({});
  const [picOps, setPicOps] = useState<PicOp[]>([]);
  const [saving, setSaving] = useState<{ done: number; total: number } | null>(null);
  const [results, setResults] = useState<any[] | null>(null);
  const cfg = useStore((s) => s.config);

  const load = async (list = ids) => {
    setData(null);
    setEdits({});
    setPicOps([]);
    setResults(null);
    const [d, ts] = await Promise.all([call('meta.read', { file_ids: list }), fetchTracks(list)]);
    setData(d);
    setTracks(ts);
  };
  useEffect(() => {
    load();
    return bridge.onEditorLoad((d) => {
      setIds(d.ids);
      if (d.tab) setTab(d.tab);
      load(d.ids);
    });
  }, []);
  useEffect(() => {
    const a = on('meta.progress', (d) => setSaving({ done: d.done, total: d.total }));
    const b = on('meta.done', (d) => {
      setSaving(null);
      setResults(d.results);
      const failed = d.results.filter((r: any) => !r.ok).length;
      if (!failed) {
        load();
        setResults(d.results);
      }
    });
    return () => {
      a();
      b();
    };
  }, [ids]);

  const dirty = Object.keys(edits).length > 0 || picOps.length > 0;
  const keys = useMemo(() => {
    if (!data) return [];
    const present = Object.keys(data.fields).filter((k) => k !== 'LYRICS' && !k.startsWith('LYRICS:'));
    if (!advanced) return SIMPLE;
    const all = new Set([...SIMPLE, ...present, ...Object.keys(edits).filter((k) => !k.startsWith('LYRICS'))]);
    return [...all];
  }, [data, advanced, edits]);

  const save = async () => {
    const uuidKey = (cfg?.uuid_tag || 'ALBUM').toUpperCase();
    if (edits[uuidKey] !== undefined) {
      if (!(await confirmDialog('Change UUID tag', `You are changing "${uuidKey}", which holds the track UUID. The new value becomes the track's identity, and ratings/plays stored for the old UUID stay with the old UUID.\n\nContinue?`, 'Save anyway', true))) return;
    }
    if (ids.length > 1 && !(await confirmDialog('Save changes', `Write the changes to ${ids.length} files? Only the fields you changed are written.`, 'Save'))) return;
    setResults(null);
    setSaving({ done: 0, total: ids.length });
    const pictures = picOps.map(({ preview, ...op }: any) => op);
    // lyrics are one multi-line value, every other field is one value per line
    const set: Record<string, string[] | null> = {};
    for (const [k, v] of Object.entries(edits)) set[k] = v && (k.startsWith('LYRICS') || k === 'COMMENT') ? [v.join('\n')] : v;
    await call('meta.write', { file_ids: ids, set, pictures });
  };

  return (
    <div className="editor">
      <div className="editor-head">
        <div className="editor-covers">
          {ids.slice(0, 3).map((id) => (
            <Cover key={id} id={id} size={46} />
          ))}
        </div>
        <div className="grow">
          <h1>
            <RansomText
              text={ids.length === 1 ? tracks[0]?.title || tracks[0]?.filename || 'Edit metadata' : `${ids.length} tracks`}
              variant="hero"
              maxChars={22}
            />
          </h1>
          <p className="muted small ellipsis">{ids.length === 1 ? tracks[0]?.path : 'Fields that differ between tracks are shown as ‹mixed›; leaving them untouched keeps each file’s value.'}</p>
        </div>
        <Segmented
          value={tab}
          options={[
            { value: 'tags', label: 'Tags' },
            { value: 'artwork', label: 'Artwork' },
            ...(ids.length === 1 ? [{ value: 'lyrics', label: 'Lyrics' }] : []),
            { value: 'file', label: 'File info' },
          ]}
          onChange={setTab}
        />
      </div>

      <div className="editor-body">
        {!data ? (
          <p className="muted">Reading tags…</p>
        ) : tab === 'tags' ? (
          <>
            <div className="row gap">
              <Segmented value={advanced ? 'adv' : 'simple'} options={[{ value: 'simple', label: 'Simple' }, { value: 'adv', label: 'Advanced (all fields)' }]} onChange={(v) => setAdvanced(v === 'adv')} />
              <span className="muted small">One value per line for multi-value fields.</span>
            </div>
            <div className="tag-grid">
              {keys.map((k) => {
                const f = data.fields[k];
                const edited = edits[k] !== undefined;
                const value = edited ? (edits[k] ?? []).join('\n') : f && !f.mixed ? f.values.join('\n') : '';
                const isUuid = k === (cfg?.uuid_tag || 'ALBUM').toUpperCase();
                return (
                  <label key={k} className={'tag-row' + (edited ? ' edited' : '')}>
                    <span className="tag-key" title={k}>
                      {LABELS[k] || k}
                      {isUuid && <em className="uuid-badge">UUID</em>}
                    </span>
                    <textarea
                      rows={Math.min(6, Math.max(1, value.split('\n').length))}
                      value={value}
                      placeholder={f?.mixed && !edited ? '‹mixed›' : ''}
                      onChange={(e) => setEdits({ ...edits, [k]: e.target.value.split('\n') })}
                    />
                    <span className="tag-actions">
                      {edited && (
                        <button className="icon-btn small" title="Undo this change" onClick={() => { const n = { ...edits }; delete n[k]; setEdits(n); }}>
                          <Icon name="refresh" size={13} />
                        </button>
                      )}
                      {advanced && (f || edited) && (
                        <button className="icon-btn small" title="Remove this field from the file(s)" onClick={() => setEdits({ ...edits, [k]: null })}>
                          <Icon name="trash" size={13} />
                        </button>
                      )}
                    </span>
                  </label>
                );
              })}
            </div>
            {advanced && <AddField onAdd={(k) => setEdits({ ...edits, [k.toUpperCase()]: [''] })} />}
            {advanced && data.files.some((f: any) => f.unsupported?.length) && (
              <p className="muted small">
                Format-specific frames that are preserved untouched: {[...new Set(data.files.flatMap((f: any) => f.unsupported))].join(', ')}
              </p>
            )}
          </>
        ) : tab === 'artwork' ? (
          <ArtworkTab ids={ids} data={data} ops={picOps} setOps={setPicOps} track={tracks[0]} />
        ) : tab === 'lyrics' ? (
          <LyricsTab track={tracks[0]} data={data} edits={edits} setEdits={setEdits} />
        ) : (
          <FileInfo tracks={tracks} data={data} />
        )}
      </div>

      <div className="editor-foot">
        {results && (
          <div className="results">
            {results.every((r) => r.ok) ? (
              <span className="ok">✓ Saved {results.length} file{results.length > 1 ? 's' : ''}</span>
            ) : (
              <span className="warn">{results.filter((r) => !r.ok).length} file(s) could not be saved — originals were left untouched.</span>
            )}
            {results.filter((r) => !r.ok || r.warnings?.length).slice(0, 6).map((r) => (
              <div key={r.id} className="small muted">
                {tracks.find((t) => t.id === r.id)?.filename}: {r.error || r.warnings.join('; ')}
              </div>
            ))}
          </div>
        )}
        <span className="grow" />
        {saving && (
          <span className="muted">
            <span className="spinner" /> Saving {saving.done}/{saving.total}…
          </span>
        )}
        <button className="btn ghost" disabled={!dirty || !!saving} onClick={() => { setEdits({}); setPicOps([]); }}>
          Discard changes
        </button>
        <button className="btn primary" disabled={!dirty || !!saving} onClick={save}>
          Save to file{ids.length > 1 ? 's' : ''}
        </button>
      </div>
    </div>
  );
}

function AddField({ onAdd }: { onAdd: (k: string) => void }) {
  const [k, setK] = useState('');
  return (
    <div className="row gap" style={{ marginTop: 10 }}>
      <input placeholder="New field name (e.g. MOOD, BPM, ISRC)" value={k} onChange={(e) => setK(e.target.value.toUpperCase().replace(/[^A-Z0-9_ :]/g, ''))} style={{ width: 300 }} />
      <button className="btn small ghost" disabled={!k} onClick={() => { onAdd(k); setK(''); }}>
        <Icon name="plus" size={13} /> Add field
      </button>
    </div>
  );
}

function PictureThumb({ fileId, index }: { fileId: number; index: number }) {
  const [src, setSrc] = useState<any>(null);
  useEffect(() => {
    call('meta.picture', { file_id: fileId, index }).then(setSrc).catch(() => setSrc(false));
  }, [fileId, index]);
  if (src === false) return <div className="pic-thumb broken">?</div>;
  if (!src) return <div className="pic-thumb loading" />;
  return (
    <div className="pic-thumb">
      <img src={`data:${src.mime};base64,${src.data_b64}`} alt="" />
      <small>
        {src.width}×{src.height} · {fmtSize(src.bytes)}
      </small>
    </div>
  );
}

const IMAGE_EXT: Record<string, string> = { 'image/jpeg': 'jpg', 'image/jpg': 'jpg', 'image/png': 'png', 'image/webp': 'webp', 'image/gif': 'gif', 'image/bmp': 'bmp' };

function imageExt(mime: string | undefined, fallbackName?: string): string {
  const m = String(mime || '').toLowerCase().split(';')[0].trim();
  if (IMAGE_EXT[m]) return IMAGE_EXT[m];
  const fromName = fallbackName?.split('.').pop()?.toLowerCase();
  if (fromName && ['jpg', 'jpeg', 'png', 'webp', 'gif', 'bmp'].includes(fromName)) return fromName === 'jpeg' ? 'jpg' : fromName;
  return 'png';
}

/** Safe single file name for every desktop OS (no path separators, reserved names or trailing dots). */
function safeFilename(name: string): string {
  let s = String(name)
    .replace(/[<>:"/\\|?*\u0000-\u001f]/g, '_')
    .replace(/\s+/g, ' ')
    .replace(/[. ]+$/g, '')
    .trim();
  if (!s) s = 'artwork';
  if (/^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\.|$)/i.test(s)) s = '_' + s;
  return s.slice(0, 120);
}

function artworkFilename(track: Track | undefined, kind: string, mime: string | undefined, path?: string): string {
  const artist = displayMulti(track?.artist);
  const title = track ? track.title || track.filename.replace(/\.[^.]+$/, '') : '';
  const base = [artist, title].filter(Boolean).join(' - ') || 'artwork';
  const label = String(kind || 'Artwork').trim();
  return safeFilename(`${base} - ${label}`) + '.' + imageExt(mime, path);
}

function ArtworkTab({ ids, data, ops, setOps, track }: { ids: number[]; data: any; ops: PicOp[]; setOps: (o: PicOp[]) => void; track?: Track }) {
  const first = data.files[0];
  const types: string[] = data.picture_types;
  const [kind, setKind] = useState('Front Cover');
  const [maxSize, setMaxSize] = useState(0);
  const [format, setFormat] = useState('keep');
  const [replace, setReplace] = useState(true);
  const removedIdx = new Set(ops.filter((o): o is any => o.op === 'remove_index').map((o) => o.index));
  const removedTypes = new Set(ops.filter((o): o is any => o.op === 'remove_type').map((o) => o.kind));
  const removedAll = ops.some((o) => o.op === 'remove_all');

  const addFile = async () => {
    const f: string[] = await bridge.dialog('open', { title: 'Choose image', filters: [{ name: 'Images', extensions: ['jpg', 'jpeg', 'png', 'webp', 'gif', 'bmp'] }] });
    if (!f[0]) return;
    const b64 = await bridge.readImage(f[0]);
    const ext = f[0].split('.').pop()?.toLowerCase();
    setOps([...ops, { op: 'add', path: f[0], kind, description: '', replace, max_size: maxSize || undefined, format, preview: `data:image/${ext === 'jpg' ? 'jpeg' : ext};base64,${b64}` }]);
  };

  const savePicture = async (fileId: number, index: number, pic: any) => {
    const toast = useStore.getState().toast;
    try {
      const img = await call('meta.picture', { file_id: fileId, index });
      if (!img?.data_b64) throw new Error('This picture could not be read.');
      const mime = img.mime || pic?.mime || 'image/jpeg';
      const ext = imageExt(mime);
      const out = await bridge.saveFile({
        title: 'Save artwork',
        defaultPath: artworkFilename(track, pic?.type || String(index + 1), mime),
        filters: [{ name: 'Image', extensions: [ext, ...new Set(['jpg', 'jpeg', 'png', 'webp', 'gif', 'bmp'])].filter((x) => x !== ext) }],
        data_b64: img.data_b64,
      });
      if (out) toast(`Artwork saved to ${out}`, 'ok');
    } catch (e: any) {
      toast('Could not save artwork: ' + (e?.message || e), 'error');
    }
  };

  const savePending = async (o: Extract<PicOp, { op: 'add' }>) => {
    const toast = useStore.getState().toast;
    try {
      let data_b64 = '';
      let mime = '';
      if (o.preview) {
        const m = /^data:([^;,]+);base64,(.*)$/.exec(o.preview);
        if (m) {
          mime = m[1];
          data_b64 = m[2];
        }
      } else if (o.path) {
        data_b64 = await bridge.readImage(o.path);
        mime = o.format && o.format !== 'keep' ? `image/${o.format}` : '';
      }
      if (!data_b64) throw new Error('This image could not be read.');
      const ext = imageExt(mime, o.path);
      const out = await bridge.saveFile({
        title: 'Save artwork',
        defaultPath: artworkFilename(track, o.kind || 'Artwork', mime, o.path),
        filters: [{ name: 'Image', extensions: [ext, ...new Set(['jpg', 'jpeg', 'png', 'webp', 'gif', 'bmp'])].filter((x) => x !== ext) }],
        data_b64,
      });
      if (out) toast(`Artwork saved to ${out}`, 'ok');
    } catch (e: any) {
      toast('Could not save artwork: ' + (e?.message || e), 'error');
    }
  };

  return (
    <div className="artwork-tab">
      <h3>{ids.length > 1 ? `Artwork of the first file (${data.files.length} selected)` : 'Embedded artwork'}</h3>
      <div className="pics">
        {first.pictures.length === 0 && <p className="muted">No embedded pictures.</p>}
        {first.pictures.map((p: any, i: number) => {
          const gone = removedAll || removedIdx.has(i) || removedTypes.has(p.type);
          return (
            <div
              key={i}
              className={'pic' + (gone ? ' gone' : '')}
              onContextMenu={(e) => {
                e.preventDefault();
                openMenu(e, [
                  { label: 'Save artwork…', icon: 'download', run: () => savePicture(first.id, i, p) },
                  ...(ids.length === 1 && !gone
                    ? [{ separator: true }, { label: 'Remove artwork', icon: 'trash', danger: true, run: () => setOps([...ops, { op: 'remove_index', index: i }]) }]
                    : []),
                ]);
              }}
            >
              <PictureThumb fileId={first.id} index={i} />
              <div>
                <b>{p.type}</b>
                <small className="muted">
                  {p.mime} {p.description && `· ${p.description}`}
                </small>
              </div>
              <div className="row gap">
                <button className="btn small ghost" title="Save this artwork as an image file" onClick={() => savePicture(first.id, i, p)}>
                  <Icon name="download" size={13} /> Save…
                </button>
                {ids.length === 1 && !gone && (
                  <button className="btn small ghost" onClick={() => setOps([...ops, { op: 'remove_index', index: i }])}>
                    Remove
                  </button>
                )}
              </div>
            </div>
          );
        })}
      </div>
      {ids.length > 1 && (
        <div className="row gap">
          <select onChange={(e) => e.target.value && setOps([...ops, { op: 'remove_type', kind: e.target.value }])} value="">
            <option value="">Remove a picture type from all files…</option>
            {types.map((t) => (
              <option key={t} value={t}>
                {t}
              </option>
            ))}
          </select>
          <button className="btn small ghost danger" onClick={() => setOps([...ops, { op: 'remove_all' }])}>
            Remove all artwork from all files
          </button>
        </div>
      )}
      <h3>Add artwork</h3>
      <div className="row gap wrap">
        <label className="inline">
          Type
          <select value={kind} onChange={(e) => setKind(e.target.value)}>
            {types.map((t) => (
              <option key={t} value={t}>
                {t}
              </option>
            ))}
          </select>
        </label>
        <label className="inline">
          Resize
          <select value={maxSize} onChange={(e) => setMaxSize(Number(e.target.value))}>
            <option value={0}>Original size</option>
            {[500, 800, 1000, 1200, 1500, 2000].map((s) => (
              <option key={s} value={s}>
                Max {s}px
              </option>
            ))}
          </select>
        </label>
        <label className="inline">
          Format
          <select value={format} onChange={(e) => setFormat(e.target.value)}>
            <option value="keep">Keep</option>
            <option value="jpeg">JPEG</option>
            <option value="png">PNG</option>
            <option value="webp">WebP</option>
          </select>
        </label>
        <label className="inline-check">
          <input type="checkbox" checked={replace} onChange={(e) => setReplace(e.target.checked)} /> Replace existing pictures of this type
        </label>
        <button className="btn" onClick={addFile}>
          <Icon name="image" size={15} /> Choose image…
        </button>
      </div>
      {ops.length > 0 && (
        <>
          <h3>Pending changes (applied on Save)</h3>
          <div className="pending">
            {ops.map((o, i) => (
              <div
                key={i}
                className="pending-row"
                onContextMenu={(e) => {
                  if (o.op !== 'add') return;
                  e.preventDefault();
                  openMenu(e, [{ label: 'Save artwork…', icon: 'download', run: () => savePending(o) }]);
                }}
              >
                {o.op === 'add' && o.preview && <img src={o.preview} alt="" />}
                <span className="grow">
                  {o.op === 'add'
                    ? `Add ${o.kind}${o.replace ? ' (replacing)' : ''}${o.max_size ? `, max ${o.max_size}px` : ''}${o.format && o.format !== 'keep' ? `, as ${o.format.toUpperCase()}` : ''}`
                    : o.op === 'remove_all'
                      ? 'Remove all pictures'
                      : o.op === 'remove_type'
                        ? `Remove all “${o.kind}” pictures`
                        : `Remove picture #${o.index + 1}`}
                </span>
                {o.op === 'add' && (
                  <button className="icon-btn small" title="Save this artwork as an image file" onClick={() => savePending(o)}>
                    <Icon name="download" size={13} />
                  </button>
                )}
                <button className="icon-btn small" onClick={() => setOps(ops.filter((_, k) => k !== i))}>
                  <Icon name="x" size={13} />
                </button>
              </div>
            ))}
          </div>
        </>
      )}
      <p className="muted small">Existing artwork is kept unless you remove or replace it. Some formats (MP4/M4A) cannot store picture types; Mothtune will warn after saving.</p>
    </div>
  );
}

function LyricsTab({ track, data, edits, setEdits }: { track: Track | undefined; data: any; edits: any; setEdits: (e: any) => void }) {
  const existingKey = Object.keys(data.fields).find((k) => k === 'LYRICS' || k.startsWith('LYRICS:') || k === 'UNSYNCEDLYRICS');
  const existing = existingKey ? data.fields[existingKey].values.join('\n') : '';
  const key = existingKey && existingKey !== 'UNSYNCEDLYRICS' ? existingKey : 'LYRICS';
  const current = edits[key] !== undefined ? (edits[key] ?? []).join('\n') : existing;
  const [artist, setArtist] = useState(splitTagValues(track?.artist)[0] || '');
  const [title, setTitle] = useState(track?.title || track?.filename.replace(/\.[^.]+$/, '') || '');
  const [results, setResults] = useState<any[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [pick, setPick] = useState<any>(null);
  const [useSynced, setUseSynced] = useState(true);

  const search = async () => {
    setBusy(true);
    setPick(null);
    try {
      setResults(await call('lyrics.search', { artist, title, duration: track?.duration || 0 }));
    } catch (e: any) {
      useStore.getState().toast('Online search failed: ' + (e.message || e), 'error');
      setResults([]);
    } finally {
      setBusy(false);
    }
  };

  const apply = async () => {
    const text = useSynced && pick.synced ? pick.synced : pick.plain || '';
    if (existing.trim() && existing.trim() !== text.trim()) {
      if (!(await confirmDialog('Replace lyrics', 'This file already has embedded lyrics. Replace them with the selected lyrics? (They are written to the file only when you press Save.)', 'Replace', true))) return;
    }
    setEdits({ ...edits, [key]: text.split('\n') });
  };

  return (
    <div className="lyrics-tab">
      <div className="lyrics-cols">
        <div>
          <h3>Embedded lyrics {edits[key] !== undefined && <em className="small warn">(changed — press Save)</em>}</h3>
          <textarea className="lyrics-edit" value={current} onChange={(e) => setEdits({ ...edits, [key]: e.target.value.split('\n') })} placeholder="No embedded lyrics. Type or paste here, or search online." />
          <p className="muted small">Synchronized lyrics use LRC timestamps, e.g. [01:23.45] line. Saved into the file's lyrics tag.</p>
        </div>
        <div>
          <h3>Search online (LRCLIB)</h3>
          <div className="row gap">
            <input value={artist} onChange={(e) => setArtist(e.target.value)} placeholder="Artist" />
            <input value={title} onChange={(e) => setTitle(e.target.value)} placeholder="Title" onKeyDown={(e) => e.key === 'Enter' && search()} />
            <button className="btn" onClick={search} disabled={busy || !title}>
              {busy ? <span className="spinner" /> : <Icon name="search" size={14} />} Search
            </button>
          </div>
          {results && results.length === 0 && <p className="muted">No results.</p>}
          <div className="lyr-results">
            {results?.map((r) => (
              <div key={r.id} className={'lyr-result' + (pick?.id === r.id ? ' on' : '')} onClick={() => setPick(r)}>
                <b>{r.title}</b>
                <small className="muted">
                  {r.artist} · {r.album} · {fmtTime(r.duration)} {r.synced ? '· synced' : r.plain ? '· plain' : r.instrumental ? '· instrumental' : ''}
                </small>
              </div>
            ))}
          </div>
          {pick && (
            <div className="lyr-preview">
              <div className="row gap">
                {pick.synced && (
                  <label className="inline-check">
                    <input type="checkbox" checked={useSynced} onChange={(e) => setUseSynced(e.target.checked)} /> Use synchronized version
                  </label>
                )}
                <span className="grow" />
                <button className="btn primary small" onClick={apply} disabled={!pick.synced && !pick.plain}>
                  Use these lyrics
                </button>
              </div>
              <pre>{(useSynced && pick.synced) || pick.plain || '(instrumental)'}</pre>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}

function FileInfo({ tracks, data }: { tracks: Track[]; data: any }) {
  return (
    <div className="file-info">
      {tracks.slice(0, 50).map((t) => {
        const f = data.files.find((x: any) => x.id === t.id);
        return (
          <dl key={t.id}>
            <dt>Path</dt>
            <dd>
              {t.path} <a onClick={() => bridge.reveal(t.path)}>show</a>
            </dd>
            <dt>Format</dt>
            <dd>
              {t.format.toUpperCase()} · {t.codec} · {t.samplerate} Hz · {t.bitdepth ? t.bitdepth + '-bit · ' : ''}
              {t.channels} ch · {t.bitrate} kbps
            </dd>
            <dt>Duration / size</dt>
            <dd>
              {fmtTime(t.duration)} · {fmtSize(t.size)}
            </dd>
            <dt>UUID</dt>
            <dd>{t.uuid || <span className="muted">none (identity follows the file)</span>}</dd>
            <dt>Pictures</dt>
            <dd>{f?.pictures?.length ?? 0}</dd>
          </dl>
        );
      })}
    </div>
  );
}
