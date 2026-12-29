// Full-window blurred artwork background (Eole-style).
//
// The engine pre-blurs a tiny copy of the cover once per track; here it is
// scaled to cover the whole window (sidebars, content, playback bar) with an
// extra GPU blur. Two layers crossfade on track change. Nothing is re-blurred
// while scrolling, so the effect costs nothing during interaction.
import { useEffect, useRef, useState } from 'react';
import { artUrl, call } from '../lib/api';
import { useStore } from '../lib/store';

interface Layer {
  key: number;
  url: string | null;
  lum: number;
}

let layerKey = 1;

export function Backdrop() {
  const fileId = useStore((s) => s.player?.file_id ?? null);
  const ui = useStore((s) => s.ui);
  const libVersion = useStore((s) => s.libVersion);
  const [layers, setLayers] = useState<Layer[]>([]);
  const lastId = useRef<number | null | undefined>(undefined);

  useEffect(() => {
    let cancelled = false;
    async function load() {
      if (fileId == null) {
        push(null, 0.3);
        useStore.setState({ accent: null });
        return;
      }
      try {
        const r = await call('art.get', { file_id: fileId, kind: 'bg' });
        if (cancelled) return;
        if (!r) {
          push(null, 0.3);
          useStore.setState({ accent: null });
          return;
        }
        const url = artUrl(fileId, 'bg') + '?p=' + encodeURIComponent(r.path);
        // preload before crossfading so the transition is never a flash
        const img = new Image();
        img.src = url;
        await img.decode().catch(() => {});
        if (cancelled) return;
        push(url, r.meta?.luminance ?? 0.3);
        useStore.setState({ accent: r.meta?.accent ?? null });
      } catch {
        push(null, 0.3);
      }
    }
    function push(url: string | null, lum: number) {
      setLayers((ls) => {
        const top = ls[ls.length - 1];
        if (top && top.url === url) return ls;
        return [...ls.slice(-1), { key: layerKey++, url, lum }];
      });
    }
    lastId.current = fileId;
    load();
    return () => {
      cancelled = true;
    };
  }, [fileId, libVersion]);

  // accent colour as CSS variables (used for highlights across the app)
  const accent = useStore((s) => s.accent);
  useEffect(() => {
    const root = document.documentElement;
    const custom = /^#[0-9a-f]{6}$/i.test(ui.customAccent) ? [1, 3, 5].map((i) => parseInt(ui.customAccent.slice(i, i + 2), 16)) : null;
    const rgb = accent && ui.accentFromArt ? lighten(accent) : custom;
    if (rgb) {
      const [r, g, b] = rgb;
      root.style.setProperty('--accent', `rgb(${r}, ${g}, ${b})`);
      root.style.setProperty('--accent-rgb', `${r}, ${g}, ${b}`);
    } else {
      root.style.removeProperty('--accent');
      root.style.removeProperty('--accent-rgb');
    }
  }, [accent, ui.accentFromArt, ui.customAccent]);

  const tint = Math.max(0, Math.min(1, ui.windowOpacity ?? 0.4));
  if (ui.windowTransparent) {
    // The window itself is transparent: just tint the desktop behind it.
    return <div className="backdrop transparent" style={{ background: `rgba(11, 11, 16, ${tint})` }} aria-hidden />;
  }
  const artOn = ui.artBackground !== false;

  return (
    <div className={'backdrop' + (ui.backgroundMotion && ui.motion ? ' drift' : '')} aria-hidden>
      <div className="backdrop-fallback" />
      {artOn &&
        layers.map((l, i) => (
          <div
            key={l.key}
            className={'backdrop-layer' + (i === layers.length - 1 ? ' in' : ' out')}
            style={{
              backgroundImage: l.url ? `url("${l.url}")` : undefined,
              filter: `blur(${ui.blur}px) saturate(1.35)`,
            }}
            onTransitionEnd={() => {
              if (i < layers.length - 1) setLayers((ls) => ls.filter((x) => x.key !== l.key));
            }}
          />
        ))}
      <div
        className="backdrop-overlay"
        style={{ opacity: Math.min(0.92, 0.38 + ui.overlay * 0.5 + (layers[layers.length - 1]?.lum ?? 0.3) * 0.32) }}
      />
      <div className="backdrop-vignette" />
    </div>
  );
}

/** Keep the accent readable on a dark background. */
function lighten([r, g, b]: [number, number, number]): [number, number, number] {
  const l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
  if (l >= 150) return [r, g, b];
  const k = (150 - l) / 255;
  return [r + (255 - r) * k, g + (255 - g) * k, b + (255 - b) * k].map((x) => Math.round(Math.min(255, x))) as [number, number, number];
}
