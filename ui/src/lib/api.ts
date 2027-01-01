import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';

export type Health = 'unlinked' | 'setup' | 'needs_link' | 'busy' | 'offline' | 'attention' | 'up_to_date';

export interface StatusView {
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
}

export interface ServerChoice {
  index: number;
  name: string;
  address: string;
  linked: boolean;
}

export interface FoundServer {
  name: string;
  address: string;
  deviceName: string;
}

export interface PairingView {
  code: string;
  deviceName: string;
  serverName: string;
  expiresAtMs: number;
}

export type PairingResult =
  | { outcome: 'approved'; serverName: string }
  | { outcome: 'rejected' }
  | { outcome: 'expired' }
  | { outcome: 'failed'; message: string };

export type RowState = 'busy' | 'error' | 'review' | 'queued' | 'pending' | 'ok' | 'new' | 'missing';

export interface RetrievedView {
  deviceName: string | null;
  atMs: number;
  seq: number;
}

export interface GameRow {
  key: string;
  name: string;
  state: RowState;
  lastBackupMs: number | null;
  message: string | null;
  retrieved: RetrievedView | null;
  lastSeenMs: number | null;
  pendingFrom: string | null;
}

export interface UntrackedRow {
  key: string;
  name: string;
  reason: string;
  canChoose: boolean;
  suggested: boolean;
}

export interface AssociateRow {
  key: string;
  name: string;
  deviceName: string | null;
  lastBackupMs: number | null;
}

export type AddMode = { kind: 'add' } | { kind: 'associate'; key: string; name: string; deviceName: string | null };

export interface DashboardView {
  games: GameRow[];
  untracked: UntrackedRow[];
  toAssociate: AssociateRow[];
  scanned: boolean;
}

export type VersionReason = 'auto' | 'manual' | 'conflict' | 'pre_restore' | 'other';

export interface VersionView {
  id: string;
  seq: number;
  createdAtMs: number;
  capturedAtMs: number;
  deviceName: string | null;
  reason: VersionReason;
  pinned: boolean;
  label: string | null;
  archive: boolean;
  fileCount: number;
  totalSize: number;
  current: boolean;
}

export interface LocationView {
  logical: string;
  path: string;
  size: number;
}

export interface LastRestoreView {
  createdAtMs: number;
  versionSeq: number | null;
  finished: boolean;
  retrieved: boolean;
  retrievedFrom: string | null;
  aside: boolean;
}

export interface AsideView {
  fromDevice: string | null;
  filesModifiedMs: number | null;
  untilMs: number;
  versionId: string | null;
  versionSeq: number;
  copyPresent: boolean;
  copySize: number | null;
  versionPresent: boolean | null;
  gameRunning: boolean;
}

export interface PlaceToConfirm {
  pattern: string;
  path: string;
  /** `null` : trouvé par déduction sur cet appareil, ou appareil inconnu. */
  deviceName: string | null;
  foundHere: boolean;
}

export interface ChosenFolder {
  pattern: string;
  path: string;
  kept: boolean;
}

export interface FolderPreview {
  folder: string;
  files: number;
  size: number;
  names: string[];
  newestMs: number | null;
  onServer: boolean;
  replaces: boolean;
}

export interface SuggestedFolder {
  folder: string;
  short: string;
  files: number;
  modifiedMs: number | null;
}

export interface Suggestions {
  folders: SuggestedFolder[];
  /** La prochaine partie de ce jeu sera observée. */
  watched: boolean;
  /** La dernière partie l'a été, sans rien à proposer. */
  foundNothing: boolean;
  fromSteam: boolean;
  /** Le jeu range ses fichiers comme sous Windows, Proton compris. */
  windows: boolean;
}

export interface GameDetailView {
  key: string;
  name: string;
  state: RowState;
  message: string | null;
  lastSeenMs: number | null;
  lastBackupMs: number | null;
  versionCount: number | null;
  size: number;
  versions: VersionView[];
  moreVersions: boolean;
  reachable: boolean;
  steamCloud: boolean;
  needsConfirmation: boolean;
  toConfirm: PlaceToConfirm[];
  chosen: ChosenFolder[];
  /** Écartés ici, mais connus depuis de SaveSync : de nouveau sauvegardés. */
  resumed: string[];
  canChoose: boolean;
  tooManyFiles: boolean;
  untracked: string | null;
  suggested: boolean;
  lastRestore: LastRestoreView | null;
  retrieved: RetrievedView | null;
  aside: AsideView | null;
  choice: boolean;
  manualWaiting: VersionView | null;
  manualUnwatched: boolean;
  locations: LocationView[];
  moreLocations: number;
  folder: string | null;
  foreignLocation: string | null;
  launcher: string;
  addedByHand: boolean;
  otherKeys: string[];
  steamCloudLocations: boolean;
  launch: LaunchState;
  pendingFrom: string | null;
}

export interface ReviewSideView {
  version: VersionView;
  here: boolean;
  thisDevice: boolean;
}

export interface ReviewView {
  key: string;
  name: string;
  needsReview: boolean;
  sides: ReviewSideView[];
}

export interface UnusualView {
  path: string;
  reason: 'program' | 'outside';
}

export interface FileChangeView {
  path: string;
  added: boolean;
}

export interface PreviewView {
  planId: number;
  key: string;
  gameName: string;
  version: VersionView;
  ready: boolean;
  hasChanges: boolean;
  added: number;
  replaced: number;
  unchanged: number;
  files: FileChangeView[];
  moreFiles: number;
  kept: number;
  blockers: string[];
  unusual: UnusualView[];
  registry: string[];
  ignored: string[];
  steamCloudOnly: boolean;
  savesLocalFirst: boolean;
  currentKept: boolean;
}

export type OverviewStatus =
  | 'ready'
  | 'local_differs'
  | 'up_to_date'
  | 'not_installed'
  | 'first_launch'
  | 'steam_cloud'
  | 'blocked'
  | 'unavailable';

export interface OverviewGame {
  key: string;
  name: string;
  status: OverviewStatus;
  detail: string | null;
  versionMs: number;
  restorable: boolean;
}

export type FirstRunView =
  | {
      kind: 'restore';
      serverName: string;
      total: number;
      restorable: number;
      notInstalled: number;
      toAssociate: number;
      games: OverviewGame[];
    }
  | { kind: 'backup'; serverName: string; withSaves: number }
  | { kind: 'question'; serverName: string; games: FirstLinkGame[] };

export interface FirstLinkGame {
  key: string;
  name: string;
  hereMs: number | null;
  serverMs: number;
  serverDevice: string | null;
}

export interface ProgressView {
  kind: 'backup' | 'restore';
  done: number;
  total: number;
  current: string | null;
}

export interface FailureView {
  name: string;
  message: string;
}

export interface BatchSummary {
  done: number;
  queued: number;
  failed: FailureView[];
  offline: boolean;
  waiting: string[];
}

export interface ActionDone {
  message: string;
  undoKey: string | null;
}

export type NotifyMode = 'problems' | 'all' | 'none';
export type Theme = 'system' | 'light' | 'dark';

export interface SettingsView {
  linked: boolean;
  serverName: string | null;
  serverAddress: string | null;
  deviceName: string;
  autostart: boolean;
  notifications: NotifyMode;
  autoRetrieve: boolean;
  prefill: boolean;
  prefillAvailable: boolean;
  theme: Theme;
  steamDir: string | null;
  steamFound: string[];
  dataDir: string;
  appVersion: string;
  attribution: string;
  manifestUsed: boolean;
  launchOptions: LaunchOptionsView;
}

export type LaunchState = 'active' | 'refused' | 'waiting' | 'unreadable' | 'steamCloud' | 'sandboxed' | 'off' | 'none';

export interface LaunchOptionsView {
  enabled: boolean;
  offer: boolean;
  removing: boolean;
  removalFailed: boolean;
  unreadable: boolean;
  sandboxed: boolean;
  waiting: number;
  active: number;
  launcherMissing: boolean;
}

export const api = {
  getStatus: () => invoke<StatusView>('get_status'),
  discoverServers: () => invoke<ServerChoice[]>('discover_servers'),
  chooseServer: (index: number) => invoke<FoundServer>('choose_server', { index }),
  checkAddress: (address: string) => invoke<FoundServer>('check_address', { address }),
  startPairing: (deviceName: string | null) => invoke<PairingView>('start_pairing', { deviceName }),
  cancelPairing: () => invoke<void>('cancel_pairing'),
  firstRun: () => invoke<FirstRunView>('first_run'),
  finishFirstRun: () => invoke<void>('finish_first_run'),
  answerFirstLink: (keepHere: boolean) => invoke<BatchSummary>('answer_first_link', { keepHere }),
  choosePart: (key: string, keepHere: boolean) => invoke<ActionDone>('choose_part', { key, keepHere }),
  backupAll: () => invoke<BatchSummary>('backup_all'),
  restoreAll: (keys: string[] | null) => invoke<BatchSummary>('restore_all', { keys }),
  listGames: () => invoke<DashboardView>('list_games'),
  gameDetail: (key: string) => invoke<GameDetailView>('game_detail', { key }),
  pickFolder: (key: string | null = null) => invoke<string | null>('pick_folder', { key }),
  addGame: (name: string, folder: string) => invoke<ActionDone>('add_game', { name, folder }),
  associateGame: (key: string, folder: string) => invoke<ActionDone>('associate_game', { key, folder }),
  removeGame: (key: string) => invoke<ActionDone>('remove_game', { key }),
  gameVersions: (key: string, beforeSeq: number) => invoke<VersionView[]>('game_versions', { key, beforeSeq }),
  backupGame: (key: string) => invoke<ActionDone>('backup_game', { key }),
  planRestore: (key: string, version: string, steamCloud: boolean) =>
    invoke<PreviewView>('plan_restore', { key, version, steamCloud }),
  applyRestore: (planId: number) => invoke<ActionDone>('apply_restore', { planId }),
  undoRestore: (key: string) => invoke<ActionDone>('undo_restore', { key }),
  reviewGame: (key: string) => invoke<ReviewView>('review_game', { key }),
  keepVersion: (key: string, version: string) => invoke<ActionDone>('keep_version', { key, version }),
  takeAside: (key: string) => invoke<ActionDone>('take_aside', { key }),
  forgetAside: (key: string) => invoke<ActionDone>('forget_aside', { key }),
  confirmPlace: (key: string, pattern: string) => invoke<ActionDone>('confirm_place', { key, pattern }),
  refusePlace: (key: string, pattern: string) => invoke<ActionDone>('refuse_place', { key, pattern }),
  checkFolder: (key: string, folder: string) => invoke<FolderPreview>('check_folder', { key, folder }),
  suggestedFolders: (key: string) => invoke<Suggestions>('suggested_folders', { key }),
  chooseFolder: (key: string, folder: string, replaced: string | null) =>
    invoke<ActionDone>('choose_folder', { key, folder, replaced }),
  withdrawFolder: (key: string, pattern: string) => invoke<ActionDone>('withdraw_folder', { key, pattern }),
  hideMissing: (key: string) => invoke<ActionDone>('hide_missing', { key }),
  updateVersion: (key: string, version: string, pinned: boolean | null, label: string | null) =>
    invoke<VersionView>('update_version', { key, version, pinned, label }),
  openSaveFolder: (key: string) => invoke<void>('open_save_folder', { key }),
  openForeignFolder: (key: string) => invoke<void>('open_foreign_folder', { key }),
  exportDiagnostic: (key: string | null = null) => invoke<DiagnosticSaved>('export_diagnostic', { key }),
  gameDiagnostic: (key: string) => invoke<string>('game_diagnostic', { key }),
  openDiagnosticFolder: () => invoke<void>('open_diagnostic_folder'),
  openDataFolder: () => invoke<void>('open_data_folder'),
  getSettings: () => invoke<SettingsView>('get_settings'),
  setAutostart: (enabled: boolean) => invoke<void>('set_autostart', { enabled }),
  setNotifications: (mode: NotifyMode) => invoke<void>('set_notifications', { mode }),
  setAutoRetrieve: (enabled: boolean) => invoke<void>('set_auto_retrieve', { enabled }),
  setPrefill: (enabled: boolean) => invoke<void>('set_prefill', { enabled }),
  setAutoOptions: (enabled: boolean) => invoke<void>('set_auto_options', { enabled }),
  removeLaunchOptions: () => invoke<number>('remove_launch_options'),
  reinstateLaunchOption: (key: string) => invoke<void>('reinstate_launch_option', { key }),
  activateLaunchOptions: () => invoke<void>('activate_launch_options'),
  setTheme: (theme: Theme) => invoke<void>('set_theme', { theme }),
  setSteamDir: (path: string | null) => invoke<void>('set_steam_dir', { path }),
  unlink: () => invoke<void>('unlink'),
};

export function on<T>(event: string, handler: (payload: T) => void): Promise<UnlistenFn> {
  return listen<T>(event, (e) => handler(e.payload));
}

export interface DiagnosticSaved {
  folder: string;
  fileName: string;
}

export function errorText(error: unknown): string {
  if (typeof error === 'string') return error;
  if (error instanceof Error) return error.message;
  return 'Une erreur inattendue est survenue.';
}
