import { plural } from './format';

export const t = {
  app: 'SaveSync',
  back: 'Retour',
  settings: 'Réglages',
  cancel: 'Annuler',
  retry: 'Réessayer',
  continue: 'Continuer',
  finish: 'Terminer',
  close: 'Fermer',
  backupNow: 'Sauvegarder maintenant',
  loading: 'Chargement…',

  searching: 'Recherche de votre serveur…',
  searchingHint: 'Quelques secondes au plus.',
  foundOne: 'Serveur trouvé',
  foundMany: 'Serveurs trouvés',
  useServer: 'Utiliser ce serveur',
  alreadyLinked: 'Cet appareil y était relié',
  otherAddress: 'Indiquer une autre adresse',
  notFound: 'Aucun serveur trouvé',
  checksIntro: 'Vérifiez que :',
  checkOn: 'le serveur SaveSync est allumé ;',
  checkNetwork: 'cet appareil est sur le même réseau que lui ;',
  checkVpn: 'aucun VPN ni réseau invité ne les sépare.',
  addressLabel: 'Adresse du serveur',
  addressPlaceholder: 'tower ou 192.168.1.20',
  addressHint: 'Son nom, son adresse IP ou son URL.',
  connect: 'Se connecter',
  connecting: 'Connexion au serveur…',
  authorizeTitle: 'Autorisez cet appareil',
  authorizeHelp:
    "Vérifiez que ce code est identique dans l'interface web du serveur, puis cliquez sur Autoriser.",
  waitingApproval: 'En attente de votre autorisation…',
  deviceNameIs: 'Cet appareil apparaîtra sous le nom',
  renameDevice: 'Changer le nom',
  deviceNameLabel: "Nom de l'appareil",
  newCode: 'Obtenir un nouveau code',
  rejected: 'Le serveur a refusé cet appareil.',
  expired: 'Le code a expiré avant votre autorisation.',
  startAgain: 'Recommencer',

  lookingForGames: 'Recherche de vos jeux…',
  lookingForGamesHint: 'La première fois, cela peut prendre une minute.',
  backupAll: 'Tout sauvegarder',
  restoreAll: 'Tout restaurer',
  chooseGames: 'Choisir les jeux',
  later: 'Plus tard',
  noGamesYet: "Aucun jeu avec des sauvegardes trouvé pour l'instant",
  noGamesYetHelp:
    'SaveSync surveille les jeux de cet appareil et sauvegardera ceux qui apparaissent. Si Steam est installé dans un dossier inhabituel, indiquez-le dans les réglages.',
  allSaved: 'Tout est sauvegardé',
  watchingNow: 'SaveSync veille désormais sur vos parties : chaque jeu est sauvegardé après sa fermeture.',
  backingUp: 'Sauvegarde de vos jeux…',
  restoring: 'Restauration de vos jeux…',
  nothingToRestore: 'Rien à restaurer maintenant',
  nothingToRestoreHelp:
    'Les jeux de cet appareil ont déjà leurs sauvegardes. Les autres pourront être restaurés depuis leur fiche une fois installés.',
  restoreSelected: 'Restaurer la sélection',
  waitingForInstall: 'Pas encore installés ici',
  associateLater:
    'Les jeux ajoutés à la main sur vos autres appareils attendent que vous choisissiez leur dossier, depuis la liste de vos jeux.',

  upToDateGames: 'Vos jeux',
  untracked: (count: number) => `${plural(count, 'jeu non suivi', 'jeux non suivis')}`,
  emptyList: 'Aucun jeu avec des sauvegardes trouvé',
  emptyListHelp:
    'SaveSync cherche les jeux de Steam, Heroic, Lutris, Epic Games Launcher et GOG Galaxy. Si Steam est installé ailleurs, indiquez son dossier dans les réglages ; pour un autre jeu, ajoutez-le à la main.',
  openSettings: 'Ouvrir les réglages',
  addGame: 'Ajouter un jeu',
  addGameTitle: 'Ajouter un jeu',
  addGameHelp:
    "Pour un jeu que SaveSync ne trouve pas tout seul : choisissez le dossier où il range ses sauvegardes, tout ce qu'il contient sera sauvegardé.",
  saveFolder: 'Dossier des sauvegardes',
  chooseFolder: 'Choisir le dossier',
  changeFolder: 'Changer',
  noFolderYet: 'Aucun dossier choisi',
  gameNameField: 'Nom du jeu',
  gameNameHelp: 'Le même nom sur vos autres appareils retrouve ce jeu.',
  add: 'Ajouter',
  toAssociate: 'Ajoutés sur vos autres appareils',
  associateLine: (device: string | null) =>
    device ? `Ajouté à la main sur ${device}` : 'Ajouté à la main sur un autre appareil',
  associateAction: 'Choisir le dossier',
  associateHelp: (device: string | null) =>
    `Ce jeu a été ajouté à la main sur ${device ?? 'un autre appareil'}. Choisissez son dossier de sauvegarde sur cet appareil : sa dernière version y sera restaurée, après une copie des fichiers déjà présents.`,
  associateLong: 'Choisir le dossier de sauvegarde sur cet appareil',
  associate: 'Utiliser ce dossier',
  relinkAction: 'Relier à nouveau',
  setupAction: 'Terminer la configuration',

  stateBusy: 'en cours…',
  stateReview: 'À vérifier',
  stateQueued: 'en attente',
  stateNew: 'pas encore sauvegardé',
  stateError: 'À vérifier',

  saved: (when: string) => `Sauvegardé ${when}`,
  versions: 'Versions',
  versionCount: (count: number) => plural(count, 'version', 'versions'),
  current: 'Actuelle',
  pinned: 'Épinglée',
  conflict: "Gardée lors d'un conflit",
  preRestore: 'Avant restauration',
  manual: 'Manuelle',
  restoreThis: 'Restaurer',
  restoreThisLabel: (when: string) => `Restaurer la version ${when}`,
  moreVersions: 'Voir plus de versions',
  noVersions: "Aucune version sur le serveur pour l'instant.",
  serverUnreachable: "Serveur injoignable : les versions s'afficheront à son retour.",
  reviewHelp:
    "Deux parties différentes ont été sauvegardées. La dernière arrivée est l'actuelle ; l'autre est gardée dans les versions ci-dessous.",
  compare: 'Comparer les deux parties',
  steamCloudNote:
    'Steam Cloud suit aussi ce jeu : SaveSync en garde une copie, sans la remettre en place automatiquement.',
  confirmNote: 'Emplacement trouvé par déduction : vérifiez-le dans « Avancé ».',
  lastRestore: (when: string, seq: number | null) =>
    seq === null ? `Fichiers d'avant remis en place ${when}` : `Version n° ${seq} restaurée ${when}`,
  retrievedFrom: (device: string | null, when: string) =>
    device ? `Récupéré depuis ${device} ${when}` : `Partie la plus récente récupérée ${when}`,
  retrievedLine: (device: string | null, when: string) =>
    device ? `Récupéré depuis ${device} · ${when}` : `Récupéré · ${when}`,
  undo: 'Annuler',
  undoRestore: 'Annuler la restauration',
  asideFound: (kind: string, modified: string | null) =>
    kind === 'first_launch'
      ? 'Les fichiers créés par votre premier lancement sur cet appareil ont été remplacés.'
      : `Les fichiers d'une ancienne installation trouvés sur cet appareil${modified ? ` (modifiés le ${modified})` : ''} ont été remplacés.`,
  asideUntil: (until: string) => `Vous pouvez les reprendre jusqu'au ${until}.`,
  asideInVersions: 'Ils restent dans les versions : vous pouvez les reprendre.',
  takeAside: 'Reprendre ces fichiers',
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
  interrupted: "Une restauration a été interrompue. Vos fichiers d'avant sont gardés sur cet appareil.",
  putBack: "Remettre les fichiers d'avant",
  advanced: 'Avancé',
  openFolder: 'Ouvrir le dossier des sauvegardes',
  locations: 'Emplacements des fichiers',
  moreLocations: (count: number) => `… et ${plural(count, 'autre fichier', 'autres fichiers')}`,
  gameId: 'Identifiant du jeu',
  launcher: 'Trouvé par',
  otherKeys: 'Aussi connu sous',
  steamCloudLocations: 'Emplacements lus dans les informations Steam Cloud du jeu.',
  removeGame: 'Retirer ce jeu de cet appareil',
  removeTitle: (name: string) => `Retirer « ${name} » de cet appareil ?`,
  removeBody:
    "Il ne sera plus sauvegardé ici. Rien n'est supprimé : ses fichiers restent sur cet appareil et ses versions sur le serveur.",
  remove: 'Retirer',
  restored: 'Restauré',

  reviewTitle: 'Deux parties différentes',
  reviewIntro:
    "Deux appareils ont sauvegardé des parties différentes de ce jeu. Choisissez celle à garder : l'autre reste dans les versions, rien n'est supprimé.",
  reviewOnlyOne:
    "L'autre partie n'est plus gardée sur le serveur. Gardez celle-ci pour que ce jeu ne soit plus à vérifier.",
  reviewDone: 'Plus rien à vérifier pour ce jeu : une partie a déjà été choisie.',
  reviewSafety:
    "Si vous gardez la partie d'un autre appareil, les fichiers de celui-ci sont copiés avant d'être remplacés : « Annuler » les remet en place.",
  sideCurrent: 'Version actuelle',
  sideOther: 'Autre partie',
  thisDevice: 'cet appareil',
  removedDevice: 'Appareil retiré',
  onThisDevice: 'Sur cet appareil en ce moment',
  savedOn: 'Sauvegardée',
  sizeLabel: 'Taille',
  filesLabel: 'Fichiers',
  keepThis: 'Garder celle-ci',
  keeping: 'Un instant…',
  keepThisLabel: (device: string, when: string) => `Garder la partie de ${device} sauvegardée ${when}`,

  versionOptions: 'Étiquette et épingle',
  versionOptionsLabel: (when: string) => `Étiqueter ou épingler la version ${when}`,
  versionTitle: (when: string) => `Version ${when}`,
  labelField: 'Étiquette',
  labelPlaceholder: 'Par exemple : avant le boss final',
  pinField: 'Épingler cette version',
  pinHelp: "Une version épinglée n'est jamais supprimée automatiquement.",
  save: 'Enregistrer',
  versionSaved: 'Version mise à jour',

  unusualTitle: 'Fichiers inhabituels pour une sauvegarde',
  unusualHelp:
    "Restaurez seulement si vous savez d'où vient cette version : un programme ou un fichier hors des dossiers de sauvegarde du jeu peut être dangereux.",
  unusualProgram: 'programme ou raccourci',
  unusualOutside: 'hors des dossiers de sauvegarde du jeu',
  manualWaiting: (device: string | null, unwatched: boolean) =>
    unwatched
      ? `Une version de ${device ?? 'un autre appareil'} attend : SaveSync ne peut pas savoir si ce jeu est ouvert, elle n'est donc pas mise en place automatiquement. Fermez le jeu, puis restaurez-la.`
      : `Une version de ${device ?? 'un autre appareil'} n'a pas été mise en place automatiquement : elle contient des fichiers inhabituels pour une sauvegarde, ou les dossiers de ce jeu sont à confirmer.`,
  checkVersion: 'Vérifier cette version',

  previewTitle: (when: string) => `Restaurer la version ${when} ?`,
  preparing: "Préparation de l'aperçu…",
  blockedTitle: "Restauration impossible pour l'instant",
  restoreAnyway: 'Restaurer quand même',
  steamCloudExplain:
    'Restaurer quand même remplace les fichiers que Steam Cloud a mis en place : à réserver au cas où ils sont abîmés.',
  alreadyThere: 'Les fichiers de cet appareil sont déjà ceux de cette version : rien à restaurer.',
  currentKept: 'La version actuelle reste gardée sur le serveur.',
  savesFirst: "Vos sauvegardes actuelles seront d'abord envoyées au serveur.",
  undoable: 'Les fichiers remplacés restent récupérables pendant 30 jours : le bouton Annuler les remet en place.',
  kept: (count: number) =>
    `${plural(count, 'fichier', 'fichiers')} de cet appareil, absent${count > 1 ? 's' : ''} de cette version, ${count > 1 ? 'restent' : 'reste'} en place.`,
  registryRestored: 'Le registre Windows de ce jeu est aussi remis en place :',
  ignoredTitle: 'Non restauré sur cet appareil',
  ignoredHelp:
    "Ces éléments de la version ne font pas partie des emplacements connus de ce jeu ici, ou viennent d'une version plus récente de SaveSync : ils ne sont pas écrits.",
  showFiles: 'Voir les fichiers',
  moreFiles: (count: number) => `… et ${plural(count, 'autre', 'autres')}`,
  added: 'ajouté',
  replaced: 'remplacé',
  restore: 'Restaurer',
  restoringOne: 'Restauration…',

  server: 'Serveur',
  linked: 'relié',
  change: 'Changer',
  unlinkTitle: (server: string) => `Délier cet appareil de ${server} ?`,
  unlinkBody:
    "Rien n'est supprimé sur le serveur : vos versions y restent. Vous pourrez ensuite relier cet appareil à un serveur.",
  unlink: 'Délier',
  deviceName: "Nom de l'appareil",
  deviceNameHelp: "Choisi lors de la liaison, visible dans l'interface web du serveur.",
  autostart: "Démarrer avec l'ordinateur",
  autostartHelp: 'SaveSync se lance caché dans la zone de notification.',
  notifications: 'Notifications',
  notifyProblems: 'Problèmes seulement',
  notifyAll: 'Toutes',
  notifyNone: 'Aucune',
  autoRetrieve: 'Récupérer automatiquement les sauvegardes de vos autres appareils',
  autoRetrieveHelp:
    'Quand un autre appareil a sauvegardé une partie plus récente, elle est mise en place ici, jeu fermé. Vos fichiers sont toujours copiés avant.',
  launchOption: 'Option de lancement Steam',
  launchOptionHelp:
    'Pour récupérer la dernière partie juste avant de jouer, même si SaveSync est fermé : dans Steam, Propriétés du jeu › Options de lancement, collez :',
  copy: 'Copier',
  copied: 'Copié',
  theme: 'Thème',
  themeSystem: 'Système',
  themeLight: 'Clair',
  themeDark: 'Sombre',
  steamFolder: 'Dossier de Steam',
  steamFound: 'Trouvé :',
  steamNotFound: "Steam n'a pas été trouvé sur cet appareil.",
  steamFolderLabel: 'Autre dossier de Steam',
  useFolder: 'Utiliser ce dossier',
  autoDetect: 'Recherche automatique',
  openDataFolder: "Ouvrir le dossier des données de l'app",
  appVersion: (version: string) => `SaveSync ${version}`,
};

export function serverLine(server: string | null): string {
  return server ? `Serveur ${server}` : '';
}
