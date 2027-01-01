import { useQuickAccessVisible } from '@decky/api';
import { ButtonItem, Field, PanelSection, PanelSectionRow, showModal } from '@decky/ui';
import { useEffect, useRef, useState } from 'react';

import { backend } from './backend';
import { GameSheet } from './GameSheet';
import { banner, rowLine, sections, steamAppId } from './logic';
import { Glyph, Note, Thumb } from './parts';
import { ReviewSheet } from './ReviewSheet';
import { runningAppId } from './steam';
import { t } from './strings';
import type { Game, Result, Status } from './types';

const RECENT = 6;
const STATUS_EVERY = 5_000;
const GAMES_EVERY = 30_000;
const LAUNCH_INFO_KEY = 'savesync.launchInfoSeen';

function launchInfoAlreadySeen(): boolean {
  try {
    return localStorage.getItem(LAUNCH_INFO_KEY) === '1';
  } catch {
    return false;
  }
}

interface RowProps {
  game: Game;
  now: number;
  opening: number;
  onOpen: (game: Game) => void;
}

function GameRow({ game, now, opening, onOpen }: RowProps) {
  const open = () => onOpen(game);
  const warn = game.state === 'review' || game.state === 'error';
  return (
    <PanelSectionRow>
      <Field
        icon={<Thumb game={game} opening={opening} />}
        label={game.name}
        description={warn ? `⚠ ${rowLine(game, now)}` : rowLine(game, now)}
        focusable
        highlightOnFocus
        onActivate={open}
        onClick={open}
        bottomSeparator="none"
      />
    </PanelSectionRow>
  );
}

export function Panel() {
  const visible = useQuickAccessVisible();
  const [status, setStatus] = useState<Result<Status> | null>(null);
  const [games, setGames] = useState<Game[] | null>(null);
  const [working, setWorking] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [startError, setStartError] = useState<string | null>(null);
  const [launchInfoSeen, setLaunchInfoSeen] = useState(launchInfoAlreadySeen);
  const [opening, setOpening] = useState(0);
  const alive = useRef(true);

  const refresh = async (withGames: boolean) => {
    const next = await backend.status();
    if (!alive.current) return;
    setStatus(next);
    if (withGames && next.ok && next.data.linked) {
      const list = await backend.games();
      if (alive.current && list.ok) setGames(list.data.games);
    }
  };

  useEffect(() => {
    alive.current = true;
    if (!visible) return;
    setOpening((n) => n + 1);
    refresh(true);
    const quick = setInterval(() => refresh(false), STATUS_EVERY);
    const slow = setInterval(() => refresh(true), GAMES_EVERY);
    return () => {
      alive.current = false;
      clearInterval(quick);
      clearInterval(slow);
    };
  }, [visible]);

  const start = async () => {
    setWorking(true);
    setStartError(null);
    const result = await backend.startApp();
    setWorking(false);
    if (!result.ok) setStartError(result.error);
    refresh(true);
  };

  const backupAll = async () => {
    setWorking(true);
    setNote(null);
    const result = await backend.backupAll();
    setWorking(false);
    setNote(result.ok ? t.batchDone(result.data.done, result.data.queued, result.data.failed.length) : result.error);
    refresh(true);
  };

  const exportDiagnostic = async () => {
    setWorking(true);
    setNote(null);
    const result = await backend.exportDiagnostic();
    setWorking(false);
    setNote(result.ok ? t.diagnosticSaved(result.data.path) : t.diagnosticFailed(result.error));
  };

  const open = (game: Game) => {
    const onChanged = () => refresh(true);
    if (game.state === 'review') {
      showModal(<ReviewSheet gameKey={game.key} appId={steamAppId(game)} onChanged={onChanged} />);
    } else {
      showModal(<GameSheet game={game} onChanged={onChanged} />);
    }
  };

  if (!status) {
    return (
      <PanelSection>
        <PanelSectionRow>{t.loading}</PanelSectionRow>
      </PanelSection>
    );
  }

  if (!status.ok) {
    return (
      <PanelSection>
        <PanelSectionRow>
          <Field
            label={
              <span>
                <Glyph tone="off" />
                {status.running ? status.error : t.notRunning}
              </span>
            }
            description={status.running ? null : t.notRunningHelp}
            bottomSeparator="none"
          />
        </PanelSectionRow>
        {startError && (
          <PanelSectionRow>
            <Note tone="warn">{startError}</Note>
          </PanelSectionRow>
        )}
        <PanelSectionRow>
          {status.running ? (
            <ButtonItem layout="below" onClick={() => refresh(true)}>
              {t.retry}
            </ButtonItem>
          ) : (
            <ButtonItem layout="below" disabled={working} onClick={start}>
              {working ? t.starting : t.start}
            </ButtonItem>
          )}
        </PanelSectionRow>
      </PanelSection>
    );
  }

  const seeLaunchInfo = () => {
    try {
      localStorage.setItem(LAUNCH_INFO_KEY, '1');
    } catch {
      // Sans stockage, la ligne reviendra à la prochaine ouverture.
    }
    setLaunchInfoSeen(true);
  };

  const now = Date.now();
  const top = banner(status.data, now);
  const ready = !['unlinked', 'setup', 'needs_link'].includes(status.data.health);
  const running = runningAppId();
  const first = (game: Game) => Number(running !== null && game.steamAppId === running);
  const ordered = (games ?? []).slice().sort((a, b) => first(b) - first(a));
  const split = sections(ordered, RECENT);

  return (
    <>
      <PanelSection>
        <PanelSectionRow>
          <Field
            label={
              <span>
                <Glyph tone={top.tone} />
                {top.title}
              </span>
            }
            description={top.detail}
            bottomSeparator="none"
          />
        </PanelSectionRow>
        {ready && (
          <PanelSectionRow>
            <ButtonItem layout="below" disabled={working} onClick={backupAll}>
              {working ? t.backingUp : t.backupNow}
            </ButtonItem>
          </PanelSectionRow>
        )}
        {note && (
          <PanelSectionRow>
            <Note>{note}</Note>
          </PanelSectionRow>
        )}
        {ready && status.data.launchOptions.active > 0 && !launchInfoSeen && (
          <PanelSectionRow>
            <Note>{t.launchInfo}</Note>
            <ButtonItem layout="below" onClick={seeLaunchInfo}>
              {t.understood}
            </ButtonItem>
          </PanelSectionRow>
        )}
      </PanelSection>
      {split.toCheck.length > 0 && (
        <PanelSection title={t.toCheck}>
          {split.toCheck.map((game) => (
            <GameRow key={game.key} game={game} now={now} opening={opening} onOpen={open} />
          ))}
        </PanelSection>
      )}
      {ready && (
        <PanelSection title={t.recent}>
          {games === null && <PanelSectionRow>{t.loading}</PanelSectionRow>}
          {games !== null && games.length === 0 && <PanelSectionRow>{t.noGames}</PanelSectionRow>}
          {split.recent.map((game) => (
            <GameRow key={game.key} game={game} now={now} opening={opening} onOpen={open} />
          ))}
        </PanelSection>
      )}
      <PanelSection>
        <PanelSectionRow>
          <ButtonItem layout="below" disabled={working} onClick={exportDiagnostic}>
            {t.exportDiagnostic}
          </ButtonItem>
        </PanelSectionRow>
      </PanelSection>
    </>
  );
}
