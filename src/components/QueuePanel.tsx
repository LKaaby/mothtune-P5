// Compact queue panel (popover above the playback bar). Uses the same queue
// as the full Queue page.
import { useEffect, useRef } from 'react';
import { call } from '../lib/api';
import { useStore } from '../lib/store';
import { useQueue, QueueList } from '../views/QueueView';
import { Icon } from './Icon';
import { queueMenu } from '../lib/actions';

export function QueuePanel({ onClose }: { onClose: () => void }) {
  const ref = useRef<HTMLDivElement>(null);
  const q = useQueue();
  useEffect(() => {
    const h = (e: MouseEvent) => {
      const t = e.target as HTMLElement;
      if (!ref.current?.contains(t) && !t.closest('.menu') && !t.closest('.playbar')) onClose();
    };
    window.addEventListener('mousedown', h);
    return () => window.removeEventListener('mousedown', h);
  }, [onClose]);
  return (
    <div
      className="popover queue-panel"
      ref={ref}
      onContextMenu={(e) => {
        if (e.defaultPrevented) return;
        if ((e.target as HTMLElement).closest('input, textarea, select')) return;
        queueMenu(e);
      }}
    >
      <div className="qp-head">
        <h3>Queue</h3>
        <div className="qp-actions">
          <button className="btn small ghost" onClick={() => call('queue.clearPlayed')} title="Remove tracks that already played">
            Clear played
          </button>
          <button className="btn small ghost" onClick={() => call('queue.clear')}>
            Clear
          </button>
          <button
            className="icon-btn small"
            title="Open full queue"
            onClick={() => {
              onClose();
              useStore.getState().navigate({ kind: 'queue' });
            }}
          >
            <Icon name="sidebar" size={15} />
          </button>
        </div>
      </div>
      {q && <QueueList q={q} compact />}
    </div>
  );
}
