import {
  ConfirmModal,
  DialogBody,
  DialogButton,
  DialogControlsSection,
  DialogControlsSectionHeader,
  DialogHeader,
  Focusable,
  ModalRoot,
  showModal,
} from '@decky/ui';
import { useEffect, useRef, useState } from 'react';

import { dayAndTime, fileCounts, relativeTime, versionDate } from './format';
import { backend } from './backend';
import { asideParagraph, forgetBody, missingNote, placeLines, rowLine } from './logic';
import { Note, Thumb } from './parts';
import { ReviewSheet } from './ReviewSheet';
import { syncLaunchOptions } from './launch';
import { t } from './strings';
import type { ActionDone, Aside, Game, GameDetail, Preview, Version } from './types';

interface Props {
  game: Game;
  onChanged: () => void;
  closeModal?: () => void;
}

function PreviewBody({ preview }: { preview: Preview }) {
  if (!preview.ready) {
    return (
      <div>
        {preview.blockers.map((b) => (
          <p key={b}>{b}</p>
        ))}
        {preview.steamCloudOnly && <p>{t.steamCloudExplain}</p>}
      </div>
    );
  }
  if (!preview.hasChanges) return <p>{t.alreadyThere}</p>;
  const promises = [
    preview.currentKept && t.currentKept,
    preview.savesLocalFirst && t.savesFirst,
    preview.replaced > 0 && t.undoable,
  ].filter((p): p is string => !!p);
  return (
    <div>
      <p>
        <strong>{fileCounts(preview.added, preview.replaced)}</strong>
      </p>
      {promises.map((p) => (
        <p key={p}>✓ {p}</p>
      ))}
      {preview.unusual.length > 0 && (
        <Note tone="warn">
          <strong>⚠ {t.unusualTitle}</strong>
          <p>{t.unusualHelp}</p>
          {preview.unusual.slice(0, 5).map((u) => (
            <div key={u.path} style={{ fontFamily: 'monospace', fontSize: 12, wordBreak: 'break-all' }}>
              {u.path}
            </div>
          ))}
        </Note>
      )}
    </div>
  );
}

function showPreview(preview: Preview, onRestore: () => void, onAnyway: () => void) {
  const title = preview.ready ? t.previewTitle(versionDate(preview.version.capturedAtMs)) : t.blockedTitle;
  const body = <PreviewBody preview={preview} />;
  if (preview.ready && preview.hasChanges) {
    showModal(
      <ConfirmModal
        strTitle={title}
        strDescription={body}
        strOKButtonText={preview.unusual.length > 0 ? t.restoreAnyway : t.restore}
        strCancelButtonText={t.cancel}
        bDestructiveWarning={preview.unusual.length > 0}
        onOK={onRestore}
      />,
    );
  } else if (preview.steamCloudOnly) {
    showModal(
      <ConfirmModal
        strTitle={title}
        strDescription={body}
        strOKButtonText={t.restoreAnyway}
        strCancelButtonText={t.cancel}
        onOK={onAnyway}
      />,
    );
  } else {
    showModal(<ConfirmModal strTitle={title} strDescription={body} strOKButtonText={t.close} bAlertDialog />);
  }
}

function LaunchLine({ detail, onReinstate }: { detail: GameDetail; onReinstate: () => void }) {
  switch (detail.launch) {
    case 'active':
      return <p>✓ {t.launchActive}</p>;
    case 'refused':
      return (
        <div>
          <p>{t.launchRefused}</p>
          <DialogButton style={{ width: 'auto', minWidth: 140 }} onClick={onReinstate}>
            {t.launchReinstate}
          </DialogButton>
        </div>
      );
    case 'waiting':
    // Ici, l'option passe par le client Steam, pas par le fichier.
    case 'unreadable':
      return <p>{t.launchWaiting}</p>;
    case 'steamCloud':
      return <p>{t.launchSteamCloud}</p>;
    case 'sandboxed':
      return <p>{t.launchSandboxed}</p>;
    case 'off':
      return <p>{t.launchOff}</p>;
    case 'none':
      return null;
  }
}

export function GameSheet({ game, onChanged, closeModal }: Props) {
  const [detail, setDetail] = useState<GameDetail | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [working, setWorking] = useState<string | null>(null);
  const [done, setDone] = useState<ActionDone | null>(null);
  const [focus, setFocus] = useState<'undo' | 'backup' | null>(null);
  const undoButton = useRef<HTMLDivElement>(null);
  const backupButton = useRef<HTMLDivElement>(null);
  const putBackButton = useRef<HTMLDivElement>(null);
  const exportButton = useRef<HTMLDivElement>(null);

  // Le mode Jeu se pilote à la manette : sans focus de départ, aucun bouton de la fiche n'est atteignable.
  useEffect(() => {
    if (!detail || detail.state !== 'missing') return;
    (putBackButton.current ?? exportButton.current)?.focus();
  }, [detail]);

  useEffect(() => {
    if (focus === 'undo' && done?.undoKey) undoButton.current?.focus();
    if (focus === 'backup' && !detail?.aside) backupButton.current?.focus();
  }, [focus, done, detail]);

  const load = async () => {
    const result = await backend.game(game.key);
    if (result.ok) {
      setDetail(result.data);
      setError(null);
    } else {
      setError(result.error);
    }
  };

  useEffect(() => {
    load();
  }, []);

  const reinstate = async () => {
    const result = await backend.reinstateLaunch(game.key);
    if (!result.ok) {
      setError(result.error);
      return;
    }
    await syncLaunchOptions();
    onChanged();
    await load();
  };

  type Outcome = { ok: true; data: ActionDone } | { ok: false; error: string };
  const run = async (label: string, work: () => Promise<Outcome>, after: 'undo' | 'backup' | null = null) => {
    setWorking(label);
    setDone(null);
    setError(null);
    setFocus(null);
    const result = await work();
    setWorking(null);
    if (result.ok) setDone(result.data);
    else setError(result.error);
    onChanged();
    await load();
    if (result.ok) setFocus(after);
  };

  const exportDiagnostic = async (): Promise<Outcome> => {
    const result = await backend.exportDiagnostic(game.key);
    return result.ok
      ? { ok: true, data: { message: t.diagnosticSaved(result.data.path), undoKey: null } }
      : { ok: false, error: t.diagnosticFailed(result.error) };
  };

  const takeAside = () =>
    showModal(
      <ConfirmModal
        strTitle={t.takeTitle}
        strDescription={detail?.state === 'review' ? `${t.takeBody} ${t.takeEndsReview}` : t.takeBody}
        strOKButtonText={t.takeAside}
        strCancelButtonText={t.cancel}
        onOK={() => run(t.taking, () => backend.takeAside(game.key), 'undo')}
      />,
    );

  const forgetAside = (aside: Aside) =>
    showModal(
      <ConfirmModal
        strTitle={t.forgetTitle}
        strDescription={forgetBody(aside)}
        strOKButtonText={t.forgetAside}
        strCancelButtonText={t.cancel}
        bDestructiveWarning={aside.versionPresent !== true}
        onOK={() => run(t.keeping, () => backend.forgetAside(game.key), 'backup')}
      />,
    );

  const restore = async (version: Version, steamCloud = false) => {
    setWorking(t.preparing);
    const plan = await backend.plan(game.key, version.id, steamCloud);
    setWorking(null);
    if (!plan.ok) {
      setError(plan.error);
      return;
    }
    showPreview(
      plan.data,
      () => run(t.restoring, () => backend.apply(plan.data.planId)),
      () => restore(version, true),
    );
  };

  const review = () =>
    showModal(
      <ReviewSheet
        gameKey={game.key}
        appId={game.steamAppId}
        onChanged={() => {
          onChanged();
          load();
        }}
      />,
    );

  const state = detail ?? game;
  const now = Date.now();
  const line =
    state.state === 'ok' && state.lastBackupMs !== null
      ? t.saved(relativeTime(state.lastBackupMs, now))
      : rowLine({ ...game, ...state }, now);

  return (
    <ModalRoot closeModal={closeModal} onCancel={closeModal}>
      <DialogHeader>
        <div style={{ display: 'flex', alignItems: 'center', gap: 12 }}>
          <Thumb name={game.name} appId={game.steamAppId} size={48} />
          <div>
            <div>{game.name}</div>
            <div style={{ fontSize: 14, opacity: 0.7, textTransform: 'none' }}>{line}</div>
            {detail?.retrieved && (
              <div style={{ fontSize: 14, opacity: 0.7, textTransform: 'none' }}>
                {t.retrievedLine(detail.retrieved.deviceName, relativeTime(detail.retrieved.atMs, now))}
              </div>
            )}
          </div>
        </div>
      </DialogHeader>
      <DialogBody>
        <Focusable style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
          {state.state === 'review' && <DialogButton onClick={review}>{t.chooseGame}</DialogButton>}
          {detail?.manualWaiting && (
            <>
              <Note tone="warn">{t.manualWaiting(detail.manualWaiting.deviceName, detail.manualUnwatched)}</Note>
              <DialogButton onClick={() => detail.manualWaiting && restore(detail.manualWaiting)}>
                {t.checkVersion}
              </DialogButton>
            </>
          )}
          {state.state === 'pending' && detail?.message && (
            <Note>{`${t.pendingTitle(detail.pendingFrom)}. ${detail.message}`}</Note>
          )}
          {state.state === 'missing' && (
            <>
              <Note tone="warn">{missingNote(detail?.lastSeenMs ?? null, detail?.message ?? null)}</Note>
              {detail?.versions.length ? (
                <DialogButton
                  ref={putBackButton}
                  disabled={working !== null}
                  onClick={() => detail && restore(detail.versions.find((v) => v.current) ?? detail.versions[0])}
                >
                  {t.putBackServer}
                </DialogButton>
              ) : null}
              <DialogButton
                ref={exportButton}
                disabled={working !== null}
                onClick={() => run(t.exporting, exportDiagnostic)}
              >
                {t.exportDiagnostic}
              </DialogButton>
              <DialogButton
                disabled={working !== null}
                onClick={() => run(t.hiding, () => backend.hideMissing(game.key))}
              >
                {t.hideMissing}
              </DialogButton>
              <p style={{ margin: 0, opacity: 0.7 }}>{t.hideMissingHelp}</p>
            </>
          )}
          {state.state !== 'missing' && (
            <DialogButton
              ref={backupButton}
              disabled={working !== null}
              onClick={() => run(t.backingUp, () => backend.backupGame(game.key))}
            >
              {working ?? t.backupNow}
            </DialogButton>
          )}
          {detail?.choice && (
            <>
              <Note>{t.choiceText(game.name)}</Note>
              <Focusable flow-children="horizontal" style={{ display: 'flex', alignItems: 'center', gap: 12 }}>
                <DialogButton
                  style={{ flex: 1, minHeight: 44 }}
                  disabled={working !== null}
                  onClick={() => run(t.choosing, () => backend.choosePart(game.key, false))}
                >
                  {t.choiceServer}
                </DialogButton>
                <DialogButton
                  style={{ flex: 1, minHeight: 44 }}
                  disabled={working !== null}
                  onClick={() => run(t.choosing, () => backend.choosePart(game.key, true))}
                >
                  {t.choiceHere}
                </DialogButton>
              </Focusable>
            </>
          )}
          {detail?.toConfirm && detail.toConfirm.length > 0 && (
            <>
              <Note tone="warn">{t.placesHelp}</Note>
              {detail.toConfirm.map((place) => (
                <div key={place.pattern}>
                  {placeLines(place.path).map((line) => (
                    <p key={line} style={{ margin: 0, overflowWrap: 'anywhere' }}>
                      {line}
                    </p>
                  ))}
                  <p style={{ margin: '0 0 6px', opacity: 0.7 }}>{t.placeFrom(place.deviceName, place.foundHere)}</p>
                  <DialogButton
                    disabled={working !== null}
                    onClick={() => run(t.confirming, () => backend.confirmPlace(game.key, place.pattern), 'backup')}
                  >
                    {t.confirmPlace}
                  </DialogButton>
                </div>
              ))}
            </>
          )}
          {detail?.aside && (
            <>
              <Note>
                <span aria-hidden="true">↺ </span>
                {asideParagraph(detail.aside)}
              </Note>
              <Focusable flow-children="horizontal" style={{ display: 'flex', alignItems: 'center', gap: 12 }}>
                {detail.aside.gameRunning ? (
                  <p style={{ flex: 1, margin: 0 }}>{t.closeToTake}</p>
                ) : (
                  <DialogButton
                    style={{ flex: 1, minHeight: 44 }}
                    onClick={takeAside}
                  >
                    {t.takeAside}
                  </DialogButton>
                )}
                {detail.aside.copyPresent && (
                  <DialogButton
                    style={{ width: 'auto', minHeight: 44 }}
                    onClick={() => detail.aside && forgetAside(detail.aside)}
                  >
                    {t.forgetAside}
                  </DialogButton>
                )}
              </Focusable>
            </>
          )}
          {done && (
            <Note>
              <p>{done.message}</p>
              {done.undoKey && (
                <DialogButton
                  ref={undoButton}
                  style={{ marginTop: 8 }}
                  onClick={() => run(t.restoring, () => backend.undo(done.undoKey ?? game.key))}
                >
                  {t.undo}
                </DialogButton>
              )}
            </Note>
          )}
          {error && <Note tone="warn">{error}</Note>}
        </Focusable>

        <DialogControlsSection>
          <DialogControlsSectionHeader>{t.versions}</DialogControlsSectionHeader>
          {!detail && !error && <p>{t.loading}</p>}
          {detail && !detail.reachable && <p>{t.unreachable}</p>}
          {detail && detail.reachable && detail.versions.length === 0 && <p>{t.noVersions}</p>}
          {detail?.versions.map((v) => (
            <Focusable
              key={v.id}
              flow-children="horizontal"
              style={{ display: 'flex', alignItems: 'center', gap: 12, padding: '6px 0' }}
            >
              <div style={{ flex: 1, minWidth: 0 }}>
                <div>
                  {dayAndTime(v.capturedAtMs, now)}
                  {v.current && <span style={{ opacity: 0.7 }}> · {t.current}</span>}
                </div>
                <div style={{ fontSize: 13, opacity: 0.7 }}>
                  {[v.deviceName, v.label && `« ${v.label} »`].filter(Boolean).join(' · ')}
                </div>
              </div>
              <DialogButton
                style={{ width: 'auto', minWidth: 140 }}
                disabled={working !== null}
                onClick={() => restore(v)}
              >
                {t.restore}
              </DialogButton>
            </Focusable>
          ))}
          {detail?.moreVersions && <p style={{ opacity: 0.7 }}>{t.moreInApp}</p>}
        </DialogControlsSection>

        {detail && detail.launch !== 'none' && (
          <DialogControlsSection>
            <DialogControlsSectionHeader>{t.launchTitle}</DialogControlsSectionHeader>
            <LaunchLine detail={detail} onReinstate={reinstate} />
          </DialogControlsSection>
        )}
      </DialogBody>
    </ModalRoot>
  );
}
