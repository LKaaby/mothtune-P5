// "Find lyrics online" for several tracks: the tracks on the left, the lyrics
// that would be written for the selected one on the right (pick another
// match, switch synced/plain, or edit by hand). Nothing is written until
// Apply, and only for the ticked tracks.
import { useEffect, useMemo, useRef, useState } from 'react';
import { bridge, call, on } from '../lib/api';
import { useStore } from '../lib/store';
import { fetchTracks, Track } from '../lib/tracks';
import { fmtTime, plural } from '../lib/format';
import { Icon } from '../components/Icon';
import { confirmDialog, Segmented, showErrors } from '../components/ui';
import { Cover } from '../components/TrackView';
import { displayAlbum, displayMulti } from '../lib/meta';
import { trackMenu } from '../lib/actions';
import { RansomText } from '../theme/redline/RansomText';

type Status = 'idle' | 'has' | 'queued' | 'searching' | 'found' | 'review' | 'notfound' | 'error' | 'written';

interface Cand {
  id: number;
  title: string;
  artist: string;
  album: string;
  duration: number;
  plain: string | null;
  synced: string | null;
  instrumental: boolean;
  duration_diff: number;
  exact: boolean;
}

interface Entry {
  status: Status;
  cands: Cand[];
  /** Index of the chosen match in `cands`. */
  pick: number | null;
  /** Use the synchronized version of the chosen match. */
  synced: boolean;
  /** Exactly what Apply writes. */
  text: string;
  edited: boolean;
  include: boolean;
  /** Embedded lyrics (null = none, undefined = not loaded yet). */
  existing?: string | null;
  error?: string;
  artist?: string;
  title?: string;
}

const STATUS: Record<Status, { label: string; cls: string }> = {
  idle: { label: 'Not searched', cls: '' },
  has: { label: 'Has lyrics', cls: 'has' },
  queued: { label: 'Waiting', cls: '' },
  searching: { label: 'Searching…', cls: 'busy' },
  found: { label: 'Found', cls: 'ok' },
  review: { label: 'Check the match', cls: 'warn' },
  notfound: { label: 'Not found', cls: 'bad' },
  error: { label: 'Error', cls: 'bad' },
  written: { label: 'Applied', cls: 'done' },
};

const PARALLEL = 3;
const hasText = (c: Cand) => !!(c.synced?.trim() || c.plain?.trim());
const candText = (c: Cand | undefined, synced: boolean) => (!c ? '' : (synced && c.synced) || c.plain || c.synced || '');
const fits = (c: Cand) => c.duration_diff >= 999 || c.duration_diff <= 8;
const errText = (e: any) => String(e?.message || e).replace(/^Error invoking remote method 'engine': (Error: )?/, '');

type Filter = 'all' | 'apply' | 'review' | 'missing';

export function LyricsWindow() {
  const ui = useStore((s) => s.ui);
  const [ids, setIds] = useState<number[]>([]);
  const [tracks, setTracks] = useState<Record<number, Track>>({});
  const [entries, setEntries] = useState<Record<number, Entry>>({});
  const [sel, setSel] = useState<number | null>(null);
  const [filter, setFilter] = useState<Filter>('all');
  const [alsoExisting, setAlsoExisting] = useState(ui.lyricsAuto.overwrite);
  const [writing, setWriting] = useState<{ job: number; done: number; total: number } | null>(null);
  const queue = useRef<number[]>([]);
  const running = useRef(0);
  const gen = useRef(0);
  const listRef = useRef<HTMLDivElement>(null);
  const preferSynced = ui.lyricsAuto.preferSynced;

  const patch = (id: number, p: Partial<Entry> | ((e: Entry) => Partial<Entry>)) =>
    setEntries((prev) => (prev[id] ? { ...prev, [id]: { ...prev[id], ...(typeof p === 'function' ? p(prev[id]) : p) } } : prev));

  // ------------------------------------------------------------ searching
  async function search(id: number, terms?: { artist: string; title: string }) {
    const g = gen.current;
    patch(id, { status: 'searching', error: undefined });
    try {
      const r = await call('lyrics.candidates', { file_id: id, ...(terms || {}) });
      if (g !== gen.current) return;
      const cands: Cand[] = r.candidates || [];
      const first = cands.findIndex(hasText);
      const pick: number | null = r.best ?? (first >= 0 ? first : null);
      const status: Status = r.best != null ? 'found' : pick != null ? 'review' : 'notfound';
      patch(id, (e) => ({
        status,
        cands,
        pick,
        synced: preferSynced,
        text: pick != null ? candText(cands[pick], preferSynced) : '',
        edited: false,
        // a doubtful match (duration differs) waits for you to tick it
        include: status === 'found',
        existing: r.existing?.found ? r.existing.text : null,
        artist: r.artist,
        title: r.title,
        error: undefined,
        ...(e.edited && e.text.trim() ? { text: e.text, edited: true, include: e.include } : {}),
      }));
    } catch (err) {
      if (g === gen.current) patch(id, { status: 'error', error: errText(err) });
    }
  }

  function pump() {
    while (running.current < PARALLEL && queue.current.length) {
      const id = queue.current.shift()!;
      const g = gen.current;
      running.current++;
      search(id).finally(() => {
        if (g !== gen.current) return;
        running.current--;
        pump();
      });
    }
  }

  function enqueue(list: number[]) {
    const fresh = list.filter((id) => !queue.current.includes(id));
    if (!fresh.length) return;
    queue.current.push(...fresh);
    setEntries((prev) => {
      const n = { ...prev };
      for (const id of fresh) if (n[id]) n[id] = { ...n[id], status: 'queued' };
      return n;
    });
    pump();
  }

  function stop() {
    const waiting = queue.current;
    queue.current = [];
    setEntries((prev) => {
      const n = { ...prev };
      for (const id of waiting) if (n[id]?.status === 'queued') n[id] = { ...n[id], status: tracks[id]?.has_lyrics ? 'has' : 'idle' };
      return n;
    });
  }

  // ------------------------------------------------------------ loading
  async function load(list: number[]) {
    gen.current++;
    queue.current = [];
    running.current = 0;
    setIds(list);
    setSel(list[0] ?? null);
    setEntries({});
    const ts = await fetchTracks(list);
    const map: Record<number, Track> = {};
    for (const t of ts) map[t.id] = t;
    setTracks(map);
    const init: Record<number, Entry> = {};
    const todo: number[] = [];
    for (const id of list) {
      const has = !!map[id]?.has_lyrics;
      init[id] = { status: has && !alsoExisting ? 'has' : 'queued', cands: [], pick: null, synced: preferSynced, text: '', edited: false, include: false };
      if (!has || alsoExisting) todo.push(id);
    }
    setEntries(init);
    queue.current = todo;
    pump();
  }

  useEffect(() => {
    bridge.lyricsIds().then((l) => {
      if (l?.length) load(l);
    });
    return bridge.onLyricsLoad((d) => load(d.ids));
  }, []);

  // embedded lyrics of the selected track, for comparison
  useEffect(() => {
    if (sel == null || !entries[sel] || entries[sel].existing !== undefined) return;
    if (!tracks[sel]?.has_lyrics) return patch(sel, { existing: null });
    call('lyrics.get', { file_id: sel })
      .then((r) => patch(sel, { existing: r?.found ? r.text : null }))
      .catch(() => patch(sel, { existing: null }));
  }, [sel, entries[sel ?? -1]?.existing, tracks]);

  // ------------------------------------------------------------ writing
  const jobRef = useRef<number | null>(null);
  useEffect(() => {
    const a = on('lyrics.writeProgress', (d) => d.job === jobRef.current && setWriting({ job: d.job, done: d.done, total: d.total }));
    const b = on('lyrics.writeDone', (d) => {
      if (d.job !== jobRef.current) return;
      jobRef.current = null;
      setWriting(null);
      setEntries((prev) => {
        const n = { ...prev };
        for (const id of d.written as number[]) if (n[id]) n[id] = { ...n[id], status: 'written', include: false, existing: n[id].text, edited: false };
        for (const er of d.errors as { id: number; error: string }[]) if (n[er.id]) n[er.id] = { ...n[er.id], status: 'error', error: er.error };
        return n;
      });
      const st = useStore.getState();
      if (!d.failed) st.toast(`Lyrics written to ${plural(d.ok, 'file')}`, 'ok');
      else
        st.toast(`Lyrics: ${d.failed} of ${d.total} files could not be changed (originals untouched)`, 'error', {
          label: 'Details',
          run: () => showErrors('Lyrics', d.errors.map((x: any) => x.error)),
        });
    });
    return () => {
      a();
      b();
    };
  }, []);

  const toApply = ids.filter((id) => entries[id]?.include && entries[id].text.trim());

  async function apply() {
    if (!toApply.length) return;
    const replacing = toApply.filter((id) => (entries[id].existing ?? '').trim() || tracks[id]?.has_lyrics).length;
    if (replacing && ui.confirmDestructive) {
      const ok = await confirmDialog(
        'Replace lyrics',
        `${plural(replacing, 'track')} already ${replacing === 1 ? 'has' : 'have'} embedded lyrics, which will be replaced.\n\nWrite lyrics to ${plural(toApply.length, 'file')}?`,
        'Apply',
        true,
      );
      if (!ok) return;
    }
    try {
      const { job } = await call('lyrics.write', { items: toApply.map((id) => ({ file_id: id, text: entries[id].text })) });
      jobRef.current = job;
      setWriting({ job, done: 0, total: toApply.length });
    } catch (e) {
      useStore.getState().toast(errText(e), 'error');
    }
  }

  // ------------------------------------------------------------ view
  const count = (f: (e: Entry) => boolean) => ids.filter((id) => entries[id] && f(entries[id])).length;
  const counts = {
    found: count((e) => e.status === 'found'),
    review: count((e) => e.status === 'review'),
    missing: count((e) => e.status === 'notfound' || e.status === 'error'),
    pending: count((e) => e.status === 'queued' || e.status === 'searching'),
    has: count((e) => e.status === 'has'),
  };
  const shown = useMemo(
    () =>
      ids.filter((id) => {
        const e = entries[id];
        if (!e || filter === 'all') return true;
        if (filter === 'apply') return e.include;
        if (filter === 'review') return e.status === 'review';
        return e.status === 'notfound' || e.status === 'error';
      }),
    [ids, entries, filter],
  );

  const toggleAlso = (v: boolean) => {
    setAlsoExisting(v);
    const withLyrics = ids.filter((id) => tracks[id]?.has_lyrics);
    if (v) enqueue(withLyrics.filter((id) => entries[id]?.status === 'has'));
    else {
      queue.current = queue.current.filter((id) => !tracks[id]?.has_lyrics);
      setEntries((prev) => {
        const n = { ...prev };
        for (const id of withLyrics) if (n[id]?.status === 'queued') n[id] = { ...n[id], status: 'has' };
        return n;
      });
    }
  };

  const onKey = (e: React.KeyboardEvent) => {
    if ((e.target as HTMLElement).closest('input, textarea')) return;
    const i = sel == null ? -1 : shown.indexOf(sel);
    const go = (d: number) => {
      e.preventDefault();
      const n = shown[Math.max(0, Math.min(shown.length - 1, i + d))];
      if (n != null) {
        setSel(n);
        listRef.current?.querySelector(`[data-id="${n}"]`)?.scrollIntoView({ block: 'nearest' });
      }
    };
    if (e.key === 'ArrowDown') go(1);
    else if (e.key === 'ArrowUp') go(-1);
    else if (e.key === ' ' && sel != null && entries[sel]?.text.trim()) {
      e.preventDefault();
      patch(sel, (x) => ({ include: !x.include }));
    }
  };

  const allShownOn = shown.length > 0 && shown.every((id) => !entries[id]?.text.trim() || entries[id].include);
  const setAllShown = (on: boolean) =>
    setEntries((prev) => {
      const n = { ...prev };
      for (const id of shown) if (n[id] && n[id].text.trim()) n[id] = { ...n[id], include: on };
      return n;
    });

  if (!ids.length) {
    return (
      <div className="lw">
        <div className="lw-empty muted">No tracks selected.</div>
      </div>
    );
  }

  return (
    <div className="lw" onKeyDown={onKey}>
      <div className="lw-head">
        <div className="grow">
          <h1>
            <RansomText text="Find lyrics online" variant="hero" maxChars={24} />
          </h1>
          <p className="muted small">
            {plural(ids.length, 'track')} · {counts.found} found{counts.review ? ` · ${counts.review} to check` : ''}
            {counts.missing ? ` · ${counts.missing} not found` : ''}
            {counts.has ? ` · ${counts.has} already have lyrics` : ''}
            {counts.pending ? ` · searching ${ids.length - counts.pending - counts.has}/${ids.length - counts.has}` : ''}
          </p>
        </div>
        <Segmented
          value={filter}
          onChange={setFilter}
          options={[
            { value: 'all', label: 'All' },
            { value: 'apply', label: `To apply (${toApply.length})` },
            { value: 'review', label: `Check (${counts.review})` },
            { value: 'missing', label: `Not found (${counts.missing})` },
          ]}
        />
      </div>

      <div className="lw-body">
        <div className="lw-list glass-panel">
          <div className="lw-list-head">
            <label className="inline-check" title="Tick or untick every track shown">
              <input type="checkbox" checked={allShownOn} onChange={(e) => setAllShown(e.target.checked)} />
              <span>Apply</span>
            </label>
            <span className="grow" />
            <span className="muted small">{plural(shown.length, 'track')}</span>
          </div>
          <div className="lw-items" ref={listRef} tabIndex={0}>
            {shown.map((id) => {
              const t = tracks[id];
              const e = entries[id];
              const st = STATUS[e?.status ?? 'queued'];
              return (
                <div key={id} data-id={id} className={'lw-item' + (sel === id ? ' selected' : '')} onClick={() => setSel(id)} onContextMenu={(ev) => { ev.preventDefault(); trackMenu(ev, [id], { extra: [{ label: 'Show lyrics online in editor…', icon: 'edit', run: () => bridge.openEditor([id], 'lyrics') }] }); }}>
                  <input
                    type="checkbox"
                    checked={!!e?.include}
                    disabled={!e?.text.trim()}
                    onClick={(ev) => ev.stopPropagation()}
                    onChange={(ev) => patch(id, { include: ev.target.checked })}
                    title={e?.text.trim() ? 'Write these lyrics when you press Apply' : 'Nothing to apply yet'}
                  />
                  <Cover id={id} size={34} />
                  <div className="lw-item-text">
                    <div className="ellipsis">{t?.title || t?.filename || '…'}</div>
                    <div className="muted small ellipsis">{displayMulti(t?.artist) || 'Unknown artist'}</div>
                  </div>
                  <span className={'lw-chip ' + st.cls}>
                    {e?.status === 'searching' && <span className="spinner tiny" />}
                    {e?.status === 'found' ? (e.edited ? 'Edited' : e.cands[e.pick ?? -1]?.synced && e.synced ? 'Synced' : 'Plain') : e?.status === 'review' ? 'Check' : st.label}
                  </span>
                </div>
              );
            })}
          </div>
        </div>

        {sel != null && entries[sel] && tracks[sel] ? (
          <Detail
            key={sel}
            t={tracks[sel]}
            e={entries[sel]}
            patch={(p) => patch(sel, p)}
            search={(terms) => search(sel, terms)}
          />
        ) : (
          <div className="lw-detail glass-panel lw-empty muted">Select a track to see its lyrics.</div>
        )}
      </div>

      <div className="lw-foot">
        <label className="inline-check" title="Tracks that already have embedded lyrics are skipped unless this is on">
          <input type="checkbox" checked={alsoExisting} onChange={(e) => toggleAlso(e.target.checked)} />
          Also search tracks that already have lyrics
        </label>
        <span className="grow" />
        {counts.pending > 0 && (
          <>
            <span className="muted small">
              <span className="spinner tiny" /> Searching… {counts.pending} left
            </span>
            <button className="btn small ghost" onClick={stop}>
              Stop
            </button>
          </>
        )}
        {counts.pending === 0 && ids.some((id) => entries[id]?.status === 'idle') && (
          <button className="btn small ghost" onClick={() => enqueue(ids.filter((id) => entries[id]?.status === 'idle'))}>
            Continue searching
          </button>
        )}
        {writing ? (
          <span className="muted small">
            <span className="spinner tiny" /> Writing {writing.done}/{writing.total}…
          </span>
        ) : null}
        <button className="btn ghost" onClick={() => bridge.win('close')}>
          Close
        </button>
        <button className="btn primary" disabled={!toApply.length || !!writing} onClick={apply}>
          <Icon name="check" size={15} /> Apply to {plural(toApply.length, 'track')}
        </button>
      </div>
    </div>
  );
}

function Detail({ t, e, patch, search }: { t: Track; e: Entry; patch: (p: Partial<Entry>) => void; search: (terms?: { artist: string; title: string }) => void }) {
  const [artist, setArtist] = useState(e.artist ?? (t.artist || '').split(';')[0].trim());
  const [title, setTitle] = useState(e.title ?? (t.title || t.filename.replace(/\.[^.]+$/, '')));
  const [showExisting, setShowExisting] = useState(false);
  useEffect(() => {
    if (e.artist != null) setArtist(e.artist);
    if (e.title != null) setTitle(e.title);
  }, [e.artist, e.title]);
  const pick = e.pick != null ? e.cands[e.pick] : undefined;
  const busy = e.status === 'searching' || e.status === 'queued';

  const choose = (i: number) => {
    const c = e.cands[i];
    patch({ pick: i, text: candText(c, e.synced), edited: false, include: hasText(c) });
  };

  return (
    <div className="lw-detail glass-panel">
      <div className="lw-track" onContextMenu={(ev) => { ev.preventDefault(); trackMenu(ev, [t.id]); }}>
        <Cover id={t.id} size={64} />
        <div className="grow lw-track-text">
          <h2 className="ellipsis">{t.title || t.filename}</h2>
          <div className="muted ellipsis">{[displayMulti(t.artist), displayMulti(displayAlbum(t.album)), t.duration ? fmtTime(t.duration) : ''].filter(Boolean).join(' · ')}</div>
          <div className="muted small ellipsis" title={t.path}>
            {t.path}
          </div>
        </div>
        <span className={'lw-chip big ' + STATUS[e.status].cls}>{STATUS[e.status].label}</span>
      </div>

      <form
        className="lw-search"
        onSubmit={(ev) => {
          ev.preventDefault();
          search({ artist, title });
        }}
      >
        <input value={artist} onChange={(ev) => setArtist(ev.target.value)} placeholder="Artist" />
        <input value={title} onChange={(ev) => setTitle(ev.target.value)} placeholder="Title" />
        <button className="btn" type="submit" disabled={busy || !title.trim()}>
          {busy ? <span className="spinner tiny" /> : <Icon name="search" size={14} />} Search again
        </button>
      </form>

      {e.error && <p className="lw-error small">{e.error}</p>}
      {e.status === 'has' && (
        <p className="muted small">
          This track already has lyrics, so it was not searched.{' '}
          <a onClick={() => search()}>Search anyway</a>
        </p>
      )}
      {e.status === 'idle' && (
        <p className="muted small">
          Not searched yet. <a onClick={() => search()}>Search now</a>
        </p>
      )}
      {e.status === 'notfound' && <p className="muted small">LRCLIB has nothing for this track. Try a different spelling of the artist or title above, or type the lyrics below.</p>}
      {e.status === 'review' && <p className="lw-warn small">No match with the same length was found. Check that the lyrics below belong to this recording before ticking it.</p>}

      {e.cands.length > 0 && (
        <div className="lw-cands">
          {e.cands.map((c, i) => (
            <div key={c.id ?? i} className={'lw-cand' + (e.pick === i ? ' on' : '') + (hasText(c) ? '' : ' empty')} onClick={() => hasText(c) && choose(i)}>
              <span className="lw-radio" />
              <div className="grow lw-cand-text">
                <div className="ellipsis">
                  <b>{c.title}</b> <span className="muted">— {c.artist}</span>
                </div>
                <div className="muted small ellipsis">{c.album || 'Unknown album'}</div>
              </div>
              <span className={'lw-dur small' + (fits(c) ? '' : ' off')} title="Length of this recording (difference to your file)">
                {fmtTime(c.duration)}
                {c.duration_diff < 999 && c.duration_diff >= 1 ? ` · ${Math.round(c.duration_diff)}s off` : ''}
              </span>
              <span className="lw-badges">
                {c.exact && <span className="lw-badge">exact</span>}
                {c.synced && <span className="lw-badge accent">synced</span>}
                {c.plain && <span className="lw-badge">plain</span>}
                {c.instrumental && <span className="lw-badge">instrumental</span>}
              </span>
            </div>
          ))}
        </div>
      )}

      <div className="lw-editor-head">
        <h3>Lyrics to apply</h3>
        {e.edited && <em className="small lw-edited">edited</em>}
        <span className="grow" />
        {pick?.synced && pick?.plain && (
          <Segmented
            value={e.synced ? 'synced' : 'plain'}
            onChange={(v) => patch({ synced: v === 'synced', text: candText(pick, v === 'synced'), edited: false })}
            options={[
              { value: 'synced', label: 'Synced' },
              { value: 'plain', label: 'Plain' },
            ]}
          />
        )}
        {e.edited && pick && (
          <button className="btn small ghost" onClick={() => patch({ text: candText(pick, e.synced), edited: false })}>
            Revert
          </button>
        )}
        <label className="inline-check">
          <input type="checkbox" checked={e.include} disabled={!e.text.trim()} onChange={(ev) => patch({ include: ev.target.checked })} />
          Apply to this track
        </label>
      </div>
      <textarea
        className="lw-text"
        value={e.text}
        spellCheck={false}
        placeholder={busy ? 'Searching…' : 'No lyrics selected. Pick a match above, or type / paste lyrics here.'}
        onChange={(ev) => patch({ text: ev.target.value, edited: true, include: !!ev.target.value.trim() })}
      />
      {e.existing ? (
        <div className="lw-existing">
          <a className="small" onClick={() => setShowExisting(!showExisting)}>
            <Icon name={showExisting ? 'chevDown' : 'chev'} size={11} /> Current embedded lyrics (replaced when applied)
          </a>
          {showExisting && <pre>{e.existing}</pre>}
        </div>
      ) : null}
    </div>
  );
}
