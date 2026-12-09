import { plural } from './format';

export const t = {
  app: 'SaveSync',
  notRunning: "SaveSync n'est pas lancé",
  notRunningHelp: 'Il sauvegarde vos jeux à leur fermeture et récupère vos parties des autres appareils.',
  start: 'Démarrer SaveSync',
  starting: 'Démarrage…',
  setupDesktop: 'Terminez la configuration dans SaveSync, en mode Bureau.',
  backupNow: 'Sauvegarder maintenant',
  backingUp: 'Sauvegarde…',
  toCheck: 'À vérifier',
  recent: 'Jeux récents',
  noGames: "Aucun jeu avec des sauvegardes trouvé pour l'instant.",
  loading: 'Chargement…',
  retry: 'Réessayer',
  close: 'Fermer',
  cancel: 'Annuler',
  undo: 'Annuler la restauration',
  waitingLine: 'Une version attend',
  stateBusy: 'en cours…',
  stateQueued: 'en attente',
  stateNew: 'pas encore sauvegardé',
  stateReview: 'À vérifier',
  stateConflict: 'Deux parties différentes',
  waiting: (count: number) =>
    count > 0
      ? `${plural(count, 'jeu sera sauvegardé', 'jeux seront sauvegardés')} dès son retour`
      : 'Les sauvegardes partiront dès son retour',
  batchDone: (done: number, queued: number, failed: number) => {
    if (failed > 0) return `${plural(failed, "jeu n'a pas pu être sauvegardé", "jeux n'ont pas pu être sauvegardés")}.`;
    if (queued > 0) return `Serveur injoignable : ${plural(queued, 'jeu partira', 'jeux partiront')} dès son retour.`;
    return done > 0 ? 'Tout est sauvegardé.' : 'Rien à sauvegarder pour le moment.';
  },

  saved: (when: string) => `Sauvegardé ${when}`,
  chooseGame: 'Choisir la partie à garder',
  versions: 'Dernières versions',
  noVersions: "Aucune version sur le serveur pour l'instant.",
  unreachable: "Serveur injoignable : les versions s'afficheront à son retour.",
  moreInApp: 'Les versions plus anciennes sont dans SaveSync, en mode Bureau.',
  current: 'actuelle',
  restore: 'Restaurer',
  manualWaiting: (device: string | null, unwatched: boolean) =>
    unwatched
      ? `Une version de ${device ?? 'un autre appareil'} attend : SaveSync ne sait pas si ce jeu est ouvert. Fermez-le, puis restaurez-la.`
      : `Une version de ${device ?? 'un autre appareil'} attend : elle contient des fichiers inhabituels pour une sauvegarde, vérifiez-la avant de la restaurer.`,
  checkVersion: 'Vérifier cette version',
  retrievedLine: (device: string | null, when: string) =>
    device ? `Récupéré depuis ${device} · ${when}` : `Récupéré · ${when}`,
  asideFound: (kind: string, modified: string | null) =>
    kind === 'first_launch'
      ? 'Les fichiers créés par votre premier lancement sur cet appareil ont été remplacés.'
      : `Les fichiers d'une ancienne installation trouvés sur cet appareil${modified ? ` (modifiés le ${modified})` : ''} ont été remplacés.`,
  asideUntil: (until: string) => `Vous pouvez les reprendre jusqu'au ${until}.`,
  asideInVersions: 'Ils restent dans les versions : vous pouvez les reprendre.',
  takeAside: 'Reprendre ces fichiers',
  taking: 'Reprise des fichiers…',
  closeToTake: 'Fermez le jeu pour reprendre ces fichiers.',
  forgetAside: 'Ne plus les garder',
  takeTitle: (kind: string) =>
    kind === 'first_launch'
      ? 'Reprendre les fichiers de votre premier lancement ?'
      : "Reprendre les fichiers trouvés à l'installation ?",
  takeBody:
    "Ils deviendront votre partie sur cet appareil, puis sur vos autres appareils. La partie actuelle reste dans les versions : rien n'est supprimé.",
  takeEndsReview:
    'Ce jeu attend aussi votre choix entre deux parties : reprendre ces fichiers y met fin, les deux parties restent dans les versions.',
  forgetTitle: (kind: string) =>
    kind === 'first_launch'
      ? 'Ne plus garder les fichiers de votre premier lancement ?'
      : "Ne plus garder les fichiers trouvés à l'installation ?",
  forgetCopy: (size: string | null) =>
    `La copie de ces fichiers que SaveSync garde sur cet appareil${size ? ` (${size})` : ''} sera effacée. Votre partie actuelle n'est pas touchée.`,
  forgetStillThere: 'Ils restent dans les versions du serveur, qui pourra les effacer au fil des nouvelles sauvegardes.',
  forgetGone: 'Le serveur ne les garde plus : vous ne pourrez plus les reprendre.',
  forgetUnreachable: "Le serveur est injoignable : s'il ne les garde plus, vous ne pourrez plus les reprendre.",

  previewTitle: (when: string) => `Restaurer la version ${when} ?`,
  blockedTitle: "Restauration impossible pour l'instant",
  preparing: "Préparation de l'aperçu…",
  alreadyThere: 'Les fichiers de cet appareil sont déjà ceux de cette version : rien à restaurer.',
  currentKept: 'La version actuelle reste gardée sur le serveur.',
  savesFirst: "Vos sauvegardes actuelles seront d'abord envoyées au serveur.",
  undoable: 'Les fichiers remplacés restent récupérables pendant 30 jours : « Annuler la restauration » les remet en place.',
  unusualTitle: 'Fichiers inhabituels pour une sauvegarde',
  unusualHelp:
    "Restaurez seulement si vous savez d'où vient cette version : un programme ou un fichier hors des dossiers de sauvegarde du jeu peut être dangereux.",
  steamCloudExplain:
    'Restaurer quand même remplace les fichiers que Steam Cloud a mis en place : à réserver au cas où ils sont abîmés.',
  restoreAnyway: 'Restaurer quand même',
  restoring: 'Restauration…',

  reviewTitle: 'Deux parties différentes',
  reviewIntro:
    "Deux appareils ont sauvegardé des parties différentes de ce jeu. Choisissez celle à garder : l'autre reste dans les versions, rien n'est supprimé.",
  reviewOnlyOne:
    "L'autre partie n'est plus gardée sur le serveur. Gardez celle-ci pour que ce jeu ne soit plus à vérifier.",
  reviewDone: 'Plus rien à vérifier pour ce jeu : une partie a déjà été choisie.',
  sideCurrent: 'Version actuelle',
  sideOther: 'Autre partie',
  thisDevice: 'Cet appareil',
  removedDevice: 'Appareil retiré',
  onThisDevice: 'Sur cet appareil en ce moment',
  keepThis: 'Garder celle-ci',
  keeping: 'Un instant…',
  keepTitle: (device: string) => `Garder la partie de ${device} ?`,
  keepHere: "L'autre partie reste dans les versions du serveur : rien n'est supprimé.",
  keepOther:
    "Les fichiers de cet appareil sont copiés avant d'être remplacés : « Annuler la restauration » les remet en place. L'autre partie reste dans les versions.",

  launchTitle: 'Option de lancement Steam',
  launchHelp: 'Pour récupérer la dernière partie juste avant de jouer, même si SaveSync est fermé.',
  launchAdd: "Ajouter l'option de lancement",
  launchUpdate: "Mettre à jour l'option de lancement",
  launchActive: "L'option de lancement SaveSync est en place pour ce jeu.",
  launchConfirm: 'Les options de lancement de ce jeu deviendront :',
  launchApply: 'Appliquer',
  launchDone: 'Option de lancement ajoutée.',
  launchManual: (line: string) =>
    `Dans les propriétés du jeu, Général › Options de lancement, saisissez : ${line}`,
  launchNonSteam: "Pour ce jeu, ajoutez l'option de lancement depuis SaveSync, en mode Bureau.",

  toastReview: (name: string) => `Deux parties différentes de « ${name} » : choisissez celle à garder.`,
  toastError: (name: string, message: string | null) =>
    message ? `« ${name} » n'a pas pu être sauvegardé : ${message}` : `« ${name} » n'a pas pu être sauvegardé.`,
  toastNeedsLink: "Cet appareil n'a plus accès à votre serveur : reliez-le à nouveau dans SaveSync, en mode Bureau.",
};
