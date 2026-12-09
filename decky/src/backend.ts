import { callable } from '@decky/api';

import type { ActionDone, BatchSummary, GameDetail, Games, Preview, Result, Review, Status } from './types';

export const backend = {
  status: callable<[], Result<Status>>('status'),
  games: callable<[], Result<Games>>('games'),
  backupAll: callable<[], Result<BatchSummary>>('backup_all'),
  backupGame: callable<[key: string], Result<ActionDone>>('backup_game'),
  game: callable<[key: string], Result<GameDetail>>('game'),
  plan: callable<[key: string, version: string, steamCloud: boolean], Result<Preview>>('plan'),
  apply: callable<[planId: number], Result<ActionDone>>('apply'),
  undo: callable<[key: string], Result<ActionDone>>('undo'),
  review: callable<[key: string], Result<Review>>('review'),
  keep: callable<[key: string, version: string], Result<ActionDone>>('keep'),
  takeAside: callable<[key: string], Result<ActionDone>>('take_aside'),
  forgetAside: callable<[key: string], Result<ActionDone>>('forget_aside'),
  startApp: callable<[], Result<null>>('start_app'),
};
