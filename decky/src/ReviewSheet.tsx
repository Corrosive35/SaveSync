import { ConfirmModal, DialogBody, DialogButton, DialogHeader, Focusable, ModalRoot, showModal } from '@decky/ui';
import { useEffect, useState } from 'react';

import { dayAndTime, plural, relativeTime, size } from './format';
import { backend } from './backend';
import { COLORS, Note, Thumb } from './parts';
import { t } from './strings';
import type { ActionDone, Review, ReviewSide } from './types';

interface Props {
  gameKey: string;
  appId: number | null;
  onChanged: () => void;
  closeModal?: () => void;
}

function device(side: ReviewSide): string {
  return side.version.deviceName ?? t.removedDevice;
}

export function ReviewSheet({ gameKey, appId, onChanged, closeModal }: Props) {
  const [review, setReview] = useState<Review | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [working, setWorking] = useState<string | null>(null);
  const [done, setDone] = useState<ActionDone | null>(null);

  const load = async () => {
    const result = await backend.review(gameKey);
    if (result.ok) setReview(result.data);
    else setError(result.error);
  };

  useEffect(() => {
    load();
  }, []);

  const keep = async (side: ReviewSide) => {
    setWorking(side.version.id);
    setError(null);
    const result = await backend.keep(gameKey, side.version.id);
    setWorking(null);
    if (result.ok) setDone(result.data);
    else setError(result.error);
    onChanged();
    load();
  };

  const confirm = (side: ReviewSide) =>
    showModal(
      <ConfirmModal
        strTitle={t.keepTitle(device(side))}
        strDescription={side.here ? t.keepHere : t.keepOther}
        strOKButtonText={t.keepThis}
        strCancelButtonText={t.cancel}
        onOK={() => keep(side)}
      />,
    );

  const undo = async () => {
    setWorking('undo');
    const result = await backend.undo(gameKey);
    setWorking(null);
    if (result.ok) setDone(result.data);
    else setError(result.error);
    onChanged();
  };

  const now = Date.now();
  return (
    <ModalRoot closeModal={closeModal} onCancel={closeModal}>
      <DialogHeader>{t.reviewTitle}</DialogHeader>
      <DialogBody>
        {!review && !error && <p>{t.loading}</p>}
        {review && (
          <div style={{ display: 'flex', alignItems: 'center', gap: 12, marginBottom: 12 }}>
            <Thumb game={{ key: gameKey, name: review.name, steamAppId: appId }} size={48} />
            <div>
              <div style={{ fontSize: 18, fontWeight: 600 }}>{review.name}</div>
              <div style={{ opacity: 0.8 }}>
                {done
                  ? done.message
                  : !review.needsReview
                    ? t.reviewDone
                    : review.sides.length > 1
                      ? t.reviewIntro
                      : t.reviewOnlyOne}
              </div>
            </div>
          </div>
        )}
        {error && <Note tone="warn">{error}</Note>}
        {done?.undoKey && (
          <DialogButton style={{ marginBottom: 12 }} disabled={working !== null} onClick={undo}>
            {t.undo}
          </DialogButton>
        )}
        {review && review.needsReview && !done && (
          <Focusable flow-children="horizontal" style={{ display: 'flex', gap: 12 }}>
            {review.sides.map((side) => (
              <div
                key={side.version.id}
                style={{
                  flex: 1,
                  display: 'flex',
                  flexDirection: 'column',
                  gap: 6,
                  padding: 12,
                  borderRadius: 6,
                  background: 'rgba(255, 255, 255, 0.06)',
                  border: side.version.current ? `2px solid ${COLORS.busy}` : '2px solid transparent',
                }}
              >
                <div style={{ fontSize: 13, opacity: 0.7, textTransform: 'uppercase' }}>
                  {side.version.current ? t.sideCurrent : t.sideOther}
                </div>
                <div style={{ fontSize: 18, fontWeight: 600 }}>{device(side)}</div>
                {side.thisDevice && <div style={{ fontSize: 13, opacity: 0.7 }}>{t.thisDevice}</div>}
                <div>
                  <strong>{relativeTime(side.version.capturedAtMs, now)}</strong>
                  <div style={{ fontSize: 13, opacity: 0.7 }}>{dayAndTime(side.version.capturedAtMs, now)}</div>
                </div>
                <div style={{ fontSize: 14 }}>
                  {size(side.version.totalSize)} · {plural(side.version.fileCount, 'fichier', 'fichiers')}
                </div>
                {side.version.label && <div style={{ fontSize: 14 }}>« {side.version.label} »</div>}
                <div style={{ fontSize: 14, color: COLORS.ok, visibility: side.here ? 'visible' : 'hidden' }}>
                  ✓ {t.onThisDevice}
                </div>
                <DialogButton disabled={working !== null} onClick={() => confirm(side)}>
                  {working === side.version.id ? t.keeping : t.keepThis}
                </DialogButton>
              </div>
            ))}
          </Focusable>
        )}
      </DialogBody>
    </ModalRoot>
  );
}
