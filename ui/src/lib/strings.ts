import { longDate, plural } from './format';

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
  firstLinkTitle: (count: number, game: string) =>
    count === 1 ? `Cet appareil a déjà une partie de ${game}` : `Cet appareil a déjà des parties de ${count} jeux`,
  firstLinkText: (count: number) =>
    count === 1
      ? "Votre serveur a aussi une partie de ce jeu, venue d'un autre appareil. Laquelle voulez-vous continuer ?"
      : 'Votre serveur a aussi des parties de ces jeux, venues de vos autres appareils. Lesquelles voulez-vous continuer ?',
  keepServer: (count: number) =>
    count === 1 ? 'Celle du serveur (recommandé)' : 'Celles du serveur (recommandé)',
  keepServerHelp: 'Les parties de cet appareil restent récupérables pendant un an, jeu par jeu.',
  keepHere: (count: number) => (count === 1 ? 'Celle de cet appareil' : 'Celles de cet appareil'),
  keepHereHelp: 'Elles deviennent la partie à jour sur tous vos appareils. Celles du serveur restent dans les versions.',
  seeGames: (count: number) => `Voir les ${count} jeux`,
  firstLinkLine: (here: string | null, server: string, device: string | null) =>
    `ici : ${here ?? 'date inconnue'} · serveur : ${server}${device ? `, ${device}` : ''}`,
  firstLinkServerDone: (count: number) =>
    `${count === 1 ? '1 jeu a repris' : `${count} jeux ont repris`} la partie du serveur. Les fichiers de cet appareil sont gardés un an : vous pouvez les reprendre depuis la fiche de chaque jeu.`,
  firstLinkNoted: "C'est noté : la partie du serveur sera mise en place dès que possible.",
  firstLinkWaiting: (names: string, count: number) =>
    `En attente : ${names}. ${count === 1 ? 'Ce jeu est ouvert' : 'Ces jeux sont ouverts'}, ou SaveSync ne peut pas vérifier qu’${count === 1 ? 'il est fermé' : 'ils sont fermés'} : la partie du serveur sera mise en place dès que possible.`,
  firstLinkHereDone: (count: number) =>
    `${count === 1 ? 'La partie de cet appareil est' : `Les parties de cet appareil sont`} maintenant à jour sur tous vos appareils.`,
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
  untracked: (count: number) => `${plural(count, 'jeu', 'jeux')} sans sauvegarde trouvée`,
  untrackedToCheck: (count: number) => `${count} à vérifier`,
  missingGame: 'Un jeu manque ?',
  missingGameHelp: "S'il est dans la liste ci-dessous, choisissez son dossier. Sinon, ajoutez-le à la main.",
  emptyList: 'Aucun jeu avec des sauvegardes trouvé',
  emptyListHelp:
    'SaveSync cherche les jeux de Steam, Heroic, Lutris, Epic Games Launcher et GOG Galaxy. Si Steam est installé ailleurs, indiquez son dossier dans les réglages ; pour un autre jeu, ajoutez-le à la main.',
  emptyListChoose:
    'SaveSync a trouvé des jeux, mais pas leurs sauvegardes. Lancez un jeu et sauvegardez, ou choisissez son dossier dans la liste ci-dessous.',
  untrackedHelp:
    "Vous n'y avez pas encore joué ? Il n'y a rien à faire, SaveSync vérifiera tout seul. Sinon, indiquez où ce jeu range ses sauvegardes.",
  untrackedAgainHelp: 'Indiquez où ce jeu range ses sauvegardes.',
  tooManyHelp:
    "Rien n'est sauvegardé pour ce jeu. Choisissez le dossier où il range ses sauvegardes : seul ce dossier sera sauvegardé.",
  openSettings: 'Ouvrir les réglages',
  addGame: 'Ajouter un jeu',
  addGameTitle: 'Ajouter un jeu',
  addGameHelp:
    "Pour un jeu que SaveSync ne trouve pas du tout : choisissez le dossier où il range ses sauvegardes, tout ce qu'il contient sera sauvegardé. Si le jeu est déjà dans « jeux sans sauvegarde trouvée », choisissez plutôt son dossier depuis cette liste.",
  saveFolder: 'Dossier des sauvegardes',
  chooseFolder: 'Choisir le dossier',
  chooseFolderFor: (name: string) => `Choisir le dossier : ${name}`,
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
  stateMissing: 'Sauvegarde introuvable sur cet appareil',
  stateMissingShort: 'Introuvable',
  foundAt: 'Emplacement trouvé',
  openThisFolder: 'Ouvrir ce dossier',
  exportDiagnostic: 'Exporter le diagnostic',
  exportDiagnosticHelp:
    "Un fichier texte qui aide à comprendre un problème de sauvegarde. Il contient les noms de vos jeux et de leurs dossiers, jamais vos fichiers ni l'accès au serveur.",
  diagnosticSaved: (name: string) => `Diagnostic enregistré dans Documents : ${name}.`,
  openTheFolder: 'Ouvrir le dossier',
  copyDiagnostic: 'Copier le diagnostic',
  diagnosticCopied: 'Diagnostic copié dans le presse-papiers.',
  diagnosticFailed: (error: string) => `Le diagnostic n'a pas pu être enregistré : ${error.replace(/\.$/, '')}.`,
  putBackServer: 'Remettre la partie du serveur',
  hideMissing: 'Masquer cette alerte',
  hideMissingHelp: 'Elle reviendra si les sauvegardes réapparaissent puis disparaissent à nouveau.',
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
  placesTitle: 'Emplacements à confirmer',
  placesHelp:
    'Regardez si vous reconnaissez le dossier de ce jeu. Avant de confirmer, mettez SaveSync à jour sur tous vos appareils.',
  placeFrom: (device: string | null, foundHere: boolean) => {
    if (!foundHere)
      return `Proposé par ${device ?? 'un autre de vos appareils'}. Rien n'y est lu ni envoyé avant votre confirmation : dans le doute, ne faites rien.`;
    const found = device
      ? `Proposé par ${device}, et trouvé aussi sur cet appareil`
      : 'Emplacement deviné par SaveSync sur cet appareil';
    return `${found}. Il est sauvegardé dès que possible, sans attendre votre réponse. Si ce sont bien les sauvegardes du jeu, confirmez : vos autres appareils s'en serviront aussi. Sinon, refusez : il ne sera plus sauvegardé.`;
  },
  placesEach: 'Chaque emplacement se confirme ou se refuse séparément.',
  placeFiles: (pattern: string) => {
    if (/^\*+$/.test(pattern)) return 'tous les fichiers';
    return `les fichiers ${/^\*(\.[^*?]+)$/.exec(pattern)?.[1] ?? pattern}`;
  },
  placeFilesHere: (files: string, deep: boolean) =>
    `${files.charAt(0).toUpperCase()}${files.slice(1)} de ce dossier${deep ? ' et de ses sous-dossiers' : ''} :`,
  placeFilesOf: (files: string, folder: string) => `${files} du dossier «\u00a0${folder}\u00a0»`,
  placeFolder: (folder: string) => `«\u00a0${folder}\u00a0»`,
  confirmPlace: 'Confirmer cet emplacement',
  refusePlace: "Ce n'est pas le bon dossier",
  refuseFiles: 'Ce ne sont pas les bons fichiers',
  refuseTitle: (place: string) => `Ne plus sauvegarder ${place} ?`,
  refuseBody:
    "Cet emplacement ne sera plus sauvegardé depuis cet appareil. Rien n'est supprimé : ses fichiers restent ici. S'ils ont déjà été envoyés, ou attendent de l'être, votre serveur les garde dans les versions existantes et les suivantes.",
  refuseConfirm: 'Ne plus sauvegarder',
  placeResumed:
    "SaveSync connaît maintenant ce dossier pour ce jeu : il y sauvegarde les fichiers qu'il reconnaît, même si vous l'aviez écarté.",

  folderTitle: (name: string) => `Dossier de sauvegarde de « ${name} »`,
  folderHelp:
    'Choisissez le dossier où ce jeu range ses sauvegardes. Il porte souvent le nom du jeu ou de son studio, dans Documents, Parties enregistrées (Saved Games) ou AppData.',
  addFolderHelp:
    'Ce jeu range aussi des sauvegardes ailleurs ? Choisissez cet autre dossier : il sera sauvegardé avec les fichiers déjà trouvés.',
  replaceGuessHelp: (place: string) =>
    `Choisissez le dossier où ce jeu range ses sauvegardes. SaveSync arrêtera de sauvegarder ${place}, à moins que cela ne fasse partie du dossier choisi.`,
  folderContent: (files: number, total: string) =>
    `${plural(files, 'fichier sera sauvegardé', 'fichiers seront sauvegardés')} (${total}) :`,
  folderMore: (count: number) => `et ${plural(count, 'autre fichier', 'autres fichiers')}`,
  folderNewest: (when: string) => `Dernière modification : ${when}`,
  folderReplaces: 'Seul ce dossier sera sauvegardé pour ce jeu depuis cet appareil.',
  folderEmpty:
    "Aucune sauvegarde dans ce dossier pour l'instant. Si c'est le bon, SaveSync prendra les prochaines. Sinon, choisissez-en un autre.",
  folderEmptyOnServer:
    "Aucune sauvegarde dans ce dossier. Si c'est le bon, la dernière version de votre serveur y sera restaurée.",
  folderOnServer:
    'Votre serveur a déjà une version de ce jeu. Si ce dossier contient une autre partie, les deux seront gardées et vous choisirez laquelle continuer.',
  suggestedReason: 'Dossier possible trouvé : à vérifier',
  suggestedHelp:
    "Dossiers modifiés pendant que ce jeu était ouvert. Choisissez-en un pour voir ce qu'il contient.",
  suggestedLine: (files: number, when: string) =>
    [plural(files, 'fichier modifié', 'fichiers modifiés'), when].filter(Boolean).join(' · '),
  suggestedNone: (fromSteam: boolean) =>
    `Vous ne savez pas où chercher ? Lancez le jeu${fromSteam ? ' depuis Steam' : ''}, sauvegardez, fermez-le, puis revenez ici quelques minutes après : SaveSync pourra vous proposer les dossiers modifiés.`,
  suggestedNothing: (windows: boolean) =>
    `SaveSync n'a rien trouvé après votre dernière partie. Choisissez le dossier vous-même : regardez dans celui du jeu, ${windows ? 'dans ProgramData et dans les dossiers publics (Users\\Public)' : 'puis dans les dossiers cachés de votre dossier personnel'}.`,
  chooseSaveFolder: 'Choisir le dossier de sauvegarde',
  addSaveFolder: 'Ajouter un dossier de sauvegarde',
  chooseOtherFolder: 'Choisir un autre dossier',
  chosenFolders: 'Dossiers que vous avez choisis ou confirmés',
  withdrawFolder: 'Retirer',
  withdrawTitle: 'Retirer ce dossier ?',
  withdrawBody:
    "Il ne sera plus sauvegardé depuis cet appareil. Rien n'est supprimé : ses fichiers restent ici et vos versions restent sur le serveur. Vos autres appareils ne changent pas.",
  withdrawKeptBody:
    "SaveSync connaît déjà ce dossier pour ce jeu : il continuera d'y sauvegarder les fichiers qu'il reconnaît. Seul votre ajout est retiré, et rien n'est supprimé.",
  confirmNote: 'SaveSync a deviné où ce jeu range ses sauvegardes : vérifiez le dossier dans « Avancé ».',
  lastRestore: (when: string, seq: number | null) =>
    seq === null ? `Fichiers d'avant remis en place ${when}` : `Version n° ${seq} restaurée ${when}`,
  retrievedFrom: (device: string | null, when: string) =>
    device ? `Récupéré depuis ${device} ${when}` : `Partie la plus récente récupérée ${when}`,
  retrievedLine: (device: string | null, when: string) =>
    device ? `Récupéré depuis ${device} · ${when}` : `Récupéré · ${when}`,
  undo: 'Annuler',
  undoRestore: 'Annuler la restauration',
  asideFound: (device: string | null, modified: string | null, until: string | null) =>
    `${device ? `La partie de ${device}` : 'La partie la plus récente'} a été mise en place. Les fichiers qui étaient déjà ici${modified ? `, modifiés le ${modified},` : ''} ${until ? `sont gardés jusqu'au ${until}` : 'restent dans les versions du serveur'}.`,
  takeAside: 'Reprendre ces fichiers',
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
  forgetCopy: (size: string | null) =>
    `La copie de ces fichiers que SaveSync garde sur cet appareil${size ? ` (${size})` : ''} sera effacée. Votre partie actuelle n'est pas touchée.`,
  forgetStillThere: 'Ils restent dans les versions du serveur, qui pourra les effacer au fil des nouvelles sauvegardes.',
  forgetGone: 'Le serveur ne les garde plus : vous ne pourrez plus les reprendre.',
  forgetUnreachable: "Le serveur est injoignable : s'il ne les garde plus, vous ne pourrez plus les reprendre.",
  interrupted: "Une restauration a été interrompue. Vos fichiers d'avant sont gardés sur cet appareil.",
  putBack: "Remettre les fichiers d'avant",
  advanced: 'Avancé',
  prefill: "Mettre votre partie en place dès l'installation d'un jeu (en essai)",
  prefillHelp:
    "Pour les jeux Windows, sous Linux et sur Steam Deck. La partie de vos autres appareils est prête dès la fin de l'installation, sans lancer le jeu une première fois. Désactivé par défaut.",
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
  archiveLabelFixed: 'Archive Steam Cloud : son étiquette ne peut pas être changée. Vous pouvez l’épingler.',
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
  // Récupération au lancement.
  autoOptions: 'Récupérer votre dernière partie au lancement des jeux (en essai)',
  autoOptionsHelp:
    'Une fois activé, SaveSync ajoute une option de lancement à vos jeux Steam. Vos options existantes sont gardées ; désactivez ce réglage pour les retrouver telles quelles.',
  autoOptionsOff:
    "Réglage désactivé. Vos options de lancement d'origine seront remises quand vous quitterez Steam (menu Steam, puis Quitter). Vos jeux restent sauvegardés à leur fermeture.",
  autoOptionsRemovalFailed:
    "Certaines options de lancement n'ont pas pu être retirées. SaveSync réessaiera, Steam fermé. D'ici là, vos jeux démarrent normalement.",
  autoOptionsUnreadable:
    "SaveSync ne peut pas modifier la configuration de Steam sans risquer de l'abîmer : l'option de lancement n'est pas ajoutée partout. Vos jeux restent sauvegardés à leur fermeture.",
  autoOptionsWaiting: 'Sera activé quand vous quitterez Steam.',
  autoOptionsNow: 'Activer maintenant',
  autoOptionsNowHelp: '« Activer maintenant » ferme Steam, puis le relance : quittez d\'abord votre jeu.',
  autoOptionsSandboxed:
    'Indisponible avec Steam installé en Flatpak ou en Snap. Vos jeux restent sauvegardés à leur fermeture.',
  autoOptionsLauncherMissing:
    "SaveSync n'a pas pu préparer la récupération au lancement. Vos jeux restent sauvegardés à leur fermeture. Redémarrez SaveSync ; si ce message revient, réinstallez-le.",
  removeOptions: "Retirer l'option de lancement de tous les jeux",
  removeOptionsTitle: "Retirer l'option de lancement de tous les jeux ?",
  removeOptionsBody:
    "Quittez d'abord Steam (menu Steam, puis Quitter). Vos options d'origine sont remises, et SaveSync n'en ajoutera plus. Vos jeux restent sauvegardés à leur fermeture.",
  removeOptionsConfirm: 'Retirer',
  removedOptions: (count: number) =>
    count === 0
      ? "Aucune option de lancement n'a été retirée."
      : `Option de lancement retirée de ${plural(count, 'jeu', 'jeux')}. Vos options d'origine sont remises.`,
  launchActive: 'Récupération au lancement : active',
  launchRefused: 'Récupération au lancement : retirée dans Steam',
  launchReinstate: 'Remettre',
  launchWaiting: 'Récupération au lancement : sera activée quand vous quitterez Steam.',
  launchUnreadable:
    'Récupération au lancement : la configuration de Steam ne peut pas être modifiée sans risque. Ce jeu reste sauvegardé à sa fermeture.',
  launchSteamCloud: 'Steam Cloud récupère déjà ce jeu au lancement.',
  launchSandboxed:
    'Récupération au lancement : indisponible avec Steam installé en Flatpak ou en Snap. Ce jeu reste sauvegardé à sa fermeture.',
  launchOff: 'Récupération au lancement : réglage désactivé.',
  launchOffer:
    'En essai, si vous jouez sur plusieurs appareils : SaveSync peut récupérer votre dernière partie juste avant chaque lancement. Il ajoutera une option de lancement à vos jeux Steam ; vos options existantes seront gardées. Vous pourrez revenir en arrière dans les réglages.',
  launchTry: 'Essayer',
  launchNotNow: 'Non merci',
  launchTried:
    "C'est activé. Si Steam est ouvert, quittez-le (menu Steam, puis Quitter) : l'option de lancement sera ajoutée à ce moment-là.",
  pendingTitle: (device: string | null) => `Partie de ${device ?? 'votre autre appareil'} en attente`,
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

/** « Trouvée ici pour la dernière fois le … » suivi du rappel que le serveur garde les versions. */
export function missingLine(lastSeenMs: number | null, serverNote: string | null): string {
  const seen = lastSeenMs ? `Trouvée ici pour la dernière fois le ${longDate(lastSeenMs)}.` : '';
  return [seen, serverNote ?? ''].filter(Boolean).join(' ');
}
