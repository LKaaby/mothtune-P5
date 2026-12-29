// Nested AND/OR condition editor used by search, filters and smart playlists.
import { useStore } from '../lib/store';
import { Icon } from './Icon';

export interface Cond {
  field: string;
  cmp: string;
  value?: any;
  value2?: any;
}
export interface Group {
  op: 'and' | 'or';
  not?: boolean;
  items: (Cond | Group)[];
}

export const isGroup = (n: Cond | Group): n is Group => (n as Group).items !== undefined;

const CMPS: Record<string, { value: string; label: string; arity: 0 | 1 | 2 }[]> = {
  text: [
    { value: 'contains', label: 'contains', arity: 1 },
    { value: 'not_contains', label: 'does not contain', arity: 1 },
    { value: 'is', label: 'is', arity: 1 },
    { value: 'is_not', label: 'is not', arity: 1 },
    { value: 'starts', label: 'starts with', arity: 1 },
    { value: 'ends', label: 'ends with', arity: 1 },
    { value: 'in', label: 'is any of (a; b; c)', arity: 1 },
    { value: 'empty', label: 'is empty', arity: 0 },
    { value: 'not_empty', label: 'is not empty', arity: 0 },
  ],
  number: [
    { value: 'is', label: '=', arity: 1 },
    { value: 'is_not', label: '≠', arity: 1 },
    { value: 'gt', label: '>', arity: 1 },
    { value: 'gte', label: '≥', arity: 1 },
    { value: 'lt', label: '<', arity: 1 },
    { value: 'lte', label: '≤', arity: 1 },
    { value: 'between', label: 'between', arity: 2 },
    { value: 'empty', label: 'is empty', arity: 0 },
  ],
  date: [
    { value: 'in_last', label: 'in the last (days)', arity: 1 },
    { value: 'not_in_last', label: 'not in the last (days)', arity: 1 },
    { value: 'after', label: 'after', arity: 1 },
    { value: 'before', label: 'before', arity: 1 },
    { value: 'between', label: 'between', arity: 2 },
    { value: 'empty', label: 'never / empty', arity: 0 },
  ],
  bool: [
    { value: 'true', label: 'yes', arity: 0 },
    { value: 'false', label: 'no', arity: 0 },
  ],
};

export function emptyGroup(): Group {
  return { op: 'and', items: [{ field: 'any', cmp: 'contains', value: '' }] };
}

/** Removes empty text conditions so half-typed rules don't filter everything. */
export function cleanGroup(g: Group): Group | null {
  const items = g.items
    .map((n) => (isGroup(n) ? cleanGroup(n) : n))
    .filter((n): n is Cond | Group => {
      if (!n) return false;
      if (isGroup(n)) return n.items.length > 0;
      const arityZero = ['empty', 'not_empty', 'true', 'false'].includes(n.cmp);
      return arityZero || (n.value !== '' && n.value != null);
    });
  return items.length ? { ...g, items } : null;
}

function kindOf(fields: any[], name: string): string {
  if (name.startsWith('tag:')) return 'text';
  return fields.find((f) => f.name === name)?.kind ?? 'text';
}

export function ConditionBuilder({ value, onChange, depth = 0, onRemove }: { value: Group; onChange: (g: Group) => void; depth?: number; onRemove?: () => void }) {
  const fields = useStore((s) => s.info?.fields ?? []);
  const set = (i: number, n: Cond | Group) => onChange({ ...value, items: value.items.map((x, k) => (k === i ? n : x)) });
  const del = (i: number) => onChange({ ...value, items: value.items.filter((_, k) => k !== i) });
  return (
    <div className={'cond-group depth-' + Math.min(depth, 3)}>
      <div className="cond-group-head">
        <select value={value.not ? 'not' : 'is'} onChange={(e) => onChange({ ...value, not: e.target.value === 'not' })}>
          <option value="is">Match</option>
          <option value="not">Exclude tracks matching</option>
        </select>
        <select value={value.op} onChange={(e) => onChange({ ...value, op: e.target.value as any })}>
          <option value="and">all</option>
          <option value="or">any</option>
        </select>
        <span className="muted">of the following:</span>
        <span className="grow" />
        <button className="btn small ghost" onClick={() => onChange({ ...value, items: [...value.items, { field: 'title', cmp: 'contains', value: '' }] })}>
          <Icon name="plus" size={13} /> Condition
        </button>
        <button className="btn small ghost" onClick={() => onChange({ ...value, items: [...value.items, { op: value.op === 'and' ? 'or' : 'and', items: [{ field: 'genre', cmp: 'contains', value: '' }] }] })}>
          <Icon name="plus" size={13} /> Group
        </button>
        {onRemove && (
          <button className="icon-btn small" onClick={onRemove} title="Remove group">
            <Icon name="x" size={14} />
          </button>
        )}
      </div>
      {value.items.map((n, i) =>
        isGroup(n) ? (
          <ConditionBuilder key={i} value={n} onChange={(g) => set(i, g)} depth={depth + 1} onRemove={() => del(i)} />
        ) : (
          <CondRow key={i} c={n} fields={fields} onChange={(c) => set(i, c)} onRemove={() => del(i)} />
        ),
      )}
    </div>
  );
}

function CondRow({ c, fields, onChange, onRemove }: { c: Cond; fields: any[]; onChange: (c: Cond) => void; onRemove: () => void }) {
  const kind = kindOf(fields, c.field);
  const cmps = CMPS[kind] ?? CMPS.text;
  const cmp = cmps.find((x) => x.value === c.cmp) ?? cmps[0];
  const custom = c.field.startsWith('tag:');
  const inputType = kind === 'number' ? 'number' : kind === 'date' && !c.cmp.includes('last') ? 'date' : kind === 'date' ? 'number' : 'text';
  return (
    <div className="cond-row">
      <select
        value={custom ? '__tag' : c.field}
        onChange={(e) => {
          const f = e.target.value === '__tag' ? 'tag:' : e.target.value;
          const k = kindOf(fields, f);
          onChange({ field: f, cmp: (CMPS[k] ?? CMPS.text)[0].value, value: '' });
        }}
      >
        {fields.map((f) => (
          <option key={f.name} value={f.name}>
            {f.label}
          </option>
        ))}
        <option value="__tag">Other tag…</option>
      </select>
      {custom && (
        <input className="tag-input" placeholder="TAG NAME" value={c.field.slice(4)} onChange={(e) => onChange({ ...c, field: 'tag:' + e.target.value.toUpperCase() })} />
      )}
      <select value={cmp.value} onChange={(e) => onChange({ ...c, cmp: e.target.value })}>
        {cmps.map((x) => (
          <option key={x.value} value={x.value}>
            {x.label}
          </option>
        ))}
      </select>
      {cmp.arity >= 1 &&
        (c.field === 'rating' ? (
          <select value={c.value ?? 0} onChange={(e) => onChange({ ...c, value: Number(e.target.value) })}>
            {[0, 1, 2, 3, 4, 5].map((r) => (
              <option key={r} value={r}>
                {r === 0 ? 'unrated' : '★'.repeat(r)}
              </option>
            ))}
          </select>
        ) : (
          <input type={inputType} value={c.value ?? ''} onChange={(e) => onChange({ ...c, value: inputType === 'number' ? (e.target.value === '' ? '' : Number(e.target.value)) : e.target.value })} placeholder={kind === 'text' ? 'value' : ''} />
        ))}
      {cmp.arity === 2 && (
        <>
          <span className="muted">and</span>
          <input type={inputType} value={c.value2 ?? ''} onChange={(e) => onChange({ ...c, value2: inputType === 'number' ? Number(e.target.value) : e.target.value })} />
        </>
      )}
      <button className="icon-btn small" onClick={onRemove} title="Remove condition">
        <Icon name="x" size={14} />
      </button>
    </div>
  );
}
