# SaveSync

**Français** · [English](README.en.md)

Application de bureau qui **sauvegarde automatiquement les saves de vos jeux PC**, Steam et non-Steam, sur votre
propre serveur [SaveSync-Server](https://github.com/Corrosive35/SaveSync-Server). Elle garde leurs versions et remet
tout en place sur une nouvelle installation. Pour Windows 10/11 et Linux, SteamOS compris.

> **État : en développement.** Ce qui fonctionne aujourd'hui, depuis un terminal avec la commande `savesync` (voir
> [La commande savesync](#la-commande-savesync)) : la **détection des jeux et de leurs saves**, la **sauvegarde vers
> votre serveur** et la **restauration**, d'un jeu ou de tous les jeux installés sur un nouvel appareil, avec
> annulation possible. L'interface graphique arrive ensuite.

## Ce que SaveSync détecte

- **Steam** sous Windows (dossier lu dans le registre) et sous Linux, y compris Steam en Flatpak ou Snap, avec toutes
  les bibliothèques de jeux et tous les comptes de la machine.
- **Jeux non-Steam** ajoutés à Steam (`shortcuts.vdf`), identifiés par leur nom, car leur identifiant Steam change
  d'une machine à l'autre.
- **Jeux Windows lancés avec Proton** (Steam Deck, Linux) : leurs saves sont retrouvées dans le prefix du jeu, sans
  les fichiers de Windows, les caches ni les journaux.
- **Steam Cloud** : les jeux qu'il suit déjà sont repérés, pour ne jamais restaurer par-dessus lui.

Les emplacements des saves viennent du manifeste communautaire Ludusavi (voir [Données](#données-des-emplacements-de-saves)).
Pour un jeu Proton absent du manifeste, SaveSync retient le profil Windows du jeu et marque le résultat « à confirmer ».

Chaque fichier reçoit un **chemin portable** (par exemple `<winDocuments>/My Games/Jeu/save.sav`) : une save
sauvegardée sous Windows pourra être restaurée sur un Steam Deck, et inversement.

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
| `crates/savesync-agent` | Cœur de l'app : `detect` (jeux et saves), `client` (découverte, appairage, échanges avec le serveur), `state` (données locales), `engine` (sauvegarde et surveillance des parties), `restore` (restauration, copies de sécurité, annulation) |
| `crates/savesync-cli` | Commande `savesync`, pour essayer la sauvegarde et la restauration de bout en bout avant l'interface graphique |

Rust stable récent :

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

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
| `savesync watch` | Reste au premier plan : chaque jeu Steam est sauvegardé 10 s après sa fermeture, tous les jeux sont vérifiés toutes les 30 min, et les sauvegardes en attente partent dès le retour du serveur (Ctrl+C pour arrêter) |
| `savesync restore <jeu> [--version n°]` | Restaure la dernière version du jeu, ou la version indiquée (numéro affiché par `savesync versions`). Un aperçu indique les fichiers ajoutés et remplacés, puis une confirmation est demandée |
| `savesync restore --all` | Nouvel appareil : restaure la dernière version de chaque jeu installé ici. Les jeux pas encore installés, ou jamais lancés sur cet appareil, attendent : relancez la commande après leur installation |
| `savesync undo <jeu>` | Annule la dernière restauration du jeu : ses fichiers d'avant sont remis en place. L'annulation peut elle-même être annulée |
| `savesync unlink` | Délie cet appareil du serveur : il oublie l'adresse du serveur et son accès. Rien n'est supprimé sur le serveur |

`restore` accepte `--dry-run` (aperçu seul, rien n'est écrit), `--yes` (sans question) et `--steam-cloud` : un jeu
suivi par Steam Cloud n'est restauré que sur cette demande explicite, puisque Steam remet lui-même ses sauvegardes en
place. Une restauration est refusée tant que le jeu est ouvert. Elle ne perd jamais rien : si les sauvegardes de
l'appareil ne sont pas encore sur le serveur, elles y sont d'abord envoyées (version « avant restauration ») et la
restauration est refusée si le serveur ne répond pas ; les fichiers remplacés sont aussi copiés sur l'appareil pendant
30 jours (dossier `safety` des données de l'app) ; chaque fichier téléchargé est vérifié avant d'être mis en place, et
tout est remis comme avant en cas d'échec. Une save Windows se restaure dans un jeu lancé avec Proton, et inversement.

`--steam dossier` indique le dossier de Steam s'il n'est pas trouvé. Seuls les fichiers modifiés sont envoyés ; si le
serveur est injoignable, la sauvegarde est gardée sur l'appareil et part plus tard. L'accès de l'appareil au serveur
est rangé dans le trousseau du système, ou à défaut dans un fichier réservé à votre compte. Les données de l'app sont
dans `%LOCALAPPDATA%\SaveSync` (Windows) ou `~/.local/share/savesync` (Linux) ; la variable `SAVESYNC_DATA_DIR`
permet d'en choisir un autre, par exemple pour un essai.
