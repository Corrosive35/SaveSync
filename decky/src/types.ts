export type Health = 'unlinked' | 'setup' | 'needs_link' | 'busy' | 'offline' | 'attention' | 'up_to_date';

export interface Status {
  health: Health;
  headline: string;
  linked: boolean;
  serverName: string | null;
  deviceName: string | null;
  lastBackupMs: number | null;
  queuedGames: number;
  review: number;
  problems: number;
  busy: string[];
  message: string | null;
  appVersion: string;
  launchOption: string | null;
}

export type RowState = 'busy' | 'error' | 'review' | 'queued' | 'ok' | 'new';

export interface Retrieved {
  deviceName: string | null;
  atMs: number;
  seq: number;
}

export type AsideKind = 'leftovers' | 'first_launch';

export interface Aside {
  kind: AsideKind;
  filesModifiedMs: number | null;
  untilMs: number;
  versionId: string | null;
  versionSeq: number;
  copyPresent: boolean;
  copySize: number | null;
  versionPresent: boolean | null;
  gameRunning: boolean;
}

export interface Game {
  key: string;
  name: string;
  state: RowState;
  lastBackupMs: number | null;
  message: string | null;
  steamAppId: number | null;
  waiting: boolean;
  retrieved: Retrieved | null;
}

export interface Games {
  games: Game[];
  scanned: boolean;
}

export interface Version {
  id: string;
  seq: number;
  createdAtMs: number;
  capturedAtMs: number;
  deviceName: string | null;
  reason: 'auto' | 'manual' | 'conflict' | 'pre_restore' | 'other';
  pinned: boolean;
  label: string | null;
  fileCount: number;
  totalSize: number;
  current: boolean;
}

export interface GameDetail {
  key: string;
  name: string;
  state: RowState;
  message: string | null;
  lastBackupMs: number | null;
  reachable: boolean;
  steamCloud: boolean;
  versions: Version[];
  moreVersions: boolean;
  manualWaiting: Version | null;
  manualUnwatched: boolean;
  retrieved: Retrieved | null;
  aside: Aside | null;
}

export interface Preview {
  planId: number;
  key: string;
  gameName: string;
  version: Version;
  ready: boolean;
  hasChanges: boolean;
  added: number;
  replaced: number;
  kept: number;
  blockers: string[];
  unusual: { path: string; reason: 'program' | 'outside' }[];
  steamCloudOnly: boolean;
  savesLocalFirst: boolean;
  currentKept: boolean;
}

export interface ReviewSide {
  version: Version;
  here: boolean;
  thisDevice: boolean;
}

export interface Review {
  key: string;
  name: string;
  needsReview: boolean;
  sides: ReviewSide[];
}

export interface ActionDone {
  message: string;
  undoKey: string | null;
}

export interface BatchSummary {
  done: number;
  queued: number;
  failed: { name: string; message: string }[];
  offline: boolean;
}

export type Result<T> = { ok: true; data: T } | { ok: false; running: boolean; error: string };
