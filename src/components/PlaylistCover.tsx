// A playlist's cover: its own image if one was set, otherwise a mosaic of the
// covers of up to four different albums in it.
import { useEffect, useState } from 'react';
import { artUrl, call, playlistCoverUrl } from '../lib/api';
import { useStore } from '../lib/store';
import { Icon } from './Icon';

const cache = new Map<string, Promise<any>>();

export function usePlaylistSummary(id: number) {
  const v = useStore((s) => s.libVersion);
  const [sum, setSum] = useState<any>(null);
  useEffect(() => {
    const k = `${id}:${v}`;
    if (!cache.has(k)) {
      if (cache.size > 400) cache.clear();
      cache.set(k, call('playlists.summary', { id }).catch(() => null));
    }
    let live = true;
    cache.get(k)!.then((s) => live && setSum(s));
    return () => {
      live = false;
    };
  }, [id, v]);
  return sum;
}

/** Without `size` the cover fills its container (grid cards). */
export function PlaylistCover({ p, size, iconSize: icon, className = '' }: { p: any; size?: number; iconSize?: number; className?: string }) {
  const sum = usePlaylistSummary(p.id);
  const [failed, setFailed] = useState(false);
  useEffect(() => setFailed(false), [p.cover]);
  const sample: number[] = sum?.sample ?? [];
  const style = size ? { width: size, height: size } : undefined;
  const iconSize = icon ?? (size ? Math.max(14, size * 0.4) : 34);
  if (p.cover && !failed)
    return (
      <div className={'cover pl-cover ' + className} style={style}>
        <img src={playlistCoverUrl(p)} draggable={false} decoding="async" onError={() => setFailed(true)} alt="" />
      </div>
    );
  if (sample.length >= 4)
    return (
      <div className={'cover pl-cover mosaic ' + className} style={style}>
        {sample.slice(0, 4).map((id) => (
          <img key={id} src={artUrl(id, 'thumb')} loading="lazy" decoding="async" draggable={false} alt="" onError={(e) => ((e.target as HTMLImageElement).style.visibility = 'hidden')} />
        ))}
      </div>
    );
  if (sample.length)
    return (
      <div className={'cover pl-cover ' + className} style={style}>
        <img src={artUrl(sample[0], 'thumb')} loading="lazy" decoding="async" draggable={false} alt="" onError={(e) => ((e.target as HTMLImageElement).style.visibility = 'hidden')} />
      </div>
    );
  return (
    <div className={'cover pl-cover ' + className} style={style}>
      <div className="cover-empty">
        <Icon name={p.kind === 'smart' ? 'smart' : 'playlist'} size={iconSize} />
      </div>
    </div>
  );
}
