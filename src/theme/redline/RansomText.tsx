// Ransom-note lettering for hero titles (Redline theme only).
// Outside the Redline theme both components render plain text, so pages can
// use them unconditionally and the original look stays byte-for-byte the same.
import { useStore } from '../../lib/store';

// Tile colour patterns from the Redline mockup. Tile colour is picked from the
// pattern by letter position (spaces are skipped), so a title always looks the
// same no matter how often it re-renders.
const WORDMARK_COLORS = ['w', 'r', 'k', 'w', 'y', 'k', 'w', 'r', 'y', 'k', 'w', 'r'];
const HERO_COLORS = ['w', 'r', 'k', 'w', 'y', 'k', 'w', 'r', 'y', 'w', 'k', 'r', 'w', 'y', 'k', 'w'];
const NOW_COLORS = ['w', 'k', 'y', 'w', 'k', 'w', 'k', 'y', 'k', 'w', 'k', 'y'];

export type RansomVariant = 'hero' | 'np' | 'wordmark';

interface RansomProps {
  text: string;
  variant?: RansomVariant;
  /** Longer titles fall back to plain condensed type (hero/np only). */
  maxChars?: number;
  className?: string;
}

/**
 * Cut-out ransom lettering: every letter becomes its own tilted paper/red/
 * yellow/black tile. Words stay together so a title wraps word by word.
 */
export function RansomText({ text, variant = 'hero', maxChars = 20, className }: RansomProps) {
  const theme = useStore((s) => s.ui.theme);
  if (theme !== 'redline') return <>{text}</>;
  const clean = (text || '').trim();
  if (!clean) return null;
  const palette = variant === 'wordmark' ? WORDMARK_COLORS : variant === 'np' ? NOW_COLORS : HERO_COLORS;
  const cls = `rt rt-${variant}${className ? ' ' + className : ''}`;
  if (variant !== 'wordmark' && clean.length > maxChars) return <RansomPlain text={clean} className={cls} />;
  const words = clean.split(/\s+/);
  let n = 0;
  return (
    <span className={cls} aria-label={clean}>
      {words.map((word, wi) => (
        <span key={wi} className="rt-w" aria-hidden="true">
          {Array.from(word).map((ch, i) => {
            const color = palette[n % palette.length];
            const ring = color === 'k' && (variant === 'wordmark' || n % 4 === 2);
            n++;
            return (
              <b key={i} className={color + (ring ? ' ring' : '')}>
                {ch}
              </b>
            );
          })}
        </span>
      ))}
    </span>
  );
}

/** Fallback for long titles: plain condensed type, second word in yellow. */
function RansomPlain({ text, className }: { text: string; className: string }) {
  const words = text.split(/\s+/);
  return (
    <span className={className + ' rt-plain'}>
      {words.map((w, i) => (
        <span key={i}>
          {i > 0 ? ' ' : ''}
          <span className={i === 1 ? 'rd-yel' : ''}>{w}</span>
        </span>
      ))}
    </span>
  );
}

/** Plain text with the second word in yellow (Redline only; untouched otherwise). */
export function AccentText({ text }: { text: string }) {
  const theme = useStore((s) => s.ui.theme);
  if (theme !== 'redline') return <>{text}</>;
  const words = (text || '').split(/\s+/).filter(Boolean);
  if (!words.length) return <>{text}</>;
  return (
    <>
      {words.map((w, i) => (
        <span key={i}>
          {i > 0 ? ' ' : ''}
          <span className={i === 1 ? 'rd-yel' : ''}>{w}</span>
        </span>
      ))}
    </>
  );
}
