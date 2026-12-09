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
import { asideParagraph, forgetBody, hasOption, rowLine, steamAppId, withOption } from './logic';
import { Note, Thumb } from './parts';
import { ReviewSheet } from './ReviewSheet';
import { canSetLaunchOptions, readLaunchOptions, writeLaunchOptions } from './steam';
import { t } from './strings';
import type { ActionDone, Aside, Game, GameDetail, Preview, Version } from './types';

interface Props {
  game: Game;
  launchOption: string | null;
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

function LaunchOption({ appId, option }: { appId: number; option: string }) {
  const [current, setCurrent] = useState<string | null | undefined>(undefined);
  const supported = canSetLaunchOptions();

  useEffect(() => {
    if (supported) readLaunchOptions(appId).then(setCurrent);
  }, [appId, supported]);

  if (!supported || current === null) return <p>{t.launchManual(option)}</p>;
  if (current === undefined) return null;
  if (hasOption(current, option)) return <p>✓ {t.launchActive}</p>;
  const next = withOption(current, option);
  const confirm = () =>
    showModal(
      <ConfirmModal
        strTitle={t.launchTitle}
        strDescription={
          <div>
            <p>{t.launchConfirm}</p>
            <Note>
              <span style={{ fontFamily: 'monospace', fontSize: 13, wordBreak: 'break-all' }}>{next}</span>
            </Note>
          </div>
        }
        strOKButtonText={t.launchApply}
        strCancelButtonText={t.cancel}
        onOK={() => {
          writeLaunchOptions(appId, next);
          readLaunchOptions(appId).then(setCurrent);
        }}
      />,
    );
  return (
    <div>
      <p>{t.launchHelp}</p>
      <DialogButton onClick={confirm}>{/save ?sync/i.test(current) ? t.launchUpdate : t.launchAdd}</DialogButton>
    </div>
  );
}

export function GameSheet({ game, launchOption, onChanged, closeModal }: Props) {
  const [detail, setDetail] = useState<GameDetail | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [working, setWorking] = useState<string | null>(null);
  const [done, setDone] = useState<ActionDone | null>(null);
  const [focus, setFocus] = useState<'undo' | 'backup' | null>(null);
  const undoButton = useRef<HTMLDivElement>(null);
  const backupButton = useRef<HTMLDivElement>(null);
  const appId = steamAppId(game);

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

  const takeAside = (aside: Aside) =>
    showModal(
      <ConfirmModal
        strTitle={t.takeTitle(aside.kind)}
        strDescription={detail?.state === 'review' ? `${t.takeBody} ${t.takeEndsReview}` : t.takeBody}
        strOKButtonText={t.takeAside}
        strCancelButtonText={t.cancel}
        onOK={() => run(t.taking, () => backend.takeAside(game.key), 'undo')}
      />,
    );

  const forgetAside = (aside: Aside) =>
    showModal(
      <ConfirmModal
        strTitle={t.forgetTitle(aside.kind)}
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
          <DialogButton
            ref={backupButton}
            disabled={working !== null}
            onClick={() => run(t.backingUp, () => backend.backupGame(game.key))}
          >
            {working ?? t.backupNow}
          </DialogButton>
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
                    onClick={() => detail.aside && takeAside(detail.aside)}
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

        {launchOption && (appId !== null || game.key.startsWith('nonsteam:')) && (
          <DialogControlsSection>
            <DialogControlsSectionHeader>{t.launchTitle}</DialogControlsSectionHeader>
            {appId !== null ? <LaunchOption appId={appId} option={launchOption} /> : <p>{t.launchNonSteam}</p>}
          </DialogControlsSection>
        )}
      </DialogBody>
    </ModalRoot>
  );
}
