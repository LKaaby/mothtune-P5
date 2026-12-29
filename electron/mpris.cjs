// Native MPRIS 2.2 integration for Linux desktops.
//
// Chromium's Media Session bridge is unreliable for a player whose audio comes
// from a separate process: it only publishes a session with a playing media
// element (the old silent-audio workaround made metadata/artwork/seek wrong),
// and it ties the seek bar to that element's timeline. Here we export the
// standard org.mpris.MediaPlayer2 service directly from the main process and
// drive the Rust engine. Metadata comes from tracks.get/art.get, so the
// desktop gets the real title/artist/album, cached cover art as a file:// URL,
// working controls and an accurate seekable position.
const dbus = require('dbus-next');
const { pathToFileURL } = require('url');

const { Interface, ACCESS_READ, ACCESS_READWRITE } = dbus.interface;
const { Variant } = dbus;

const ROOT_IFACE = 'org.mpris.MediaPlayer2';
const PLAYER_IFACE = 'org.mpris.MediaPlayer2.Player';
const OBJECT_PATH = '/org/mpris/MediaPlayer2';
const BASE_BUS_NAME = 'org.mpris.MediaPlayer2.mothtune';
const TRACK_PREFIX = '/org/mothtune/player/track/';

function splitValues(v) {
  if (!v) return [];
  return String(v)
    .split(';')
    .map((s) => s.trim())
    .filter(Boolean);
}

function titleOf(row) {
  if (!row) return '';
  if (row.title) return row.title;
  const n = row.filename || '';
  const i = n.lastIndexOf('.');
  return i > 0 ? n.slice(0, i) : n;
}

// Mothtune can keep a track's permanent id in the album tag (Settings -> Track
// identity); it is not an album name and must not be shown by system players.
const UUID_RE = /^\{?[0-9a-f]{8}-?([0-9a-f]{4}-?){3}[0-9a-f]{12}\}?$/i;
function albumOf(row) {
  const album = row && row.album ? String(row.album).trim() : '';
  return album && !UUID_RE.test(album) ? album : '';
}

function clamp(v, lo, hi) {
  return Math.max(lo, Math.min(hi, v));
}

class RootInterface extends Interface {
  constructor(owner) {
    super(ROOT_IFACE);
    this.owner = owner;
  }
  get CanQuit() {
    return true;
  }
  get CanRaise() {
    return true;
  }
  get HasTrackList() {
    return false;
  }
  get Identity() {
    return 'Mothtune';
  }
  get DesktopEntry() {
    return 'mothtune';
  }
  get SupportedUriSchemes() {
    return ['file'];
  }
  get SupportedMimeTypes() {
    return ['audio/flac', 'audio/x-flac', 'audio/mpeg', 'audio/mp4', 'audio/aac', 'audio/ogg', 'audio/opus', 'audio/wav', 'audio/x-wav', 'audio/aiff', 'audio/x-aiff'];
  }
  Raise() {
    this.owner.raiseWindow();
  }
  Quit() {
    this.owner.quit();
  }
}

RootInterface.configureMembers({
  properties: {
    CanQuit: { signature: 'b', access: ACCESS_READ },
    CanRaise: { signature: 'b', access: ACCESS_READ },
    HasTrackList: { signature: 'b', access: ACCESS_READ },
    Identity: { signature: 's', access: ACCESS_READ },
    DesktopEntry: { signature: 's', access: ACCESS_READ },
    SupportedUriSchemes: { signature: 'as', access: ACCESS_READ },
    SupportedMimeTypes: { signature: 'as', access: ACCESS_READ },
  },
  methods: {
    Raise: { inSignature: '', outSignature: '' },
    Quit: { inSignature: '', outSignature: '' },
  },
});

class PlayerInterface extends Interface {
  constructor(owner) {
    super(PLAYER_IFACE);
    this.owner = owner;
  }
  get PlaybackStatus() {
    return this.owner.playbackStatus();
  }
  get LoopStatus() {
    return this.owner.loopStatus();
  }
  set LoopStatus(v) {
    this.owner.setLoopStatus(v);
  }
  get Rate() {
    return 1.0;
  }
  set Rate(_v) {
    // Playback speed is not implemented yet; keep the rate at 1.0.
  }
  get Shuffle() {
    return !!(this.owner.state && this.owner.state.shuffle);
  }
  set Shuffle(v) {
    this.owner.setShuffle(!!v);
  }
  get Metadata() {
    return this.owner.metadata();
  }
  get Volume() {
    return this.owner.volume();
  }
  set Volume(v) {
    this.owner.setVolume(v);
  }
  get Position() {
    return this.owner.positionUs();
  }
  get MinimumRate() {
    return 1.0;
  }
  get MaximumRate() {
    return 1.0;
  }
  get CanGoNext() {
    return true;
  }
  get CanGoPrevious() {
    return true;
  }
  get CanPlay() {
    return true;
  }
  get CanPause() {
    return true;
  }
  get CanSeek() {
    return this.owner.canSeek();
  }
  get CanControl() {
    return true;
  }
  Next() {
    this.owner.control('player.next');
  }
  Previous() {
    this.owner.control('player.prev');
  }
  Pause() {
    this.owner.control('player.pause');
  }
  PlayPause() {
    this.owner.control('player.toggle');
  }
  Stop() {
    this.owner.control('player.stop');
  }
  Play() {
    this.owner.control('player.play');
  }
  Seek(offset) {
    this.owner.seekRelative(offset);
  }
  SetPosition(trackId, position) {
    this.owner.setPosition(trackId, position);
  }
  OpenUri(_uri) {
    // Opening arbitrary URIs is intentionally unsupported.
  }
  Seeked(position) {
    return position;
  }
}

PlayerInterface.configureMembers({
  properties: {
    PlaybackStatus: { signature: 's', access: ACCESS_READ },
    LoopStatus: { signature: 's', access: ACCESS_READWRITE },
    Rate: { signature: 'd', access: ACCESS_READWRITE },
    Shuffle: { signature: 'b', access: ACCESS_READWRITE },
    Metadata: { signature: 'a{sv}', access: ACCESS_READ },
    Volume: { signature: 'd', access: ACCESS_READWRITE },
    Position: { signature: 'x', access: ACCESS_READ },
    MinimumRate: { signature: 'd', access: ACCESS_READ },
    MaximumRate: { signature: 'd', access: ACCESS_READ },
    CanGoNext: { signature: 'b', access: ACCESS_READ },
    CanGoPrevious: { signature: 'b', access: ACCESS_READ },
    CanPlay: { signature: 'b', access: ACCESS_READ },
    CanPause: { signature: 'b', access: ACCESS_READ },
    CanSeek: { signature: 'b', access: ACCESS_READ },
    CanControl: { signature: 'b', access: ACCESS_READ },
  },
  methods: {
    Next: { inSignature: '', outSignature: '' },
    Previous: { inSignature: '', outSignature: '' },
    Pause: { inSignature: '', outSignature: '' },
    PlayPause: { inSignature: '', outSignature: '' },
    Stop: { inSignature: '', outSignature: '' },
    Play: { inSignature: '', outSignature: '' },
    Seek: { inSignature: 'x', outSignature: '' },
    SetPosition: { inSignature: 'ox', outSignature: '' },
    OpenUri: { inSignature: 's', outSignature: '' },
  },
  signals: {
    Seeked: { signature: 'x' },
  },
});

class MprisService {
  constructor({ call, onEngineEvent, raiseWindow, quit }) {
    this.call = call;
    this.onEngineEvent = onEngineEvent;
    this.raiseWindow = raiseWindow;
    this.quit = quit;

    this.bus = null;
    this.rootIface = null;
    this.playerIface = null;
    this.offEngine = null;
    this.stopped = false;
    this.exported = false;

    this.state = null; // latest engine player.state
    this.trackId = null; // file_id the metadata/track row belongs to
    this.trackRow = null;
    this.artUrl = '';
    this.trackToken = 0;
    this.positionBase = 0; // seconds
    this.positionAt = Date.now();
    this.ownSeekAt = 0; // when localSeek last announced a position itself
    this.config = null; // latest config.changed / config.set response
    this.lastProps = new Map();
  }

  start() {
    this.offEngine = this.onEngineEvent((event, data) => this.onEngineEventInner(event, data));
    this.connect().catch((err) => console.error('[mpris] failed to start:', err.message || err));
  }

  async connect() {
    const bus = dbus.sessionBus();
    this.bus = bus;
    bus.on('error', (err) => {
      if (!this.stopped) console.error('[mpris] session bus error:', err.message || err);
    });
    // Export the object before taking the well-known name. Desktop players
    // such as KDE's libkmpris query /org/mpris/MediaPlayer2 immediately when
    // the name appears; if the object is not exported yet their initial fetch
    // fails and the player never shows up in widgets.
    this.rootIface = new RootInterface(this);
    this.playerIface = new PlayerInterface(this);
    bus.export(OBJECT_PATH, this.rootIface);
    bus.export(OBJECT_PATH, this.playerIface);
    this.exported = true;
    let reply;
    try {
      reply = await bus.requestName(BASE_BUS_NAME);
    } catch (err) {
      if (!this.stopped) console.error('[mpris] requestName failed:', err.message || err);
      return;
    }
    if (this.stopped) return;
    if (reply !== dbus.RequestNameReply.PRIMARY_OWNER) {
      try {
        await bus.requestName(`${BASE_BUS_NAME}.instance${process.pid}`);
      } catch {}
    }
    if (this.stopped) return;
    // Establish a baseline so only real changes produce PropertiesChanged.
    this.snapshotProps();
    // The engine may have become ready before the connection completed.
    this.control('player.state', true);
  }

  stop() {
    if (this.stopped) return;
    this.stopped = true;
    try {
      if (this.offEngine) this.offEngine();
    } catch {}
    this.offEngine = null;
    try {
      if (this.bus) {
        if (this.rootIface) this.bus.unexport(OBJECT_PATH, this.rootIface);
        if (this.playerIface) this.bus.unexport(OBJECT_PATH, this.playerIface);
        this.bus.disconnect();
      }
    } catch {}
    this.exported = false;
    this.playerIface = null;
    this.rootIface = null;
    this.bus = null;
  }

  // ---------------------------------------------------------------- engine

  onEngineEventInner(event, data) {
    if (this.stopped) return;
    if (event === 'ready') {
      this.control('player.state', true);
    } else if (event === 'player.state') {
      this.applyState(data);
    } else if (event === 'config.changed') {
      this.config = data || null;
      if (this.state && data) {
        this.state = { ...this.state, volume: data.volume, muted: data.muted };
      }
      this.publish();
    } else if (event === 'tracks.changed') {
      const id = this.state && this.state.file_id;
      if (id != null && (!data || !Array.isArray(data.ids) || data.ids.includes(id))) {
        // Tags or artwork were edited: reload this track's metadata.
        this.loadTrack(id, false);
      }
    }
  }

  control(method, params) {
    let p;
    try {
      p = this.call(method, params);
    } catch {}
    if (p && typeof p.then === 'function') {
      p.then((res) => {
        if ((method === 'player.state' || method === 'queue.setMode') && res) this.applyState(res);
      }).catch(() => {});
    }
    return p;
  }

  applyState(st) {
    if (!st || this.stopped) return;
    // A jump within the same track (seek in Mothtune's own window, repeat
    // track): desktops only move their seek bar when they get Seeked.
    const same = this.state && st.file_id != null && st.file_id === this.state.file_id;
    const jumped = same && Math.abs((Number(st.position) || 0) - this.positionSeconds()) > 1 && Date.now() - this.ownSeekAt > 1000;
    this.state = st;
    // Engine events and fresh RPC responses both carry a sampled position.
    this.positionBase = Number(st.position) || 0;
    this.positionAt = Date.now();

    if (st.file_id !== this.trackId) {
      this.trackId = st.file_id ?? null;
      this.loadTrack(this.trackId, true);
    }
    this.publish();
    if (jumped) this.announceSeek();
  }

  loadTrack(fileId, reset) {
    const token = ++this.trackToken;
    if (reset) {
      this.trackRow = null;
      this.artUrl = '';
    }
    if (fileId == null) {
      this.trackRow = null;
      this.artUrl = '';
      this.publish();
      return;
    }
    // Load the tags and artwork independently. Artwork extraction can be slow
    // on an uncached file; it must never hold back the title/artist metadata.
    this.call('tracks.get', { ids: [fileId] })
      .then((rows) => {
        if (this.stopped || token !== this.trackToken) return;
        this.trackRow = Array.isArray(rows) && rows[0] ? rows[0] : null;
        this.publish();
      })
      .catch(() => {
        if (this.stopped || token !== this.trackToken) return;
        this.trackRow = null;
        this.publish();
      });
    this.call('art.get', { file_id: fileId, kind: 'full' })
      .then((art) => {
        if (this.stopped || token !== this.trackToken) return;
        let artUrl = '';
        if (art && art.path) {
          try {
            artUrl = pathToFileURL(art.path).href;
          } catch {}
        }
        this.artUrl = artUrl;
        this.publish();
      })
      .catch(() => {
        if (this.stopped || token !== this.trackToken) return;
        this.artUrl = '';
        this.publish();
      });
  }

  // -------------------------------------------------------------- MPRIS API

  playbackStatus() {
    const st = this.state;
    if (!st || st.file_id == null) return 'Stopped';
    return st.playing ? 'Playing' : 'Paused';
  }

  loopStatus() {
    const r = this.state && this.state.repeat;
    if (r === 'track') return 'Track';
    if (r === 'queue') return 'Playlist';
    return 'None';
  }

  volume() {
    const st = this.state;
    if (st) return st.muted ? 0 : clamp(Number(st.volume) || 0, 0, 1);
    if (this.config) return this.config.muted ? 0 : clamp(Number(this.config.volume) || 0, 0, 1);
    return 0;
  }

  canSeek() {
    const st = this.state;
    if (!st || st.file_id == null) return false;
    const dur = this.durationSeconds();
    return dur > 0;
  }

  durationSeconds() {
    const st = this.state;
    if (!st || st.file_id == null) return 0;
    const row = this.trackRow && this.trackRow.id === st.file_id ? this.trackRow : null;
    return Number(st.duration) || Number(row && row.duration) || 0;
  }

  positionSeconds() {
    const st = this.state;
    if (!st || st.file_id == null) return 0;
    let pos = this.positionBase;
    if (st.playing && !st.paused) pos += (Date.now() - this.positionAt) / 1000;
    const dur = this.durationSeconds();
    if (dur > 0) pos = Math.min(pos, dur);
    return Math.max(0, pos);
  }

  positionUs() {
    return BigInt(Math.round(this.positionSeconds() * 1_000_000));
  }

  metadata() {
    const st = this.state;
    if (!st || st.file_id == null) return {};
    const id = st.file_id;
    const row = this.trackRow && this.trackRow.id === id ? this.trackRow : null;
    const m = { 'mpris:trackid': new Variant('o', TRACK_PREFIX + id) };
    const dur = this.durationSeconds();
    if (dur > 0) m['mpris:length'] = new Variant('x', BigInt(Math.round(dur * 1_000_000)));
    if (this.artUrl) m['mpris:artUrl'] = new Variant('s', this.artUrl);
    if (row) {
      const title = titleOf(row);
      if (title) m['xesam:title'] = new Variant('s', title);
      const artists = splitValues(row.artist);
      if (artists.length) m['xesam:artist'] = new Variant('as', artists);
      const album = albumOf(row);
      if (album) m['xesam:album'] = new Variant('s', album);
      const albumArtists = splitValues(row.albumartist);
      if (albumArtists.length) m['xesam:albumArtist'] = new Variant('as', albumArtists);
      const genres = splitValues(row.genre);
      if (genres.length) m['xesam:genre'] = new Variant('as', genres);
      if (row.tracknumber != null) m['xesam:trackNumber'] = new Variant('i', Number(row.tracknumber));
      if (row.discnumber != null) m['xesam:discNumber'] = new Variant('i', Number(row.discnumber));
      const composers = splitValues(row.composer);
      if (composers.length) m['xesam:composer'] = new Variant('as', composers);
      const date = row.date || (row.year ? String(row.year) : '');
      if (date) m['xesam:contentCreated'] = new Variant('s', date);
      if (row.path) {
        try {
          m['xesam:url'] = new Variant('s', pathToFileURL(row.path).href);
        } catch {}
      }
    }
    return m;
  }

  propValues() {
    const meta = this.metadata();
    return {
      PlaybackStatus: this.playbackStatus(),
      LoopStatus: this.loopStatus(),
      Rate: 1.0,
      Shuffle: !!(this.state && this.state.shuffle),
      Metadata: meta,
      Volume: this.volume(),
      CanGoNext: true,
      CanGoPrevious: true,
      CanPlay: true,
      CanPause: true,
      CanSeek: this.canSeek(),
      CanControl: true,
    };
  }

  propKey(name, value) {
    if (name === 'Metadata') {
      const parts = [];
      for (const k of Object.keys(value).sort()) {
        const v = value[k];
        parts.push([k, v.signature, typeof v.value === 'bigint' ? v.value.toString() : v.value]);
      }
      return JSON.stringify(parts);
    }
    return JSON.stringify(value);
  }

  snapshotProps() {
    this.lastProps.clear();
    const vals = this.propValues();
    for (const [k, v] of Object.entries(vals)) this.lastProps.set(k, this.propKey(k, v));
  }

  publish() {
    if (!this.exported || !this.playerIface) return;
    const vals = this.propValues();
    const changed = {};
    for (const [k, v] of Object.entries(vals)) {
      const key = this.propKey(k, v);
      const old = this.lastProps.get(k);
      if (old === undefined) {
        this.lastProps.set(k, key);
        continue; // baseline key; do not announce on first sight
      }
      if (old !== key) {
        this.lastProps.set(k, key);
        changed[k] = v;
      }
    }
    if (Object.keys(changed).length) {
      try {
        Interface.emitPropertiesChanged(this.playerIface, changed, []);
      } catch (err) {
        console.error('[mpris] PropertiesChanged failed:', err.message || err);
      }
    }
  }

  setLoopStatus(v) {
    const map = { None: 'off', Track: 'track', Playlist: 'queue' };
    if (!(v in map)) return;
    if (this.state) this.state = { ...this.state, repeat: map[v] };
    this.publish();
    this.call('queue.setMode', { repeat: map[v] }).then((st) => {
      if (st) this.applyState(st);
    }).catch(() => {});
  }

  setShuffle(v) {
    if (this.state) this.state = { ...this.state, shuffle: !!v };
    this.publish();
    this.call('queue.setMode', { shuffle: !!v }).then((st) => {
      if (st) this.applyState(st);
    }).catch(() => {});
  }

  setVolume(v) {
    let vol = Number(v);
    if (!Number.isFinite(vol)) return;
    vol = clamp(vol, 0, 1);
    if (this.state) this.state = { ...this.state, volume: vol, muted: false };
    if (this.config) this.config = { ...this.config, volume: vol, muted: false };
    this.publish();
    this.call('config.set', { volume: vol, muted: false }).then((cfg) => {
      if (cfg) {
        this.config = cfg;
        if (this.state) this.state = { ...this.state, volume: cfg.volume, muted: cfg.muted };
        this.publish();
      }
    }).catch(() => {});
  }

  seekRelative(offset) {
    const st = this.state;
    if (!st || st.file_id == null) return;
    const delta = Number(offset) / 1_000_000;
    if (!Number.isFinite(delta)) return;
    let target = this.positionSeconds() + delta;
    const dur = this.durationSeconds();
    if (dur > 0) target = Math.min(target, dur);
    target = Math.max(0, target);
    this.localSeek(target);
  }

  setPosition(trackId, position) {
    const st = this.state;
    if (!st || st.file_id == null) return;
    if (String(trackId) !== TRACK_PREFIX + st.file_id) return;
    let target = Number(position) / 1_000_000;
    if (!Number.isFinite(target)) return;
    const dur = this.durationSeconds();
    if (dur > 0) target = Math.min(target, dur);
    target = Math.max(0, target);
    this.localSeek(target);
  }

  localSeek(target) {
    this.positionBase = target;
    this.positionAt = Date.now();
    this.ownSeekAt = this.positionAt;
    if (this.state) this.state = { ...this.state, position: target };
    this.announceSeek();
    this.call('player.seek', { position: target }).catch(() => {});
  }

  announceSeek() {
    if (!this.playerIface) return;
    try {
      this.playerIface.Seeked(this.positionUs());
    } catch {}
  }
}

function startMpris(opts) {
  const svc = new MprisService(opts);
  svc.start();
  return svc;
}

module.exports = { startMpris };
