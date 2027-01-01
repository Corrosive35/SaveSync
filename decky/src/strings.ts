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
  stateMissing: 'Sauvegarde introuvable sur cet appareil',
  missingSeen: (date: string) => `Trouvée ici pour la dernière fois le ${date}.`,
  putBackServer: 'Remettre la partie du serveur',
  placesHelp:
    'Emplacements à confirmer : regardez si vous reconnaissez le dossier de ce jeu. Avant de confirmer, mettez SaveSync à jour sur tous vos appareils.',
  placeFrom: (device: string | null, foundHere: boolean) => {
    if (!foundHere)
      return `Proposé par ${device ?? 'un autre de vos appareils'}. Rien n'y est lu ni envoyé avant votre confirmation : dans le doute, ne faites rien.`;
    const found = device ? `Proposé par ${device}, et trouvé aussi sur cet appareil` : 'Emplacement deviné sur cet appareil';
    return `${found}. Il est sauvegardé dès que possible, sans attendre votre réponse. Confirmez si ce sont bien les sauvegardes du jeu. Sinon, refusez-le dans SaveSync, en mode Bureau.`;
  },
  placeFiles: (pattern: string, deep: boolean) => {
    const files = /^\*+$/.test(pattern) ? 'Tous les fichiers' : `Les fichiers ${pattern.replace(/^\*(?=\.[^*?]+$)/, '')}`;
    return `${files} de ce dossier${deep ? ' et de ses sous-dossiers' : ''} :`;
  },
  confirmPlace: 'Confirmer cet emplacement',
  confirming: "Confirmation de l'emplacement…",
  hideMissing: 'Masquer cette alerte',
  hideMissingHelp: 'Elle reviendra si les sauvegardes réapparaissent puis disparaissent à nouveau.',
  hiding: "Masquage de l'alerte…",
  exportDiagnostic: 'Exporter le diagnostic',
  exporting: 'Export du diagnostic…',
  diagnosticSaved: (path: string) => `Diagnostic enregistré : ${path}. Vous le trouverez en mode Bureau.`,
  diagnosticFailed: (error: string) => `Le diagnostic n'a pas pu être enregistré : ${error}.`,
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
  asideFound: (device: string | null, modified: string | null, until: string | null) =>
    `${device ? `La partie de ${device}` : 'La partie la plus récente'} a été mise en place. Les fichiers qui étaient déjà ici${modified ? `, modifiés le ${modified},` : ''} ${until ? `sont gardés jusqu'au ${until}` : 'restent dans les versions du serveur'}.`,
  takeAside: 'Reprendre ces fichiers',
  taking: 'Reprise des fichiers…',
  closeToTake: 'Fermez le jeu pour reprendre ces fichiers.',
  forgetAside: 'Ne plus les garder',
  takeTitle: 'Reprendre les fichiers qui étaient sur cet appareil ?',
  takeBody:
    "Ils deviendront votre partie sur cet appareil, puis sur vos autres appareils. La partie actuelle reste dans les versions : rien n'est supprimé.",
  takeEndsReview:
    'Ce jeu attend aussi votre choix entre deux parties : reprendre ces fichiers y met fin, les deux parties restent dans les versions.',
  forgetTitle: 'Ne plus garder les fichiers qui étaient sur cet appareil ?',
  choiceText: (game: string) =>
    `Cet appareil a une partie de ${game} qui n'est pas sur le serveur. Laquelle voulez-vous continuer ?`,
  choiceServer: 'Garder la partie du serveur',
  choiceHere: 'Garder celle de cet appareil',
  choosing: 'Mise en place de votre choix…',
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

  // Récupération au lancement.
  launchTitle: 'Récupération au lancement',
  launchActive: 'Active',
  launchRefused: 'Retirée dans Steam : SaveSync ne la remet pas sans vous.',
  launchReinstate: 'Remettre',
  launchSteamCloud: 'Steam Cloud récupère déjà ce jeu au lancement.',
  launchSandboxed: 'Indisponible avec Steam installé en Flatpak ou en Snap. Ce jeu reste sauvegardé à sa fermeture.',
  launchWaiting: "Pas encore active : SaveSync s'en charge.",
  launchOff: 'Réglage désactivé. Il se change dans SaveSync, en mode Bureau.',
  launchInfo:
    'SaveSync ajoute une option de lancement à vos jeux Steam pour récupérer votre dernière partie avant de jouer. Vos options existantes sont gardées. Pour tout retirer : SaveSync, en mode Bureau.',
  understood: 'Compris',
  launchToast: (device: string | null, game: string) =>
    `Récupération de la partie de ${device ?? 'votre autre appareil'} avant de lancer « ${game} »…`,
  launchFailed: (game: string, device: string | null, reason: string) =>
    `« ${game} » démarre sans la partie de ${device ?? 'votre autre appareil'} : ${reason}. Rien n'est perdu.`,
  pendingTitle: (device: string | null) => `Partie de ${device ?? 'votre autre appareil'} en attente`,

  toastReview: (name: string) => `Deux parties différentes de « ${name} » : choisissez celle à garder.`,
  toastError: (name: string, message: string | null) =>
    message ? `« ${name} » n'a pas pu être sauvegardé : ${message}` : `« ${name} » n'a pas pu être sauvegardé.`,
  toastNeedsLink: "Cet appareil n'a plus accès à votre serveur : reliez-le à nouveau dans SaveSync, en mode Bureau.",
};
