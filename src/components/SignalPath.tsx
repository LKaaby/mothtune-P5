// Shows exactly what happens to the audio between the file and the speakers.
import { useEffect, useRef } from 'react';
import { useStore } from '../lib/store';
import { fmtRate } from '../lib/format';

export function SignalPath({ onClose }: { onClose: () => void }) {
  const p = useStore((s) => s.player);
  const cfg = useStore((s) => s.config);
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const h = (e: MouseEvent) => !ref.current?.contains(e.target as Node) && onClose();
    setTimeout(() => window.addEventListener('mousedown', h));
    return () => window.removeEventListener('mousedown', h);
  }, [onClose]);
  const sig = p?.signal || {};
  const src = sig.source;
  const steps: { label: string; detail?: string; alters: boolean }[] = [];
  if (src) {
    steps.push({
      label: `Source: ${src.codec?.toUpperCase()}`,
      detail: `${fmtRate(src.sample_rate)}${src.bits > 1 ? ` · ${src.bits}-bit` : src.bits === 1 ? ' · DSD' : ''} · ${src.channels} ch`,
      alters: false,
    });
    if (src.bits === 1) steps.push({ label: 'DSD converted to PCM', alters: true });
    if (src.channels > 2) steps.push({ label: 'Downmix to stereo', alters: true });
    if (src.sample_rate !== sig.out_rate) steps.push({ label: 'Resampling (SoX VHQ)', detail: `${fmtRate(src.sample_rate)} → ${fmtRate(sig.out_rate)}`, alters: true });
  }
  if (cfg?.replaygain_enabled) steps.push({ label: `ReplayGain (${cfg.replaygain_mode})`, alters: true });
  for (const d of sig.dsp || []) steps.push({ label: d, alters: true });
  if (cfg?.crossfade_enabled) steps.push({ label: `Crossfade ${cfg.crossfade_seconds}s (between tracks)`, alters: false });
  if (!sig.volume_100) steps.push({ label: 'Software volume', detail: `${Math.round((cfg?.muted ? 0 : cfg?.volume ?? 1) * 100)}%`, alters: true });
  steps.push({ label: `Output: ${sig.device || 'default device'}`, detail: `${fmtRate(sig.out_rate)} · 32-bit float · shared mode`, alters: false });
  const altered = steps.some((s) => s.alters);
  return (
    <div className="popover signal" ref={ref}>
      <h3>Signal path</h3>
      <ol>
        {steps.map((s, i) => (
          <li key={i} className={s.alters ? 'alters' : ''}>
            <span>{s.label}</span>
            {s.detail && <small>{s.detail}</small>}
          </li>
        ))}
      </ol>
      <p className={'sig-verdict' + (altered ? '' : ' clean')}>
        {altered
          ? 'The signal is processed before output.'
          : 'No processing in Mothtune. The operating system mixer may still resample in shared mode.'}
      </p>
    </div>
  );
}
