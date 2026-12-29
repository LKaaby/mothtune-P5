// Exact port of `natural()` in engine/src/library.rs. The engine orders
// tracks with it ("folder order"); the folder tree uses this copy, so both
// always agree (e.g. "Æxtra" sorts as "aextra", before "Bob").

const SPECIAL: Record<string, string> = {
  æ: 'ae',
  œ: 'oe',
  ø: 'o',
  ß: 'ss',
  ẞ: 'ss',
  đ: 'd',
  ð: 'd',
  ł: 'l',
  þ: 'th',
  ı: 'i',
  ĳ: 'ij',
  ŋ: 'n',
  ħ: 'h',
  ŧ: 't',
};

const MARK = /\p{M}/u;
const ALNUM = /[\p{Alphabetic}\p{N}]/u;
const WS = /\s/u;

/** Lowercase, accent-free form ("Æxtra" -> "aextra"). */
export function fold(s: string): string {
  let out = '';
  for (const c of s.normalize('NFD')) {
    if (MARK.test(c)) continue;
    // per character, like Rust's char::to_lowercase (no context rules)
    for (const l of c.toLowerCase()) out += SPECIAL[l] ?? l;
  }
  return out;
}

export function naturalKey(s: string): string {
  let out = '';
  let digits = '';
  const flush = () => {
    if (!digits) return;
    const d = digits.replace(/^0+/, '') || '0';
    out += d.padStart(12, '0');
    digits = '';
  };
  for (const ch of fold(s)) {
    if (ch >= '0' && ch <= '9') {
      digits += ch;
      continue;
    }
    flush();
    if (ALNUM.test(ch)) out += ch;
    else out += '\u0003' + (WS.test(ch) ? ' ' : ch);
  }
  flush();
  return out;
}

/** Compares like the engine's byte-wise (code point) key comparison. */
export function naturalCompare(a: string, b: string): number {
  const ka = naturalKey(a);
  const kb = naturalKey(b);
  // UTF-8 byte order equals code point order; JS < compares UTF-16 units,
  // which differs only for astral characters, so compare by code points.
  const ia = [...ka];
  const ib = [...kb];
  const n = Math.min(ia.length, ib.length);
  for (let i = 0; i < n; i++) {
    const x = ia[i].codePointAt(0)!;
    const y = ib[i].codePointAt(0)!;
    if (x !== y) return x - y;
  }
  return ia.length - ib.length;
}
