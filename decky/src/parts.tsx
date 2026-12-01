import { type ReactNode, useState } from 'react';

import { hue, initial } from './format';
import type { Tone } from './logic';
import { capsule } from './steam';

export const COLORS: Record<Tone, string> = {
  ok: '#59bf40',
  busy: '#1a9fff',
  warn: '#e9a23b',
  offline: '#8b929a',
  off: '#8b929a',
};

const GLYPHS: Record<Tone, string> = { ok: '✓', busy: '⟳', warn: '⚠', offline: '⚠', off: '○' };

export function Glyph({ tone }: { tone: Tone }) {
  return (
    <span aria-hidden="true" style={{ color: COLORS[tone], fontWeight: 700, marginRight: 8 }}>
      {GLYPHS[tone]}
    </span>
  );
}

export function Thumb({ name, appId, size = 40 }: { name: string; appId: number | null; size?: number }) {
  const [failed, setFailed] = useState(false);
  const url = failed ? null : capsule(appId);
  const box = { width: Math.round(size * 0.67), height: size, borderRadius: 4, flex: 'none' as const };
  if (url) {
    return <img src={url} alt="" style={{ ...box, objectFit: 'cover' }} onError={() => setFailed(true)} />;
  }
  return (
    <span
      aria-hidden="true"
      style={{
        ...box,
        display: 'inline-flex',
        alignItems: 'center',
        justifyContent: 'center',
        background: `hsl(${hue(name)} 48% 38%)`,
        color: '#fff',
        fontWeight: 700,
        fontSize: Math.round(size * 0.4),
      }}
    >
      {initial(name)}
    </span>
  );
}

export function Note({ tone, children }: { tone?: Tone; children: ReactNode }) {
  return (
    <div
      style={{
        padding: '8px 12px',
        borderRadius: 4,
        background: tone === 'warn' ? 'rgba(233, 162, 59, 0.15)' : 'rgba(255, 255, 255, 0.06)',
        lineHeight: 1.4,
      }}
    >
      {children}
    </div>
  );
}

export function SaveSyncIcon() {
  return (
    <svg viewBox="0 0 24 24" width="1em" height="1em" fill="none" stroke="currentColor" strokeWidth="2">
      <path d="M5 3h11l3 3v13a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z" />
      <path d="M8 3v5h7V3" />
      <path d="M8 15l2.5 2.5L16 12" />
    </svg>
  );
}
