import { useEffect, useState } from 'react';
import { call, on } from '../lib/api';
import { useStore } from '../lib/store';
import { Icon } from './Icon';

export interface SyncStatus {
  device: { id: string; name: string };
  last: { at: number; report: { devices: string[]; warnings: string[] } } | null;
  auto: boolean;
  configured: boolean;
  signed_in: boolean;
  signing_in: boolean;
  running: boolean;
  error: string | null;
}

/** Quick "Sync now" button: runs cloud sync, or opens the setup in Settings when it is not ready. */
export function CloudSyncButton() {
  const [st, setSt] = useState<SyncStatus | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let alive = true;
    const load = () =>
      call<SyncStatus>('sync.status')
        .then((s) => {
          if (alive) setSt(s);
        })
        .catch(() => {});
    load();
    const off = on('sync.changed', load);
    return () => {
      alive = false;
      off();
    };
  }, []);

  if (!st) return null;
  const ready = st.configured && st.signed_in;
  const running = busy || st.running;
  const click = async () => {
    if (!ready) {
      useStore.getState().navigate({ kind: 'settings', section: 'stats' });
      if (!st.configured || !st.signed_in) useStore.getState().toast('Set up Google Drive under Settings → Play counts & sync', 'info');
      return;
    }
    setBusy(true);
    try {
      const r = await call<{ devices?: string[]; warnings?: string[] }>('sync.now');
      const devices = r?.devices || [];
      const warnings = r?.warnings || [];
      if (warnings.length) {
        useStore
          .getState()
          .toast(`Cloud sync finished with ${warnings.length} warning${warnings.length === 1 ? '' : 's'}: ${warnings[0]}${warnings.length > 1 ? '…' : ''}`, 'info');
      } else {
        useStore
          .getState()
          .toast(devices.length ? `Cloud sync done — with ${devices.join(', ')}` : 'Cloud sync done — no other devices yet', 'ok');
      }
    } catch (e: any) {
      useStore.getState().toast('Cloud sync failed: ' + String(e?.message || e), 'error');
    } finally {
      setBusy(false);
    }
  };

  const title = !ready
    ? 'Set up cloud sync in Settings'
    : st.last
      ? `Last sync: ${new Date(st.last.at).toLocaleString()}`
      : 'Sync play counts, ratings and playlists through Google Drive';
  return (
    <button className="btn ghost" onClick={click} disabled={running} title={title}>
      <Icon name="refresh" size={15} /> {running ? 'Syncing…' : ready ? 'Sync now' : 'Cloud sync'}
    </button>
  );
}
