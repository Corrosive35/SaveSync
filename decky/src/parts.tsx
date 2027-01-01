import { type ReactNode, useEffect, useState } from 'react';

import { backend } from './backend';
import { capsules, coverLoader } from './covers';
import { hue, initial } from './format';
import { steamAppId, type Tone } from './logic';
import type { Game } from './types';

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

const loadCover = coverLoader(async (key) => {
  const result = await backend.cover(key);
  return result.ok && result.data?.startsWith('data:image/') ? result.data : null;
});

interface ThumbProps {
  game: Pick<Game, 'key' | 'name' | 'steamAppId'>;
  size?: number;
  /** Change à chaque ouverture du menu : une image refusée au réveil, sans réseau, est alors réessayée. */
  opening?: number;
}

export function Thumb({ game, size = 40, opening = 0 }: ThumbProps) {
  const turn = `${opening} ${game.key}`;
  const [failures, setFailures] = useState<{ turn: string; urls: string[] }>({ turn, urls: [] });
  const [cover, setCover] = useState<{ key: string; url: string } | null>(null);
  const failed = failures.turn === turn ? failures.urls : [];
  const fromSteam = capsules(window.appStore, steamAppId(game)).find((url) => !failed.includes(url));
  const fromApp = cover?.key === game.key && !failed.includes(cover.url) ? cover.url : undefined;
  const url = fromSteam ?? fromApp;
  const wanted = fromSteam === undefined;

  useEffect(() => {
    if (!wanted) return;
    return loadCover(game.key, (image) => setCover({ key: game.key, url: image }));
  }, [turn, wanted]);

  return (
    <span
      aria-hidden="true"
      style={{
        position: 'relative',
        overflow: 'hidden',
        width: Math.round(size * 0.67),
        height: size,
        borderRadius: 4,
        flex: 'none',
        display: 'inline-flex',
        alignItems: 'center',
        justifyContent: 'center',
        background: `hsl(${hue(game.name)} 48% 38%)`,
        color: '#fff',
        fontWeight: 700,
        fontSize: Math.round(size * 0.4),
      }}
    >
      {initial(game.name)}
      {url && (
        <img
          key={url}
          src={url}
          alt=""
          style={{ position: 'absolute', inset: 0, width: '100%', height: '100%', objectFit: 'cover' }}
          onError={() => setFailures({ turn, urls: [...failed, url] })}
        />
      )}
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
