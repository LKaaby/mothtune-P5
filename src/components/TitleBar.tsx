import { useEffect, useState } from 'react';
import { bridge } from '../lib/api';
import { useStore } from '../lib/store';
import { Icon } from './Icon';
import { openMenu } from './ui';

export function TitleBar({ title, minimal }: { title?: string; minimal?: boolean }) {
  const [max, setMax] = useState(false);
  const back = useStore((s) => s.back.length);
  const fwd = useStore((s) => s.forward.length);
  const scan = useStore((s) => s.scan);
  useEffect(() => {
    bridge.win('state').then((s) => setMax(!!s?.maximized));
    return bridge.onWindowState((s) => setMax(s.maximized));
  }, []);
  return (
    <header
      className="titlebar"
      onDoubleClick={(e) => e.target === e.currentTarget && bridge.win('maximize')}
      onContextMenu={(e) => {
        if (e.defaultPrevented) return;
        openMenu(e, [
          { label: 'Back', icon: 'back', disabled: !back, run: () => useStore.getState().goBack() },
          { label: 'Forward', icon: 'forward', disabled: !fwd, run: () => useStore.getState().goForward() },
          { separator: true },
          { label: 'Minimize', icon: 'min', run: () => bridge.win('minimize') },
          { label: max ? 'Restore' : 'Maximize', icon: max ? 'restore' : 'max', run: () => bridge.win('maximize') },
          { separator: true },
          { label: 'Close', icon: 'close', danger: true, run: () => bridge.win('close') },
        ]);
      }}
    >
      <div className="brand">
        <svg width="20" height="20" viewBox="0 0 32 32" aria-hidden>
          <rect width="32" height="32" rx="9" fill="#111114" />
          <g id="wing">
            <path d="M17 19c2 0 6 .2 7 2 .6 3-1.6 6-4 5.5-2-.6-3-3.5-3-6z" fill="#77777f" />
            <path d="M17 14c2-5 8-8 13-7 1 5-1.5 11-7 12.5-3 .6-5-.5-6-2z" fill="#b4b4bb" />
            <circle cx="24" cy="13" r="3.6" fill="#0b0b0d" />
            <circle cx="24" cy="13" r="1.3" fill="#e4e4e8" />
          </g>
          <use href="#wing" transform="matrix(-1 0 0 1 32 0)" />
          <path d="M16 11.5c1.5 2 1.5 9 0 13-1.5-4-1.5-11 0-13z" fill="#e4e4e8" />
        </svg>
        <span>{title ?? 'Mothtune'}</span>
      </div>
      {!minimal && (
        <div className="nav-arrows no-drag">
          <button className="icon-btn" disabled={!back} onClick={() => useStore.getState().goBack()} title="Back">
            <Icon name="back" size={16} />
          </button>
          <button className="icon-btn" disabled={!fwd} onClick={() => useStore.getState().goForward()} title="Forward">
            <Icon name="forward" size={16} />
          </button>
        </div>
      )}
      <div className="drag-space" />
      {scan && (
        <div className="scan-pill no-drag" title="Scanning library">
          <span className="spinner" />
          {scan.phase === 'reading' && scan.total ? `Reading ${scan.done.toLocaleString()} / ${scan.total.toLocaleString()}` : 'Checking library…'}
        </div>
      )}
      <div className="win-controls no-drag">
        <button className="win-btn" onClick={() => bridge.win('minimize')} title="Minimize" aria-label="Minimize">
          <Icon name="min" size={14} />
        </button>
        <button className="win-btn" onClick={() => bridge.win('maximize')} title={max ? 'Restore' : 'Maximize'} aria-label="Maximize">
          <Icon name={max ? 'restore' : 'max'} size={13} />
        </button>
        <button className="win-btn close" onClick={() => bridge.win('close')} title="Close" aria-label="Close">
          <Icon name="close" size={14} />
        </button>
      </div>
    </header>
  );
}
