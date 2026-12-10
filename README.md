# SaveSync

**Français** · [English](README.en.md)

Application de bureau qui **sauvegarde automatiquement les saves de vos jeux PC**, Steam et non-Steam, sur votre
propre serveur [SaveSync-Server](https://github.com/Corrosive35/SaveSync-Server). Elle garde leurs versions et remet
tout en place sur une nouvelle installation. Pour Windows 10/11 et Linux, SteamOS compris.

> **État : version 0.1.0 publiée ; préversion de test 0.2.0-beta.4** (récupération automatique entre vos appareils, partie reprise sur une installation neuve,
> autres lanceurs, registre Windows, invitations, plugin Steam Deck, mises à jour automatiques), à utiliser avec SaveSync-Server 0.2.0-beta.4. L'application avec son interface graphique fonctionne
> de bout en bout : trouver et relier votre serveur, sauvegarder chaque jeu à sa fermeture, consulter ses versions,
> restaurer et annuler, et tout restaurer sur un nouvel appareil. Elle n'a pas encore été essayée sur un vrai PC
> Windows ni sur un vrai Steam Deck. La commande `savesync`
> (voir [La commande savesync](#la-commande-savesync)) fait la même chose depuis un terminal.
>
> La branche principale prépare la V1 : **récupération automatique entre appareils** (PC ↔ Steam Deck), **autres
> lanceurs** (Heroic, Lutris, Epic Games Launcher, GOG Galaxy) et **ajout d'un jeu à la main**, décrits ci-dessous.
> Ils ne sont pas dans la v0.1.0 et n'ont pas encore été essayés sur un vrai PC Windows ni sur un vrai Deck, pas plus
> que le plugin du mode Jeu (Decky).

## L'application

- **Premier lancement** : SaveSync cherche votre serveur sur le réseau local (5 s au plus) et propose
  « SaveSync sur Tower » ; s'il ne le trouve pas, il rappelle les trois vérifications utiles et accepte une adresse
  (`tower`, `192.168.1.20` ou une URL). L'app affiche ensuite un **code de vérification** à 6 chiffres : vérifiez
  qu'il est identique dans l'interface web du serveur, puis autorisez l'appareil. Plus simple encore, avec une
  **invitation** (serveur récent) : dans l'interface web du serveur, **Inviter un appareil** ; dans SaveSync,
  **J'ai une invitation**, puis tapez le code de 10 caractères (le serveur doit être sur le même réseau) ou collez le
  lien. L'appareil est relié sans autre validation. Un lien `savesync://` ouvert depuis le navigateur ouvre SaveSync
  sur cet écran, déjà rempli : rien n'est relié avant que vous ne confirmiez.
- **Première sauvegarde** : « 23 jeux avec des sauvegardes trouvés » → **Tout sauvegarder**. Si le serveur a déjà
  des sauvegardes, l'assistant **nouvel appareil** propose de **tout restaurer** (ou de choisir les jeux) ; une
  sauvegarde différente sur l'appareil est toujours gardée avant d'être remplacée.
- **Tableau de bord** : l'état en une ligne (« Tout est sauvegardé · Serveur Tower · il y a 3 min », serveur
  injoignable, jeu à vérifier) et la liste des jeux, avec leur **jaquette** : celle que vous avez choisie dans Steam,
  sinon celle du cache de Steam ou de Heroic et Lutris sur l'appareil, sinon celle du site de Steam (téléchargée une
  fois, en arrière-plan) ; à défaut, l'initiale du jeu. Pour les jeux hors de Steam, une clé d'API SteamGridDB peut
  être indiquée dans « Avancé ». Les jeux sans sauvegarde trouvée sont repliés à part.
  **Ajouter un jeu** sert pour un jeu que SaveSync ne trouve pas tout seul : choisissez le dossier où il range ses
  sauvegardes et donnez-lui un nom ; tout ce que contient ce dossier est sauvegardé. Sur vos autres appareils, ce jeu
  apparaît avec **Choisir le dossier** : une fois son dossier choisi, sa dernière version y est restaurée (vos fichiers
  sont copiés avant) et il est ensuite sauvegardé comme les autres. Ses versions suivantes ne sont pas récupérées
  sans vous : SaveSync ne peut pas savoir si ce jeu est ouvert, sa fiche indique donc la version qui attend.
- **Fiche d'un jeu** : ses versions jour par jour (appareil, actuelle, gardée lors d'un conflit, avant restauration),
  **Sauvegarder maintenant**, **Restaurer** avec un aperçu des fichiers ajoutés et remplacés, puis **Annuler**.
  Chaque version peut recevoir une **étiquette** (« avant le boss final ») et être **épinglée** : une version
  épinglée n'est jamais supprimée automatiquement. La section « Avancé » ouvre le dossier des sauvegardes, liste
  les emplacements des fichiers et indique le lanceur qui a trouvé le jeu. Un jeu ajouté à la main peut y être retiré
  de l'appareil : ni ses fichiers ni ses versions sur le serveur ne sont supprimés.
- **Récupération automatique** : quand un autre appareil a sauvegardé une partie plus récente, SaveSync la met en
  place sur celui-ci, jeu fermé, si vous n'y avez pas joué entre-temps (« Récupéré depuis Steam Deck · il y a
  2 min »). Le serveur prévient l'app dès qu'une autre version arrive (serveur récent) : la récupération a lieu tout
  de suite. Sinon, et en filet de sécurité, il est interrogé toutes les 2 min (toutes les 10 min quand il prévient ;
  une réponse vide la plupart du temps), au démarrage et dès son retour. Un jeu tout juste installé, sans sauvegarde sur cet appareil, retrouve sa partie avant son premier
  lancement, et un jeu réinstallé dont les saves sont parties avec lui les retrouve ; un jeu Windows lancé avec Proton
  doit d'abord avoir été lancé une fois. Seules des saves, dans les dossiers de sauvegarde connus du jeu, sont mises
  en place sans vous : une version qui contient un programme, un raccourci ou un fichier ailleurs attend que vous la
  vérifiiez dans l'aperçu de restauration. Les fichiers remplacés sont toujours copiés avant (30 jours, bouton
  **Annuler**). Les jeux suivis par Steam Cloud ne sont jamais récupérés ainsi : Steam s'en charge. Un jeu lancé hors
  de Steam (Heroic, Lutris, Epic Games Launcher, GOG Galaxy) est vu ouvert quand un programme de son dossier
  d'installation tourne, ou, sous Linux, quand Wine utilise son prefix.
- **Installation neuve** : un jeu tout juste installé qui trouve sur l'appareil les fichiers d'une ancienne
  installation, ou qui vient d'être lancé une première fois (15 min au plus, sans anciens fichiers), reprend quand
  même la partie du serveur : ces fichiers sont d'abord gardés dans les versions (« Anciens fichiers trouvés à
  l'installation », « Partie du premier lancement ») et dans une copie sur l'appareil pendant un an. La fiche du jeu
  le signale : **Reprendre ces fichiers** en refait votre partie, **Ne plus les garder** efface la copie. Dans le
  doute (partie plus longue, jeu joué avant SaveSync, horloge décalée…), les deux parties sont gardées et vous
  choisissez.
- **Deux parties différentes** : si vous avez joué sur deux appareils sans que le second ait reçu la partie du
  premier (hors ligne, par exemple), les deux parties sont gardées sur le serveur, aucun fichier n'est remplacé et le
  jeu passe « ⚠ À vérifier ». Toucher le badge ouvre la comparaison : appareil, heure, taille et nombre de fichiers
  de chaque partie, et **Garder celle-ci**. L'autre partie reste dans les versions ; rien n'est supprimé.
- **Au quotidien** : rien à faire. Chaque jeu est sauvegardé 10 s après sa fermeture, tous les jeux sont vérifiés
  toutes les 30 min, et les sauvegardes en attente partent dès le retour du serveur. Fermer la fenêtre range l'app
  dans la zone de notification ; son icône indique l'état (à jour, sauvegarde en cours, à vérifier, serveur
  injoignable) et son menu propose « Ouvrir SaveSync », « Sauvegarder maintenant » et « Quitter ».
- **Réglages** : serveur (changer de serveur délie l'appareil, rien n'est supprimé sur le serveur ; **J'ai une
  invitation** relie l'appareil au serveur de l'invitation, après confirmation s'il était relié ailleurs), nom de
  l'appareil,
  démarrage avec l'ordinateur (activé par défaut, l'app démarre alors cachée), « Récupérer automatiquement les
  sauvegardes de vos autres appareils » (activé par défaut), notifications (problèmes seulement par défaut, toutes ou
  aucune ; une récupération réussie n'est annoncée qu'en mode « Toutes ») et thème. « Avancé » : dossier de Steam,
  option de lancement Steam, clé d'API SteamGridDB (facultative, jaquettes des jeux hors de Steam), dossier des
  données de l'app, version.

### Récupérer juste avant de jouer (option de lancement Steam)

Pour qu'un jeu Steam retrouve la dernière partie même si SaveSync était fermé, ajoutez SaveSync à ses options de
lancement : dans Steam, **Propriétés du jeu › Options de lancement**, collez la ligne affichée dans les réglages de
SaveSync (« Avancé »), par exemple :

```
"/home/deck/Applications/SaveSync.AppImage" run -- %command%
```

Au lancement, SaveSync récupère la partie si besoin, lance le jeu, attend sa fin puis le sauvegarde. Il n'empêche
jamais le jeu de démarrer : si le serveur ne répond pas dans les 15 s, le jeu démarre quand même. Ce qui s'est passé
est noté dans `launch.log`, dans le dossier des données de l'app. Le code de sortie du jeu est rendu à Steam.

L'interface est en français, utilisable au clavier (flèches, Entrée, Échap) et à la manette (croix ou stick, A, B),
avec un focus toujours visible, des cibles larges et un thème clair ou sombre selon le système.

### Dans le mode Jeu du Steam Deck (plugin Decky)

En mode Jeu, un plugin [Decky Loader](https://decky.xyz) ajoute SaveSync au menu d'accès rapide (bouton « ⋯ ») :

- l'état en une ligne (« ✓ Tout est sauvegardé · Tower · il y a 3 min », serveur injoignable, jeux à vérifier) et
  **Sauvegarder maintenant** ;
- les jeux à vérifier, puis les jeux récents, avec leur jaquette Steam quand elle est disponible ;
- pour chaque jeu : **Sauvegarder maintenant**, ses 5 dernières versions avec **Restaurer** (aperçu, puis
  confirmation ; **Annuler la restauration** remet les fichiers d'avant), la version d'un autre appareil qui attend
  d'être vérifiée, et l'écran **Deux parties différentes** pour choisir celle à garder, le tout à la manette ;
- pour un jeu Steam, **Ajouter l'option de lancement** : le plugin montre la ligne qui sera enregistrée (vos options
  existantes sont gardées), puis l'applique après votre accord.

Le plugin ne fonctionne qu'avec l'application : installez SaveSync et reliez-le à votre serveur une première fois en
mode Bureau. Si « Démarrer avec l'ordinateur » est activé, le plugin démarre l'application, cachée, au début du mode
Jeu ; sinon, le panneau propose **Démarrer SaveSync**. Il ne signale que les problèmes (deux parties différentes,
sauvegarde impossible, appareil à relier), une fois chacun. Il parle à l'application seulement sur l'appareil
lui-même (`127.0.0.1`), avec une clé renouvelée à chaque démarrage et lisible par votre compte seul, et seulement
après avoir vérifié que c'est bien l'application qui répond ; il ne demande pas les droits root.

Le plugin n'est pas encore dans le magasin de Decky. Pour l'installer depuis son archive `SaveSync-decky-<version>.zip`
(produite par la CI, artefact « SaveSync-decky », ou construite comme indiqué dans [Développer](#développer)) :
copiez-la sur le Deck, puis, dans les réglages de Decky, activez le **mode développeur** (« Developer mode ») ; dans la
section **Développeur**, choisissez **Installer un plugin depuis un fichier ZIP** (« Install Plugin from ZIP File »)
et sélectionnez l'archive.

## Installer l'application

Téléchargez l'installeur de la dernière version dans les
[Releases](https://github.com/Corrosive35/SaveSync/releases) :

- **Windows** : `SaveSync_<version>_x64-setup.exe`, un installeur qui s'installe pour votre compte seulement, sans droits
  d'administrateur. WebView2, présent sur Windows 10 et 11 à jour, est installé au besoin.
- **Linux et SteamOS** : `SaveSync_<version>_amd64.AppImage`, une AppImage (rendez-la exécutable, puis lancez-la ; sur le Steam Deck, en
  mode Bureau) et un paquet `.deb`.

### Mises à jour

Installé par l'AppImage ou par l'installeur Windows, SaveSync se met à jour tout seul. Il vérifie peu après son
démarrage puis deux fois par jour, et n'installe une nouvelle version que si aucun jeu n'est ouvert, que rien n'est en
cours (sauvegarde, récupération, restauration) et que sa fenêtre est fermée. Il redémarre alors de lui-même et vous
prévient d'une notification : « SaveSync a été mis à jour en x.y.z ». Chaque mise à jour est signée par le projet ;
une version non signée, ou plus ancienne que celle installée, est refusée.

- **Préversions** : Réglages › Avancé › « Recevoir les préversions ». Une préversion installée à la main les active
  d'office. Si vous les désactivez, vous gardez votre version jusqu'à la version stable suivante : jamais de retour en
  arrière.
- **Rechercher une mise à jour** (Réglages › Avancé) vérifie tout de suite et propose « Installer maintenant ».
- **Paquet `.deb`** : pas de mise à jour automatique (elle demanderait les droits d'administrateur). SaveSync vous
  prévient quand une nouvelle version sort et propose sa page de téléchargement dans Réglages › Avancé ; installez le
  nouveau `.deb` comme le premier.
- **Plugin Decky** : Decky Loader ne met à jour que les plugins de son magasin. Réinstallez l'archive du plugin quand
  les notes de version le demandent.

## Ce que SaveSync détecte

- **Steam** sous Windows (dossier lu dans le registre) et sous Linux, y compris Steam en Flatpak ou Snap, avec toutes
  les bibliothèques de jeux et tous les comptes de la machine.
- **Jeux non-Steam** ajoutés à Steam (`shortcuts.vdf`), identifiés par leur nom, car leur identifiant Steam change
  d'une machine à l'autre.
- **Jeux Windows lancés avec Proton** (Steam Deck, Linux) : leurs saves sont retrouvées dans le prefix du jeu, sans
  les fichiers de Windows, les caches ni les journaux.
- **Steam Cloud** : les jeux qu'il suit déjà sont repérés, pour ne jamais restaurer par-dessus lui.
- **Heroic Games Launcher** sous Linux (Flatpak compris) et Windows : jeux Epic Games, GOG et Amazon Games installés,
  et jeux ajoutés dans Heroic. Sous Linux, les saves d'un jeu Windows lancé avec Wine ou Proton sont cherchées dans
  son propre prefix.
- **Lutris** sous Linux (Flatpak compris) : jeux Windows (Wine, Proton) et jeux Linux installés, avec le prefix de
  chaque jeu. Les jeux lancés par un émulateur ne sont pas encore pris en charge.
- **Epic Games Launcher** et **GOG Galaxy** sous Windows.
- **Jeux ajoutés à la main**, avec le dossier de sauvegarde choisi sur chaque appareil.
- **Registre Windows** : pour les jeux qui y rangent leur progression (clés `HKEY_CURRENT_USER\Software\…` indiquées
  par le manifeste), sous Windows comme dans le `user.reg` d'un jeu lancé avec Proton. Chaque clé est sauvegardée
  dans un fichier `.reg` lisible, que l'Éditeur du Registre de Windows sait importer, et se restaure de Windows vers
  Proton comme l'inverse. Seules les clés connues de ce jeu sont écrites, jamais celles qui lancent des programmes ou
  règlent Windows ; l'aperçu de restauration les montre (« Registre Windows : HKEY_CURRENT_USER\Software\… »), et
  l'état d'avant reste récupérable avec **Annuler** (sous Proton, une copie complète de `user.reg` est gardée 30
  jours). Sous Proton, l'écriture attend que le jeu et Wine soient arrêtés. Le registre n'est sauvegardé que si votre
  serveur le prend en charge ; sinon les fichiers partent seuls, comme avant. Mettez SaveSync à jour sur tous vos
  appareils : une version plus ancienne refuse de restaurer une version qui contient du registre.

Un jeu GOG ou Epic garde le même identifiant sur tous vos appareils, quel que soit le lanceur ; un jeu Amazon, Lutris
ou ajouté dans Heroic est identifié par son nom, comme un jeu non-Steam. Un jeu vu deux fois sur un appareil (par
exemple un raccourci Steam vers un jeu Heroic) n'apparaît qu'une fois, et ses deux identifiants désignent le même jeu
sur le serveur.

Les emplacements des saves viennent du manifeste communautaire Ludusavi (voir [Données](#données-des-emplacements-de-saves)),
retrouvé par identifiant Steam, GOG ou Lutris, par dossier d'installation, puis par nom. Pour un jeu Steam absent du
manifeste, SaveSync lit les emplacements Steam Cloud du jeu dans les informations que Steam garde sur l'appareil
(`appcache/appinfo.vdf`), sans connexion à Steam. À défaut, pour un jeu Proton, il retient le profil Windows du jeu et
marque le résultat « à confirmer ».

Chaque fichier reçoit un **chemin portable** (par exemple `<winDocuments>/My Games/Jeu/save.sav`) : une save
sauvegardée sous Windows pourra être restaurée sur un Steam Deck, et inversement. Dans un jeu lancé avec Proton, les
dossiers existants sont repris quelle que soit leur casse (`My Games` ou `my games`), comme le fait Wine : jamais de
doublon. Si deux variantes d'un même fichier existent déjà, seule la plus récemment modifiée est sauvegardée.

## Essayer la détection

Avec Rust installé, depuis un clone des deux dépôts côte à côte (voir [Développer](#développer)) :

```bash
cargo run --example scan -- --download
```

| Option | Effet |
|---|---|
| `--download` | Télécharge ou met à jour le manifeste Ludusavi (avec `curl`), puis détecte |
| `--manifest fichier.yaml` | Utilise un manifeste Ludusavi local |
| `--files` | Liste les fichiers de saves trouvés |
| `--config` | Inclut aussi les fichiers de réglages |
| `--steam dossier` | Indique le dossier de Steam s'il n'est pas trouvé |

Sans option, le manifeste déjà en cache est utilisé s'il existe.

## Données des emplacements de saves

SaveSync s'appuie sur le [manifeste Ludusavi](https://github.com/mtkennerly/ludusavi-manifest), dont les données
proviennent de [PCGamingWiki](https://www.pcgamingwiki.com) et sont publiées sous licence
[CC BY-NC-SA 3.0](https://creativecommons.org/licenses/by-nc-sa/3.0/). Ces données ne sont pas incluses dans
SaveSync : elles sont téléchargées depuis leur source, puis gardées en cache sur votre machine.

## Développer

Le format échangé avec le serveur (`savesync-core`) vit dans le dépôt du serveur et est utilisé par un chemin relatif :
clonez les deux dépôts **côte à côte**.

```
projets/
├── SaveSync/
└── SaveSync-Server/
```

| Crate | Rôle |
|---|---|
| `crates/savesync-agent` | Cœur de l'app : `detect` (jeux et saves), `client` (découverte, appairage, échanges avec le serveur), `state` (données locales), `engine` (sauvegarde et surveillance des parties), `restore` (restauration, copies de sécurité, annulation), `sync` (récupération depuis les autres appareils, deux parties différentes), `launch` (option de lancement Steam), `covers` (jaquettes) |
| `crates/savesync-cli` | Commande `savesync` : sauvegarde et restauration depuis un terminal |
| `crates/savesync-app` | Application Tauri 2 (binaire `SaveSync`) : agent en arrière-plan, icône de notification, commandes appelées par l'interface |
| `ui/` | Interface en Svelte 5, Vite et TypeScript, construite dans `ui/dist` |
| `decky/` | Plugin Decky Loader pour le mode Jeu : panneau en React et TypeScript (rollup), partie Python qui relaie vers l'application |

Il faut Rust stable récent et Node.js 22. Sous Linux, l'application a besoin de WebKitGTK et d'AppIndicator ; sous
Debian ou Ubuntu :

```bash
sudo apt-get install libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev
```

L'application embarque l'interface à la compilation : construisez `ui/` avant cargo.

```bash
(cd ui && npm ci && npm run check && npm test && npm run build)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p savesync-app
```

Pour construire les installeurs du système courant (`target/release/bundle/`) :

```bash
cd crates/savesync-app && ../../ui/node_modules/.bin/tauri build
```

Le plugin Decky se construit avec Node.js 22 et pnpm (version fixée dans `decky/package.json`, par exemple via
`corepack enable`) ; l'archive à installer arrive dans `decky/out/` :

```bash
cd decky
pnpm install --frozen-lockfile && pnpm run check && pnpm test && pnpm run build
python3 -m unittest discover -s tests
python3 package.py
```

Publier une version : poussez un tag `vX.Y.Z` égal à la version de `Cargo.toml` et de `decky/package.json` (un tag
contenant `-` publie une préversion). Le workflow joint à la Release les installeurs, l'archive du plugin et le fichier
de mise à jour `latest.json`, puis met à jour le canal des préversions. Les mises à jour sont signées avec la clé privée
rangée dans le secret `TAURI_SIGNING_PRIVATE_KEY` du dépôt (Settings › Secrets and variables › Actions ; ajoutez
`TAURI_SIGNING_PRIVATE_KEY_PASSWORD` si la clé a un mot de passe). Elle doit correspondre à la clé publique de
`crates/savesync-app/tauri.conf.json`, sinon la publication s'arrête. Sans ce secret, la Release sort sans mise à jour
automatique. Gardez une copie de la clé privée hors ligne : sans elle, plus aucune mise à jour ne peut être signée.

Pour un essai sans toucher à vos données, `SAVESYNC_DATA_DIR` choisit le dossier des données de l'app et
`SAVESYNC_STEAM_DIR` le dossier de Steam.

Les tests de bout en bout démarrent le vrai serveur en mémoire, d'où le clone côte à côte.

### La commande savesync

```bash
cargo run -p savesync-cli -- find
```

| Commande | Effet |
|---|---|
| `savesync find` | Cherche les serveurs SaveSync du réseau local (5 s au plus) |
| `savesync link [adresse] [--name nom]` | Relie cet appareil au serveur : un code à 6 chiffres s'affiche, vérifiez qu'il est identique dans l'interface web du serveur, puis autorisez l'appareil. Sans adresse, le serveur est cherché sur le réseau. L'adresse peut être un nom (`tower`, `tower.local`), une IP (`192.168.1.20`, `192.168.1.20:7420`) ou une URL |
| `savesync status` | État du serveur, sauvegardes en attente, jeux détectés |
| `savesync backup --all` ou `savesync backup <jeu>` | Sauvegarde maintenant tous les jeux, ou un seul (nom ou identifiant, par exemple `steam:504230`) |
| `savesync versions <jeu>` | Versions du jeu gardées sur le serveur |
| `savesync watch` | Reste au premier plan : chaque jeu Steam est sauvegardé 10 s après sa fermeture, tous les jeux sont vérifiés toutes les 30 min, les sauvegardes en attente partent dès le retour du serveur, et les parties plus récentes de vos autres appareils sont récupérées, jeu fermé (Ctrl+C pour arrêter) |
| `savesync sync --all` ou `savesync sync <jeu>` | Récupère les parties plus récentes de vos autres appareils et envoie celles de cet appareil ; deux parties différentes sont toutes deux gardées |
| `savesync run [jeu] -- <commande>` | Récupère le jeu si besoin, lance la commande, attend sa fin, puis sauvegarde. En option de lancement Steam : `savesync run -- %command%` |
| `savesync restore <jeu> [--version n°]` | Restaure la dernière version du jeu, ou la version indiquée (numéro affiché par `savesync versions`). Un aperçu indique les fichiers ajoutés et remplacés, puis une confirmation est demandée |
| `savesync restore --all` | Nouvel appareil : restaure la dernière version de chaque jeu installé ici. Les jeux pas encore installés, ou jamais lancés sur cet appareil, attendent : relancez la commande après leur installation |
| `savesync undo <jeu>` | Annule la dernière restauration du jeu : ses fichiers d'avant sont remis en place. L'annulation peut elle-même être annulée |
| `savesync add <dossier> [--name nom]` | Ajoute un jeu à la main : tout ce que contient le dossier est sauvegardé. Sans nom donné, celui du dossier du jeu est proposé (« Petit Jeu » pour `…/Petit Jeu/Saves`). Si un jeu du même nom a été ajouté à la main sur un autre appareil, ce dossier lui est associé et sa dernière version y est restaurée ; `savesync status` liste ces jeux |
| `savesync remove <jeu>` | Retire un jeu ajouté à la main de cet appareil : ni ses fichiers ni ses versions sur le serveur ne sont supprimés |
| `savesync unlink` | Délie cet appareil du serveur : il oublie l'adresse du serveur et son accès. Rien n'est supprimé sur le serveur |

`restore` accepte `--dry-run` (aperçu seul, rien n'est écrit), `--yes` (sans question) et `--steam-cloud` : un jeu
suivi par Steam Cloud n'est restauré que sur cette demande explicite, puisque Steam remet lui-même ses sauvegardes en
place. Une restauration est refusée tant que le jeu est ouvert. Elle ne perd jamais rien : si les sauvegardes de
l'appareil ne sont pas encore sur le serveur, elles y sont d'abord envoyées (version « avant restauration ») et la
restauration est refusée si le serveur ne répond pas ; les fichiers remplacés sont aussi copiés sur l'appareil pendant
30 jours (dossier `safety` des données de l'app) ; chaque fichier téléchargé est vérifié avant d'être mis en place, et
tout est remis comme avant en cas d'échec. Une save Windows se restaure dans un jeu lancé avec Proton, et inversement.

`--steam dossier` indique le dossier de Steam s'il n'est pas trouvé. Seuls les fichiers modifiés sont envoyés ; si le
serveur est injoignable, la sauvegarde est gardée sur l'appareil et part plus tard. Un fichier de 32 Mo ou plus part en
morceaux quand le serveur le permet : après une coupure, une mise en veille ou un redémarrage, l'envoi reprend là où il
s'était arrêté. L'accès de l'appareil au serveur
est rangé dans le trousseau du système, ou à défaut dans un fichier réservé à votre compte. Les données de l'app sont
dans `%LOCALAPPDATA%\SaveSync` (Windows) ou `~/.local/share/savesync` (Linux) ; la variable `SAVESYNC_DATA_DIR`
permet d'en choisir un autre, par exemple pour un essai.

## Licence

SaveSync est distribué sous la licence [PolyForm Noncommercial 1.0.0](LICENSE.md) : vous pouvez l'utiliser, le
modifier et le partager pour un usage personnel ou non commercial. Toute utilisation commerciale demande l'accord de
l'auteur.

Le manifeste Ludusavi reste sous sa propre licence (CC BY-NC-SA 3.0) et n'est pas inclus. Le plugin Decky contient
`@decky/api` (LGPL-2.1) et reprend la structure de decky-plugin-template (BSD-3-Clause) : voir
[`decky/LICENSE`](decky/LICENSE).
