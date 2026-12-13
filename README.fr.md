# MCSM — Minecraft & Hytale Server Manager

🇬🇧 [English](README.md) · 🇫🇷 **Français**

Application Rust (egui) pour gérer les serveurs Minecraft et Hytale installés sur ton PC, avec un thème sombre : fond ardoise profond et accent sarcelle/cyan.

> MCSM est disponible en français et en anglais : la langue est demandée au premier lancement (PC et Android) et se change à tout moment dans les Paramètres (bouton 🌐 sur Android).

- **Serveurs vanilla et moddés** : Vanilla, Paper, Fabric, Forge, NeoForge. Tu peux aussi importer un modpack Modrinth (recherche intégrée ou fichier `.mrpack`) ou un serveur déjà présent sur le disque.
- **Serveurs dédiés Hytale** : installation et mise à jour via le `hytale-downloader` officiel, authentification du serveur en un clic, édition de `config.json`, mods `.zip`/`.jar` (voir plus bas).
- **Console en direct** : couleurs par niveau de log, envoi de commandes, joueurs connectés, RAM utilisée, uptime.
- **Configuration** : `server.properties` éditable (les booléens deviennent des cases à cocher), mémoire JVM, choix de Java (détection automatique dans `/usr/lib/jvm` selon le Java exigé par le manifeste Mojang), arguments JVM, redémarrage automatique après un crash.
- **Un port par serveur** : deux serveurs ne partagent jamais un port. Un nouveau serveur reçoit le premier port libre (à partir de 25565 pour Minecraft, 5520 pour Hytale) si tu n'en choisis pas ; un port déjà utilisé par un autre serveur est refusé (création, `server-port`, options Hytale), et un serveur ne démarre pas tant qu'un serveur en marche occupe son port.
- **Java automatique** : à la création d'un serveur, MCSM télécharge la version exacte de Java nécessaire (Eclipse Temurin, chez Adoptium) si elle manque, sans mot de passe. Voir [Java](#java).
- **Mods / plugins** : recherche Modrinth filtrée sur le chargeur et la version du serveur. Les dépendances obligatoires sont installées aussi, chaque fichier étant vérifié avec l'empreinte publiée (SHA-512, ou SHA-1). On peut activer ou désactiver un mod (`.jar.disabled`) ou le supprimer.
- **Ressources par serveur**, rapportées à ce qui lui est **alloué** (voir plus bas) : CPU, RAM, disque, diagnostic du lag, et choix des cœurs CPU du serveur.
- **Sauvegardes zip** : monde, configuration et mods. Si un serveur Minecraft tourne, `save-off` puis `save-all flush` sont envoyés avant la copie. Les fichiers retéléchargeables (bibliothèques, `Assets.zip` et binaires Hytale) sont exclus, et les archives déjà compressées sont copiées telles quelles. Voir [Sauvegardes et restauration](#sauvegardes-et-restauration).
- **Claude** : un onglet de discussion intégré, plus un serveur MCP pour que `claude` dans ton terminal puisse piloter l'application.
- **Accès à distance** : depuis un autre PC équipé de MCSM, on gère les serveurs de l'hôte (console, configuration, mods, sauvegardes, création). La connexion est chiffrée en TLS et protégée par un code de connexion qui n'est jamais stocké en clair.
- **Application Android** : le même accès distant depuis un smartphone (console, démarrer/arrêter, ressources et diagnostic du lag, configuration, mods, sauvegardes, authentification et mise à jour Hytale). Voir [Application Android](#application-android).

## Captures d'écran

| Console en direct | Ressources et diagnostic du lag |
|---|---|
| [![Console en direct](docs/screenshots/fr/console.png)](docs/screenshots/fr/console.png) | [![Ressources et diagnostic du lag](docs/screenshots/fr/resources.png)](docs/screenshots/fr/resources.png) |
| **Mods et recherche Modrinth** | **Configuration d'un serveur** |
| [![Mods et recherche Modrinth](docs/screenshots/fr/mods.png)](docs/screenshots/fr/mods.png) | [![Configuration d'un serveur](docs/screenshots/fr/config.png)](docs/screenshots/fr/config.png) |

**Application Android : serveurs, console, ressources**

[![Application Android : serveurs, console, ressources](docs/screenshots/fr/android.png)](docs/screenshots/fr/android.png)

<sub>Serveurs et joueurs de démonstration. Clique sur une image pour l'agrandir.</sub>

## Installation

Des paquets prêts à installer sont joints à chaque [release GitHub](https://github.com/BaRian29/MCSM/releases/latest) (à partir de la version 1.0) : prends celui de ton système.

| Système | Fichier | Installation |
|---|---|---|
| Debian 12+, Ubuntu 22.04+, Mint, Pop!_OS… | `mcsm_<version>_amd64.deb` | `sudo apt install ./mcsm_<version>_amd64.deb` |
| Arch Linux et dérivées | `mcsm-<version>-1-x86_64.pkg.tar.zst` | `sudo pacman -U mcsm-<version>-1-x86_64.pkg.tar.zst` |
| NixOS (ou Nix ailleurs) | le flake de ce dépôt | voir [NixOS](#nixos) |
| Autres distributions glibc (Fedora, openSUSE…) | `mcsm-<version>-linux-x86_64.tar.gz` | décompresse-la, puis `./install.sh` (dans `~/.local`, sans root) |
| Android 8+ (ARM 64 bits) | `mcsm-<version>.apk` | ouvre-la sur le téléphone (autorise l'installation depuis cette source) |

Le `.deb`, le paquet Arch et l'archive contiennent le même binaire, compilé sur Ubuntu 22.04 pour un processeur x86-64 générique (glibc 2.35 ou plus récente). Ils installent la commande `mcsm`, une entrée de menu, l'icône et le service systemd utilisateur `mcsm-headless`. Java est facultatif : MCSM télécharge la version dont un serveur a besoin (voir [Java](#java)).

**Mise à jour** : installe le nouveau paquet de la même façon. Si MCSM tourne dans la zone de notification, l'ancienne version reste en mémoire : quitte-la (clic droit sur l'icône → « Quitter ») puis relance-la.

### NixOS

```bash
nix run github:BaRian29/MCSM                 # l'essayer sans l'installer
nix profile install github:BaRian29/MCSM     # l'installer pour ton utilisateur
```

Ou dans une configuration NixOS en flake : ajoute l'entrée `mcsm.url = "github:BaRian29/MCSM";`, puis `mcsm.packages.${pkgs.system}.default` à `environment.systemPackages` (ou utilise `mcsm.overlays.default`). Le paquet enveloppe `mcsm` avec les bibliothèques graphiques et les outils qu'il appelle.

Sur NixOS, **installe Java avec Nix** (`programs.java.enable = true;` ou `pkgs.jdk21`, `pkgs.temurin-bin-25`…) : MCSM le trouve par le `PATH` ou `$JAVA_HOME`. Le JDK Temurin téléchargé chez Adoptium et le `hytale-downloader` officiel sont des binaires Linux génériques que NixOS ne sait pas lancer tels quels (sauf avec `programs.nix-ld.enable = true;`).

### Depuis les sources

Rust 1.95 minimum pour compiler. Pour mettre à jour les dépendances, utilise Cargo 1.100 ou plus récent afin de respecter le délai de quatre jours.

```bash
cargo build --release --locked -p mcsm && ./target/release/mcsm     # -p mcsm : seule l'application PC

cd packaging && makepkg -si                                 # Arch : construire et installer le paquet
cd packaging && makepkg -f                                  # … ou seulement le construire (les tests tournent pendant la construction)
```

Un paquet construit avec `makepkg` sur ton propre PC n'est **pas** portable : il exige une glibc aussi récente que la tienne et, si `makepkg.conf` règle `target-cpu=native` (comme sur certaines distributions basées sur Arch), un processeur comme le tien. Les paquets des releases n'ont pas cette limite.

### Ce qui dépend du système

MCSM fonctionne sur toute distribution Linux **glibc** avec un bureau Wayland ou X11.

| Besoin | Fourni par | S'il manque |
|---|---|---|
| Java | les paquets OpenJDK de la distribution, SDKMAN, IntelliJ, Nix… (détectés dans `/usr/lib/jvm`, `/usr/lib64/jvm`, `/opt`, `~/.sdkman`, `~/.jdks`, `$JAVA_HOME`, `PATH`) | MCSM le télécharge chez Adoptium (pas sur NixOS) |
| `tar`, `taskset`, `xdg-open` | les paquets `tar`, `util-linux` et `xdg-utils`, présents presque partout (dépendances des paquets) | pas de téléchargement de Java / pas d'épinglage des cœurs / dossiers et liens ne s'ouvrent pas |
| Boîtes « Parcourir… » | `xdg-desktop-portal` (tous les grands bureaux) | saisir le chemin à la main (i3, sway nus…) |
| Icône de notification | StatusNotifierItem : KDE, Xfce, Cinnamon, Budgie ; GNOME avec *AppIndicator* | fermer la fenêtre quitte MCSM |
| Service `mcsm-headless` | systemd | lancer `mcsm headless` soi-même (OpenRC, runit…) |

## Java

Chaque version de Minecraft exige un Java précis (manifeste Mojang : 1.20.5+ → 21, 1.18–1.20.4 → 17, ≤ 1.16 → 8), et Hytale demande Java 25. MCSM utilise les JVM du système (`/usr/lib/jvm`, `$JAVA_HOME`) et celles qu'il a installées lui-même.

- **À la création** (nouveau serveur, modpack Modrinth, `.mrpack`, Hytale), la case « Télécharger Java automatiquement s'il manque » (cochée par défaut) installe la version **exacte** requise si elle n'est pas déjà là. Ça passe par la barre des tâches comme tout téléchargement.
- **Paramètres → ☕ Java sur ce PC** liste les JVM, télécharge une version (8, 17, 21, 25) et met à jour celles installées par MCSM (« Mettre à jour »).
- **Onglet Configuration d'un serveur** : si son Java manque, un bouton « ⬇ Télécharger Java N » apparaît (aussi sur Android et depuis un PC distant avec un code Admin).
- En ligne de commande : `mcsm call '{"op":"install_java","major":21}'` ; pour Claude, l'outil `install_java`.

Le JDK (Eclipse Temurin, ~200 Mo) vient de l'API d'Adoptium : l'archive est téléchargée en HTTPS depuis `github.com/adoptium`, comparée à la somme SHA-256 publiée par Adoptium, extraite avec `tar` dans un dossier temporaire, revérifiée (`bin/java`, version), puis mise en place dans `~/.local/share/mcsm/java/<version>/`. Aucun droit administrateur n'est nécessaire, et ces JDK ne sont pas mis à jour par le gestionnaire de paquets : utilise le bouton « Mettre à jour ».

## Langue

MCSM parle **français** et **anglais**. Au premier lancement, avant tout le reste, un écran demande laquelle utiliser (celle du système est mise en avant). Pour changer ensuite :

- PC : **Paramètres → 🌐 Langue** ; le menu de l'icône de notification suit aussitôt ;
- Android : le bouton **🌐** en haut de la liste des hôtes ;
- ligne de commande : le même réglage (`language = "fr"` ou `"en"` dans `~/.config/mcsm/config.toml`) ; sans lui, la langue du système (`LANG`) est utilisée.

Les messages produits par un hôte distant (erreurs, tâches, diagnostic du lag) restent dans la langue de cet hôte. Les descriptions des outils MCP lues par Claude restent en français ; Claude répond quand même dans la langue de l'interface.

## Arrière-plan et zone de notification

MCSM place une icône dans la zone de notification, à côté de l'horloge (protocole `StatusNotifierItem` : KDE Plasma, Xfce, Cinnamon… ; sous GNOME, il faut l'extension *AppIndicator*).

- **Fermer la fenêtre** (croix, Alt+F4) la retire de l'écran et de la barre des tâches, mais MCSM **continue de tourner** : serveurs, socket pour Claude Code et accès à distance restent actifs.
- **Clic gauche sur l'icône** : la fenêtre réapparaît, dans l'état où tu l'as laissée.
- **Clic droit sur l'icône** : « Afficher MCSM », le nombre de serveurs en ligne, et **« Quitter »**, seule façon d'arrêter l'application. Les serveurs démarrés sont alors arrêtés proprement (`stop`, jusqu'à 60 s) avant la sortie.
- L'infobulle indique combien de serveurs sont en ligne.
- **Une seule instance** : relancer MCSM (menu, recherche, `mcsm`) pendant qu'il tourne réaffiche la fenêtre existante, même rangée dans la zone de notification, au lieu d'en ouvrir une seconde.
- Si le bureau ne propose pas de zone de notification, MCSM le signale au démarrage et la fermeture de la fenêtre quitte l'application comme avant (après l'arrêt propre des serveurs).

## Serveurs Hytale

« Nouveau serveur » demande d'abord le jeu (Minecraft ou Hytale) ; choisis **Hytale**, puis le canal (`release` ou `pre-release`).

1. **Téléchargement** : MCSM récupère `hytale-downloader` (archive officielle `downloader.hytale.com`) dans `~/.cache/mcsm/hytale/`, puis le lance. La première fois, la tâche en bas de la fenêtre affiche une **URL d'autorisation** cliquable : ouvre-la et connecte-toi avec ton compte Hytale. Les jetons du téléchargeur sont gardés dans ce dossier pour les fois suivantes.
2. **Disposition** : l'archive est aplatie dans le dossier du serveur (`HytaleServer.jar`, `HytaleServer.aot`, `Assets.zip`, puis `config.json`, `mods/`, `universe/` au premier démarrage).
3. **Lancement** : `java [-XX:AOTCache=HytaleServer.aot] -jar HytaleServer.jar --assets Assets.zip --bind 0.0.0.0:<port> --auth-mode …`. Java 25 et 4 Gio minimum ; le port par défaut est **5520 en UDP** (QUIC) — c'est lui qu'il faut ouvrir sur le pare-feu et la box.
4. **Authentification du serveur** : au premier démarrage, clique sur « 🔑 Authentifier le serveur » (console). MCSM envoie `auth login device` ; l'URL et le code s'affichent dans un bandeau : clique sur le lien (ou « Ouvrir ↗ ») pour l'ouvrir dans ton navigateur par défaut, ou « Copier ». Les codes de couleur de la console Hytale sont retirés avant l'analyse, pour que le code transmis soit exactement celui attendu par le site. **Dès que tu as approuvé**, MCSM envoie `auth persistence Encrypted` : Hytale enregistre alors les identifiants chiffrés dans `auth.enc` (l'envoyer avant la connexion ne sauvegarde rien). Aux démarrages suivants, si Hytale ne recharge pas `auth.enc` de lui-même, MCSM le lui demande. Un indicateur au-dessus de la console donne l'état : non authentifié, en attente, « pas encore enregistré », « ✔ identifiants enregistrés », ou échec d'enregistrement (Hytale chiffre `auth.enc` avec un identifiant de la machine : vérifie alors `/etc/machine-id`).
5. **Configuration** : l'onglet Configuration édite `config.json` à plat (`MaxPlayers`, `Update.Enabled`…) en respectant les types JSON, plus une carte Hytale (port UDP, mode `authenticated`/`offline`, sauvegardes intégrées `--backup`). Les mondes se règlent dans `universe/worlds/<monde>/config.json` via les fichiers (ou Claude).
6. **Mods** : Modrinth ne distribue pas de mods Hytale. « Ajouter un fichier… » envoie des `.zip`/`.jar` (CurseForge…) dans `mods/`, y compris depuis un PC distant. Activation/désactivation comme pour Minecraft.
7. **Mise à jour** : serveur arrêté, « ⬇ Mettre à jour Hytale » retélécharge la dernière version du canal sans écraser les `.json` existants.

Les ressources (CPU par cœur, heap, GC…) fonctionnent comme pour Minecraft, avec en plus une **charge par monde** : Hytale fait tourner une boucle de tick par monde (`WorldThread - <monde>`, cible 30 TPS), MCSM affiche pour chacun son tick, l'éclairage (`ChunkLighting`) et la carte (`WorldMap`). Le diagnostic nomme le monde saturé et donne des conseils Hytale (`MaxViewRadius`, répartition des joueurs entre mondes) au lieu des conseils Minecraft (Lithium, spark, Chunky…). L'occupation disque est détaillée par monde (`universe/worlds/*`).

## Serveurs Horizon

[Horizon](https://playhorizon.dev) réécrit Minecraft Java 26.3 en Rust : un serveur sans Java, qui démarre en une seconde et accepte les clients Java 26.3 et Horizon. Dans « Nouveau serveur », choisis la carte **Horizon** (sur PC ou dans l'assistant Android, code Admin).

1. **Outils officiels** : MCSM télécharge le lanceur d'Horizon depuis sa **liste des versions signée** (clé Ed25519 épinglée, comme le script d'installation officiel), vérifie son empreinte SHA-256 et sa taille, puis installe la dernière Nightly. Tout reste dans un dossier privé de MCSM (`~/.local/share/mcsm/horizon/`, droits 700), isolé de ton propre Horizon.
2. **Fichiers du jeu** : Horizon ne fournit aucun fichier de Minecraft. La première fois, la tâche affiche un **lien Microsoft et un code** : connecte-toi avec le compte qui possède Minecraft: Java Edition (sur le téléphone, réservé aux codes Admin). Les fichiers 26.3 (~2 Go) sont ensuite téléchargés chez Mojang, une seule fois par hôte. Un code non utilisé expire au bout d'environ 15 minutes : relance alors l'opération.
3. **Serveur** : `horizon-server init` crée le dossier (EULA, port, vérification des comptes) puis MCSM lance `horizon-server run`. MCSM coupe le panneau web, les sauvegardes et le redémarrage d'Horizon : il fait déjà la surveillance, les sauvegardes et le redémarrage automatique.
4. **Configuration** : l'onglet Configuration lit et modifie `server.toml` par `horizon-server config`, qui vérifie chaque valeur. Les sections `engine`, `api`, `panel`, `backups` et `updates` restent réservées à MCSM (`engine.path` désigne le programme lancé), et `server.toml` ne se modifie pas par les outils de fichiers.
5. **Joueurs** : console, listes et actions comme pour Minecraft ; serveur arrêté, MCSM passe par `horizon-server` (liste blanche, op, bannissements, avec la recherche de compte d'Horizon).
6. **Mods** : l'onglet Mods cherche dans le **registre officiel d'Horizon** (mods de contenu et WebAssembly pour le serveur, relus par l'équipe d'Horizon). Chaque fichier est vérifié comme par le lanceur : empreinte SHA-256, signature minisign de l'auteur s'il en publie une, mods retirés par le registre, et `horizon-mod.toml` du bon projet. Les mods vont dans `horizon-mods/` et sont activés dans `horizon-mods.txt` ; mises à jour, version précédente et sauvegarde préalable comme pour Modrinth. Les mods « client » ne s'installent pas sur un serveur.
7. **Mise à jour** : serveur arrêté, « ⬆ Mettre à jour Horizon » installe la dernière Nightly signée (et prépare ses fichiers), « ↩ Revenir à … » rend la version d'avant.

Un serveur Horizon déjà créé ailleurs (`horizon-server init`) s'importe par « Serveur existant » : il tourne avec la version d'Horizon installée par MCSM (crée d'abord un serveur Horizon pour l'installer). Les ressources mesurent le processus du jeu (`horizon-client`), pas le superviseur, et « Tuer » arrête aussi le jeu. Les **mods natifs** (code Rust compilé sur l'hôte, sans bac à sable) ne sont pas encore pris en charge.

## Ressources et diagnostic du lag (onglet « Ressources »)

Toutes les valeurs sont rapportées à **ce qui est alloué au serveur**, pas à la machine entière.

| Mesure | Détail |
|---|---|
| **CPU** | charge par rapport aux cœurs autorisés (`Cpus_allowed_list`) ; `1.3 cœur utilisé sur 2` = 65 % |
| **Tick** | charge de la boucle de jeu, en % d'**un** cœur : 100 % signifie que le serveur ne tient plus 20 TPS (Minecraft, « Server thread ») ou que le monde le plus chargé ne tient plus 30 TPS (Hytale) |
| **Charge par monde** | Hytale : tick, éclairage et carte de chaque monde, et le cœur utilisé |
| **Répartition par activité** | tick, chunks/workers (`Worker-Main`, C2ME, `WorldMap`…), GC, JIT, réseau (Netty, `ServerWorkerGroup`), E/S (`Document Writer`…), pool parallèle (`ForkJoinPool`), autres |
| **Cœurs** | pour chaque cœur : charge totale, part du serveur et part des autres programmes, threads présents ; les cœurs non alloués sont grisés |
| **Threads** | les 20 plus actifs, avec leur activité, leur charge et le cœur sur lequel ils tournent |
| **Mémoire** | heap Java utilisé / Xmx alloué, mémoire du processus, % du temps passé en GC |
| **Disque** | lectures et écritures (Mo/s), occupation par monde, mods/configs, logs, runtime, sauvegardes, espace libre |

Courbes sur 6 minutes (un point toutes les 2 s). Sources : `/proc` et les compteurs `hsperfdata` de la JVM, lus passivement sans surcoût. Si les flags d'Aikar désactivent ces compteurs (`-XX:+PerfDisableSharedMem`), MCSM se rabat sur `jcmd GC.heap_info` toutes les 10 s.

**Noms des threads.** Le noyau limite les noms à 15 caractères : Java ≤ 25 les coupe à la fin (`WorldThread - d`), Java récent les abrège au milieu (`WorldTh..efault`, `C2 Comp..hread0`). MCSM reconnaît les deux formes pour classer les threads, et récupère les vrais noms (`WorldThread - default`) par `jcmd <pid> Thread.print`, lancé en arrière-plan uniquement quand de nouveaux threads ont un nom tronqué, au plus une fois par minute (le vidage marque une pause de quelques millisecondes de la JVM). Sans `jcmd`, les mondes s'affichent avec un nom partiel (`…efault`).

**Diagnostic « d'où vient le lag ? »**, calculé en continu :
- thread principal (Minecraft) ou monde (Hytale) saturé (lag de tick : entités, fermes, chunks) ;
- tous les cœurs alloués saturés ;
- **cœur de la boucle de tick partagé avec d'autres programmes** ;
- ramasse-miettes trop actif ou heap plein ;
- génération de chunks intense, pool parallèle chargé, réseau chargé, écritures disque massives, compilation JIT au démarrage.

Seuils et conseils dépendent du jeu (Minecraft : 20 TPS, Hytale : 30 TPS).

**Cœurs alloués** (codes Admin) : coche les processeurs du serveur. Ils sont regroupés par cache L3 (CCD), avec les cœurs `P`/`E` (Intel hybride), `3D` (V-Cache) et `HT` (SMT) repérés. Le choix est appliqué **à chaud** (`taskset -a`) et au démarrage (`taskset -c`), puis enregistré dans `mcsm.toml`.

Claude dispose des mêmes informations : `get_metrics` (avec le diagnostic), `cpu_topology` et `set_cpu_cores`. Demande-lui par exemple « mon serveur lag, regarde d'où ça vient ».

## Joueurs

Sur PC ou Android, ouvre **Joueurs** pour voir qui est en ligne. Sélectionne un joueur connecté ou un nom dans l’historique, ou saisis le nom d’un joueur absent. Choisis une action et confirme. Les codes Opérateur et Admin permettent d’expulser, de bannir, de débannir, de donner ou de retirer le rôle d’opérateur, de gérer les entrées de la liste blanche et de l’activer ou la désactiver. L’hôte traduit chaque action en commande du jeu. Consulte la console pour lire la réponse du serveur.

L’hôte conserve les 200 dernières arrivées et sorties de chaque serveur, même après redémarrage. L’heure affichée est celle de l’appareil. MCSM lit les journaux de Minecraft et de Hytale pour suivre les présences. Un changement de monde dans Hytale compte pour une seule session.

- **Joueurs vus** : pour chaque joueur, première et dernière venue, temps de jeu cumulé et nombre de sessions (5 000 joueurs au plus par serveur), triables par dernière venue, temps de jeu, première venue ou nom. L’UUID annoncé par Minecraft à la connexion est retenu.
- **Listes Minecraft** : liste blanche (et si elle est activée), opérateurs, bannis et adresses bannies, lues dans `whitelist.json`, `ops.json`, `banned-players.json` et `banned-ips.json`. Le bouton à côté d’un nom prépare son retrait, à confirmer. Les adresses IP bannies sont masquées pour les codes Lecture et Opérateur.
- **Serveur Minecraft arrêté** : les actions modifient directement ces fichiers (en marche, le serveur les réécrit lui-même : MCSM passe par la console). L’UUID d’un joueur à ajouter vient de son bilan, sinon de Mojang si le serveur vérifie les comptes (`online-mode=true`). Serveur hors ligne et joueur jamais venu : démarre le serveur pour l’ajouter. Un fichier illisible ou remplacé par un lien n’est jamais réécrit.
- **Hytale** : le format de ses listes n’est pas documenté ; gère-les avec les actions, serveur démarré.

## Mise à jour des mods et plugins

Dans **Mods / Plugins**, la recherche part seule à l’ouverture de l’onglet ; l’hôte en garde le résultat une heure tant que le dossier des mods ne change pas (**Rechercher à nouveau** l’ignore). Le nombre de mises à jour disponibles et l’heure de la recherche s’affichent. MCSM envoie les empreintes SHA-512 des JAR installés à Modrinth en une requête, fichiers désactivés compris. La version Minecraft et le chargeur doivent être connus (Fabric, Forge, NeoForge ou Paper). Les projets privés ou absents de Modrinth peuvent ne donner aucun résultat : ils sont listés sous **Source inconnue**, à mettre à jour toi-même.

Avec un code Admin, sélectionne **Mettre à jour** en face d’une version compatible ou **Version précédente** pour revenir en arrière hors ligne. L’hôte vérifie la version et le téléchargement, conserve le nom et l’état d’activation du fichier et garde une copie précédente par fichier. Si la nouvelle version exige un projet Modrinth absent, il est installé avec elle (et retiré si le remplacement échoue). Si ce projet est déjà là dans une autre version que celle exigée, ou désactivé, MCSM refuse et te laisse le mettre à jour ou l’activer. Redémarre le serveur s’il tourne pour appliquer le changement. Supprimer ou remplacer manuellement un mod efface sa copie de retour arrière.

- **Sauvegarder le serveur avant la mise à jour** (coché par défaut) : sauvegarde complète d’abord, au cas où un mod migre sa configuration ou le monde ; si elle échoue, rien n’est mis à jour.
- **Tout mettre à jour** : récapitulatif à confirmer, une seule sauvegarde, puis chaque mod. Un échec n’arrête pas les autres ; chacun garde sa version précédente.

## Sauvegardes et restauration

Onglet **Sauvegardes** d'un serveur (PC et Android), ou `mcsm backup` en ligne de commande.

- **Rotation** : chaque serveur garde ses **10 dernières sauvegardes** par défaut (0 = toutes). Les plus anciennes sont supprimées après chaque nouvelle sauvegarde. Seules les sauvegardes créées par MCSM pour ce serveur sont concernées : un zip déposé à la main dans le dossier n'est jamais supprimé.
- **Épingler** (📌, code Admin à distance) : une sauvegarde épinglée n'est jamais supprimée par la rotation et ne compte pas parmi les sauvegardes gardées. Ainsi, quelqu'un qui enchaîne les sauvegardes avec un code Opérateur ne peut pas faire disparaître une bonne sauvegarde épinglée.
- **Sauvegarde à l'arrêt** (désactivée par défaut) : une sauvegarde après chaque arrêt demandé (bouton, `stop`, commande à distance). Elle n'a pas lieu après un crash, un redémarrage ou la fermeture de MCSM, ni si la dernière sauvegarde a moins de 10 minutes.
- **Restaurer**, serveur arrêté, au choix :
  - **tout le serveur** : monde, configuration et mods redeviennent ceux de la sauvegarde (un mod ajouté depuis disparaît) ;
  - **monde seulement** : les dossiers du monde (`level-name`, son Nether et son End ; `universe` pour Hytale) sont remplacés, les mods et la configuration actuels restent.

  Dans les deux cas, ne sont jamais remplacés : les réglages MCSM du serveur (`mcsm.toml` : mémoire, Java, arguments JVM, rotation), les identifiants Hytale et ce que la sauvegarde n'emporte pas (bibliothèques, journaux).
- **Annuler une restauration** : l'état actuel est d'abord sauvegardé (`…-pre-restore.zip`, badge « avant restauration »). Restaurer cette copie annule la restauration. Les 3 dernières copies sont gardées, en plus de la rotation.
- **Sûreté** : l'archive est extraite à part avant de toucher au serveur, puis les dossiers sont échangés par renommage, annulé en cas d'erreur. Une archive avec des chemins `../`, absolus ou des liens symboliques est refusée en entier. La taille extraite est contrôlée et 2 Gio restent toujours libres. Le serveur ne peut pas démarrer pendant une sauvegarde ou une restauration. La restauration est refusée si un programme tourne dans le dossier du serveur (y compris un serveur lancé par une autre instance de MCSM).
- **À distance** : créer et lister les sauvegardes dès le rôle Opérateur (Lecture pour lister) ; restaurer, supprimer, épingler et régler la rotation demandent un code **Admin**. Ces actions ne sont pas proposées à Claude.
- Pendant une restauration, les fichiers du serveur sont gelés : outils de fichiers, mods, `server.properties`, EULA et réglages Hytale sont refusés jusqu'à la fin.

```bash
mcsm backup create <serveur>
mcsm backup list <serveur>
mcsm backup restore <serveur> <fichier.zip> [--world]
mcsm backup delete <serveur> <fichier.zip>
mcsm backup pin <serveur> <fichier.zip> [--off]
mcsm backup policy <serveur> --keep 10 --on-stop true
```

## Tâches planifiées

Onglet **Planning** d'un serveur (PC et Android), ou `mcsm schedule` en ligne de commande. Les heures sont celles du PC hôte (changements d'heure compris : une heure qui n'existe pas au passage à l'heure d'été est décalée, une heure qui existe deux fois à l'automne ne compte qu'une fois).

- **Quand** : chaque jour (ou certains jours) à `HH:MM`, ou toutes les N heures depuis minuit (6 : 0 h, 6 h, 12 h, 18 h).
- **Quoi** : redémarrer, arrêter, démarrer, sauvegarder (avec la rotation), ou envoyer une commande console d'une ligne (pas de commande `auth`). Un redémarrage, un arrêt ou une commande ne font rien si le serveur est arrêté ; un démarrage ne fait rien s'il tourne déjà.
- **Avertissements** : avant un redémarrage ou un arrêt planifié, les joueurs d'un serveur Minecraft sont prévenus 15, 5 et 1 minute avant (`say`, dans la langue de MCSM). Le redémarrage a lieu même s'il reste des joueurs. Retirer ou modifier la tâche pendant le compte à rebours l'annule.
- **Tâches manquées** (MCSM fermé ou PC en veille à l'heure prévue) : une sauvegarde manquée est faite une fois au retour ; les autres tâches manquées sont seulement notées dans l'historique.
- **Lancer maintenant** : exécute une tâche tout de suite, sans avertissement.
- Le planning s'exécute dans l'application ouverte ou dans `mcsm headless`. Historique des 50 dernières exécutions par serveur.
- **À distance** : le planning est visible par tous les codes ; un code **Opérateur** peut lancer une tâche existante (une sauvegarde reste limitée à une toutes les 10 minutes) ; créer, modifier ou supprimer une tâche demande un code **Admin**. Le planning n'est pas modifiable par Claude.

```bash
mcsm schedule list <serveur>
mcsm schedule add <serveur> --at 04:00 --restart
mcsm schedule add <serveur> --at 20:30 --days sat,sun --backup
mcsm schedule add <serveur> --every 6 --command "say Pensez à voter !"
mcsm schedule run <serveur> t2
mcsm schedule remove <serveur> t2
```

## Fichiers des serveurs (onglet « Fichiers »)

Sur PC (serveur local ou hôte distant) et sur Android, l'onglet **Fichiers** parcourt le dossier du serveur. Touche un fichier texte pour le lire ; avec un code **Admin** (ou sur le PC local), modifie-le puis **Enregistrer**, crée un **Nouveau fichier** dans le dossier affiché, ou **Supprimer…** après confirmation. Redémarre le serveur pour qu'il relise sa configuration.

- Les règles sont celles de l'hôte (voir [Fichiers et paramètres des serveurs](#fichiers-et-paramètres-des-serveurs)) : texte de 1 Mio au plus, `mcsm.toml`, `libraries/` et les identifiants Hytale en lecture seule ou inaccessibles, ancienne version copiée dans l'historique, case « Autoriser la modification des fichiers à distance » sur l'hôte.
- Si le fichier a changé depuis son ouverture (le serveur ou quelqu'un d'autre l'a réécrit), MCSM refuse d'enregistrer : ferme-le et rouvre-le. Un nouveau fichier ne remplace jamais un fichier existant.
- Avec un code Lecture ou Opérateur, les fichiers sont en lecture seule et leurs secrets (mots de passe, jetons) restent masqués.

## Intégration Claude

### 1. L'onglet « Claude » dans l'application
Il lance `claude -p … --output-format stream-json` et lui passe une configuration MCP qui pointe vers `mcsm mcp`. Claude agit donc directement sur tes serveurs : créer, démarrer, lire les logs, installer des mods, modifier les propriétés… Les appels d'outils s'affichent dans la conversation, et la session reprend avec `--resume`.

Dans les paramètres, tu peux choisir le modèle. La case « Fichiers » autorise Claude à **modifier** les fichiers des serveurs, sur ce PC comme sur un hôte distant. Sans elle, Claude peut seulement les lire. La case « Console » (décochée par défaut) l'autorise à envoyer des commandes console (`say`, `op`…) et à arrêter, redémarrer ou tuer un serveur : sans elle, Claude te donne la commande à taper, pour qu'une consigne glissée dans le chat ne puisse pas lui faire répéter le contenu d'un fichier à tous les joueurs. La case « Configuration » (décochée par défaut) l'autorise à changer la configuration : propriétés, réglages (mémoire, Java, arguments JVM), mods, EULA, cœurs, création de serveur, Hytale (port, mise à jour, authentification). Sans elle, une consigne glissée dans le chat ne peut pas lui faire passer `online-mode=false` ni afficher un secret dans le MOTD, **même avec la case « Fichiers »** : les outils de fichiers refusent alors d'écrire `server.properties`, `eula.txt`, `ops.json`, les listes blanche et de bannis, les configurations Bukkit/Paper/Velocity, `config.json` et `permissions.json` de Hytale (serveur et mondes), les datapacks, `mods/`, `plugins/`, `kubejs/`, `scripts/`, les données de permissions (LuckPerms, FTB Ranks, `world*/serverconfig/`), leurs copies `.bak`/`.old`, et tout fichier de code ou de script (`.jar`, `.zip`, `.mcfunction`, `.js`, `.ts`, `.zs`, `.lua`, `.groovy`, `.py`, `.sh`…). Ajouter un mod par fichier (`add_content_file`) demande les deux cases. Démarrer un serveur et faire une sauvegarde restent toujours permis. Dans l'onglet, Claude voit en outre les secrets masqués (`••••••`) dans les fichiers, propriétés et journaux, et MCSM refuse toute écriture qui recopierait ce masque.

### Fichiers et paramètres des serveurs
Claude (local ou depuis un PC client) gère :
- **les paramètres** : `get_properties`/`set_properties` pour `server.properties`, et `update_settings` pour la mémoire, Java, les arguments JVM et le redémarrage automatique ;
- **les fichiers** : `list_files`, `read_file`, `edit_file` (remplacement d'un passage unique), `write_file` et `delete_file`. Ça couvre les configs de mods (`config/`), `ops.json`, `whitelist.json`, les datapacks…

Garde-fous :
- les chemins sont relatifs au dossier du serveur : `..`, chemins absolus et liens symboliques qui en sortent sont refusés ;
- seuls les fichiers texte de 1 Mio maximum sont acceptés, et l'écriture est atomique ;
- **chaque version écrasée ou supprimée est copiée** dans `~/.local/share/mcsm/backups/<id>/history/` ;
- `mcsm.toml` (passer par `update_settings`) et `libraries/` (arguments JVM de Forge) sont protégés ;
- `server.properties` est lu et écrit comme le fait Java : une valeur modifiée est échappée (un `\` final ne peut plus avaler la ligne suivante), les clés contenant une espace, `=`, `:`, `#`, `!` ou `\` sont refusées, et les lignes non modifiées sont réécrites à l'identique ;
- sur l'hôte, une case « Autoriser la modification des fichiers à distance » (activée par défaut) coupe cet accès pour tous les PC clients ;
- à distance, `java_path` doit être une JVM détectée sur l'hôte, pour qu'un client ne puisse pas lancer un programme arbitraire.

### 2. Claude Code dans ton terminal
```bash
mcsm register-claude --safe   # version protégée (recommandée pour l'usage courant)
# équivalent : claude mcp add --scope user mcsm -- /usr/bin/mcsm mcp --redact --lock-config --lock-console
mcsm register-claude          # version complète
```
La **version protégée** (cochée par défaut dans Paramètres → Intégration Claude Code) applique côté MCSM les mêmes protections que l'onglet Claude, cases décochées : secrets masqués, ni configuration ni code (outils masqués et refusés, fichiers sensibles en lecture seule), ni console ni arrêt des serveurs. Une consigne glissée dans le chat d'un joueur, lue dans les journaux, n'obtient alors rien de dangereux de MCSM.

⚠️ MCSM ne protège que ses propres outils. Dans une session Claude Code **sans demande de permissions** (`--dangerously-skip-permissions`), Claude dispose aussi de `Bash`, `Read`, `WebFetch`… et donc de tout ton PC : n'y lis pas les journaux des serveurs et n'y fais pas de diagnostic. Utilise l'onglet Claude de MCSM, ou une session où tu valides chaque action.

Ensuite, dans n'importe quel `claude` : « démarre mon serveur Fabric et dis-moi quand il est prêt », « installe Chunky sur survie et prégénère 2000 blocs », « crée un serveur Hytale et passe-le à 32 joueurs »…

Les outils MCP sont : `list_servers`, `server_info`, `start_server`, `stop_server`, `restart_server`, `kill_server`, `wait_until_ready`, `send_command`, `get_logs`, `read_log_file`, `create_server`, `import_modpack`, `accept_eula`, `get_properties`, `set_properties`, `update_settings`, `list_content`, `search_content`, `install_content`, `set_content_enabled`, `remove_content`, `backup`, `list_backups`, `list_versions`, `search_modpacks`, `list_java`, `install_java`, `list_jobs`, les outils ressources `get_metrics`, `cpu_topology` et `set_cpu_cores`, les outils fichiers `list_files`, `read_file`, `edit_file`, `write_file` et `delete_file`, et enfin `add_content_file` ainsi que les outils Hytale `hytale_login`, `configure_hytale` et `update_hytale` (réservés au rôle Admin à distance).

La suppression d'un serveur et l'import d'un dossier existant ne sont volontairement pas exposés à Claude : importer puis démarrer un dossier piégé (archive extraite dans Téléchargements…) exécuterait son code. L'import se fait dans l'interface, et un `mcsm.toml` trouvé dans le dossier importé est filtré (Java limité aux JVM détectées, arguments JVM sur liste blanche, fichiers de lancement relatifs au dossier).

Les actions qui touchent un processus (démarrer, arrêter, console) passent par le socket `$XDG_RUNTIME_DIR/mcsm.sock`, donc **l'application doit être ouverte**, ou `mcsm headless` doit tourner. Les autres actions (créer, configurer, modder) fonctionnent même application fermée.

## Accès à distance

### Sur le PC hôte (celui qui fait tourner les serveurs)
Dans **Paramètres → Ce PC comme hôte** : coche « Activer l'accès à distance », puis crée **un code par personne ou par PC**. Pour chaque code, tu choisis un nom et un rôle, puis tu cliques sur « Générer ».

Chaque code `XXXX-XXXX-XXXX-XXXX` (80 bits) n'est **affiché qu'une seule fois**. L'écran indique aussi l'adresse à saisir et l'**empreinte TLS** de l'hôte.

### Rôles
| Rôle | Peut faire |
|---|---|
| **Lecture** | voir les serveurs, leur état, la console, les ressources et le diagnostic du lag, `server.properties`, les mods, les sauvegardes, le planning, lire les fichiers |
| **Opérateur** | tout ce que fait Lecture, plus démarrer, arrêter, redémarrer et tuer un serveur, envoyer des commandes console, gérer les joueurs, faire des sauvegardes, lancer une tâche planifiée |
| **Admin** | tout : créer des serveurs, configurer (propriétés, mémoire, Java, arguments JVM), mods, fichiers, EULA, restaurer, supprimer et épingler des sauvegardes, rotation, planning, suppression |

- Le rôle est vérifié **par l'hôte à chaque requête**. Le changer dans la liste des codes s'applique immédiatement, même aux sessions ouvertes.
- Le Claude du client ne voit que les outils permis par son rôle : 17 en Lecture, 23 en Opérateur, 40 en Admin (les mesures sont consultables dès le rôle Lecture ; choisir les cœurs, ajouter des mods, installer Java et les outils Hytale restent réservés à Admin).
- Révoquer un code ne coupe que ce PC-là. « Tout révoquer » coupe tout le monde.
- Un ancien code unique (versions précédentes) apparaît comme « Code initial » avec le rôle Admin.

En ligne de commande (pratique pour un hôte en `mcsm headless`) :
```bash
mcsm host code --label "PC de Léo" --role viewer      # viewer | operator | admin
mcsm host codes                                     # liste (id, rôle, nom, date)
mcsm host role <id> operator                        # changer le rôle
mcsm host revoke <id>                               # ou --all
mcsm host enable --bind 0.0.0.0:47820 && mcsm headless
```

### Sur le PC client
Dans **Paramètres → Se connecter à un autre PC** :
1. Saisis l'adresse de l'hôte et clique sur « 1. Vérifier l'hôte ». Compare l'empreinte affichée avec celle de l'hôte.
2. Choisis un nom, saisis le code et clique sur « 2. Appairer ».

Le sélecteur en haut à droite permet ensuite de passer de **Ce PC** à l'hôte distant. Toute l'interface, y compris l'onglet Claude, agit alors sur l'hôte.

En ligne de commande :
```bash
mcsm remote pair 192.168.1.20 ABCD-EFGH-JKMN-PQRS --name salon
mcsm --remote salon list
mcsm --remote salon start survie
mcsm --remote salon logs survie -f
mcsm --remote salon register-claude      # ajoute « mcsm-salon » à Claude Code
```

### Sécurité
| Élément | Ce qui est stocké |
|---|---|
| Code de connexion | **nulle part** (affiché une fois) |
| Hôte (`~/.config/mcsm/config.toml`, droits 600) | sel aléatoire + pour chaque code : nom, rôle, `SHA-256(Argon2id(code, sel))` |
| Client (`~/.config/mcsm/remotes.toml`, droits 600) | jeton `Argon2id(code, sel)` + empreinte TLS épinglée |

- Argon2id (64 Mio, 3 passes) rend inexploitable un vol du fichier de l'hôte : il faudrait retrouver un code de 80 bits.
- **TLS 1.3** avec un certificat auto-signé généré sur l'hôte (`~/.config/mcsm/remote/`, droits 600). L'empreinte est épinglée dès l'appairage : une usurpation est détectée et refusée.
- **Appairage** : l'empreinte doit être **comparée** avec celle de l'hôte avant l'envoi du code (case à cocher dans l'interface ; en ligne de commande, confirmation « oui » ou `--fingerprint "…"`). Sans cette comparaison, un intermédiaire sur le réseau pourrait relayer l'appairage et récupérer le jeton.
- **Exposé sur Internet sans VPN** : tu peux ouvrir le port 47820 sur ta box. Le chiffrement est en TLS 1.3 uniquement, et un code **Admin** n'est accepté que depuis le réseau local ou un VPN (adresses privées, Tailscale `100.64.0.0/10`, IPv6 ULA et lien local) : un code Admin divulgué ne suffit pas à prendre la main depuis Internet. Les codes Lecture et Opérateur fonctionnent partout. La case « Accepter les codes Admin depuis Internet » lève cette limite (déconseillé). Un VPN reste plus sûr, car il cache complètement le port.
- **Journal des connexions** : connexions réussies, échecs, blocages et refus sont écrits dans `remote-access.log` (dossier de données, 0600, 1 Mio puis rotation), visibles dans Paramètres → Ce PC comme hôte et dans `mcsm host status`.
- **Anti-force brute et déni de service** : chaque échec est ralenti d'1 s, et une IP (un préfixe /64 en IPv6) est bloquée après 8 échecs : 15 minutes la première fois, puis deux fois plus longtemps à chaque récidive (jusqu'à 24 h). Une adresse ne peut pas ouvrir plus de 20 connexions par minute. Une session est limitée à 200 requêtes par 10 secondes, et, hors code Admin, à 10 recherches par minute sur les services en ligne (Modrinth, versions) et à une sauvegarde par serveur toutes les 10 minutes : un code divulgué ne peut ni remplir le disque, ni faire bannir l'adresse de l'hôte par ces services. Lignes limitées à 4 Kio avant authentification, puis 1 Mio pour les codes Lecture et Opérateur (160 Mio pour Admin, qui envoie des mods) ; 64 connexions simultanées au plus, dont 8 par adresse. Les lectures de fichiers vérifient la taille avant de lire (1 Mio maximum, fichiers ordinaires seulement) et les journaux ne sont lus que sur leurs 4 derniers Mio. Une seule sauvegarde à la fois par serveur, refusée sous 2 Gio d'espace libre.
- **Console** : une commande tient sur une seule ligne ; retours à la ligne et caractères de contrôle sont refusés (sinon `say x⏎auth login device` glisserait une seconde commande).
- **Console Hytale** : les commandes `auth …` (compte lié au serveur) sont réservées aux codes Admin. Le lien et le code d'autorisation « device » le sont aussi : pour les codes Lecture et Opérateur, l'hôte retire `auth_url` de `server_info` et masque `user_code=…` et « Enter code: … » partout (console, journaux, tâches), sinon un Opérateur pourrait approuver le lien en premier et lier **son** compte au serveur. Seul un lien affiché par le serveur lui-même (`Or visit: https://…hytale.com…`) est retenu : une ligne de chat (préfixe `[Chat]`, ou nom du joueur devant le lien) est ignorée. Les couleurs ANSI des journaux lus sur disque sont retirées avant le masquage.
- **Secrets** : pour les codes Lecture et Opérateur, les mots de passe, jetons et clés des fichiers de configuration (`rcon.password`, `Password` Hytale, `apiKey`, `rcon.pass`, jetons de bots…) et les URL de webhooks (Discord, Slack, Telegram) sont masqués, et les fichiers qui ne sont qu'un secret (`forwarding.secret` de Velocity, `*.key`, `*.pem`, keystores, `.env`, fichiers `*token*`) sont entièrement remplacés par le masque. Le masquage reste linéaire, même sur 4 Mio de journal rempli de `user_code=` par un joueur. Dans les journaux et la console, les valeurs qui suivent `token:`, `password=`, `apiKey:`… et les URL de webhooks sont masquées aussi (un mod qui affiche son jeton au démarrage), ainsi que les mots de passe dans les URL (`jdbc:mysql://utilisateur:mot_de_passe@…`, `mongodb://…`), les valeurs `Authorization: Bearer …` et les jetons reconnaissables à leur forme (bot Discord, GitHub, Slack, AWS). Les clés SSH (`id_rsa`, `id_ed25519`…) et `.netrc` sont entièrement masqués. Les identifiants Hytale (`auth.enc`, `auth.key`) ne sont accessibles à personne par les outils de fichiers.
- **Arguments JVM et Java** : venant de Claude ou d'un PC distant, les arguments qui exécutent du code, ouvrent un port de débogage ou désignent un fichier (`-javaagent`, `-agentlib:jdwp`, `-XX:OnOutOfMemoryError=…`, `-XX:AOTCache=…`, `@fichier`, `-Djava.…`), ouvrent une porte réseau (`-Dcom.sun.management.jmxremote…` : console JMX sans mot de passe, JNDI, RMI, proxy) ou écrivent le journal de la JVM par-dessus un fichier du serveur (`-Xlog:gc:mcsm.toml` : seuls `stdout`/`stderr` sont permis) sont refusés, les noms de propriétés étant comparés sans tenir compte de la casse ; seuls les réglages de mémoire, de GC et les propriétés ordinaires passent. De même, `java_path` doit être une JVM détectée. L'interface de l'hôte n'est pas limitée.
- **Fichiers de lancement** : les fichiers que MCSM exécute pour démarrer un serveur (son jar, son fichier d'arguments Java, le jar, les assets et le cache AOT de Hytale) ne peuvent être ni écrits, ni modifiés, ni supprimés par les outils de fichiers, quel que soit le rôle : les réécrire contournerait le filtrage des arguments JVM. En mode protégé, le code source Java, les scripts Kotlin/Groovy/Ruby/PowerShell… et les fichiers d'arguments Java (`*args*.txt`, `jvm.options`) sont aussi en lecture seule.
- **Console d'un serveur** : une ligne de plus de 32 Kio est tronquée et au plus 10 000 joueurs connectés sont suivis, pour qu'un serveur (ou un mod) qui inonde sa sortie ne puisse pas épuiser la mémoire de MCSM.
- **Arrêt de MCSM** : sur SIGTERM, SIGINT ou SIGHUP (fermeture de session, `kill`, Ctrl+C, arrêt du service), MCSM arrête d'abord proprement les serveurs. S'il a été tué brutalement (`kill -9`, plantage), il refuse de démarrer un serveur dont le dossier est encore utilisé par un processus resté actif : deux serveurs n'écrivent jamais le même monde.
- **Révocation** : révoquer un code (bouton, ou `mcsm host revoke`) coupe immédiatement ce client, y compris sa session ouverte. Un client révoqué arrête de réessayer.
- **Codes multiples** : tous partagent le même sel public, mais chacun a son propre vérificateur. À la connexion, l'hôte compare en temps constant le vérificateur présenté à chacun d'eux.
- **Modpacks et téléchargements** : les fichiers listés dans `modrinth.index.json` ne peuvent aller que dans les dossiers de contenu (`mods/`, `plugins/`, `config/`, `resourcepacks/`…), sinon l'import est refusé ; les `overrides` d'un `.mrpack` ne peuvent écrire ni `mcsm.toml`, ni `eula.txt`, ni `libraries/`, ni les identifiants Hytale, et sont limités à 4 Gio et 100 000 fichiers (taille réelle contrôlée pendant l'extraction). Tout téléchargement est limité à 4 Gio.
- **Avant authentification**, l'hôte n'envoie que le sel (le nom annoncé est toujours « mcsm ») : son nom de machine et la version de MCSM ne sont donnés qu'au client authentifié, qui s'en sert pour nommer l'hôte à l'appairage. Une connexion doit s'authentifier en **10 s au total** (poignée de main TLS comprise) : un client qui envoie ses octets au compte-gouttes est coupé, et ce dépassement compte comme un échec (les échecs bloquent l'adresse dès l'acceptation, avant TLS). Au plus 16 connexions non authentifiées à la fois, dont 4 par adresse : les sessions déjà ouvertes gardent toujours au moins 48 places.
- Un client distant ne peut pas importer un dossier quelconque de l'hôte, et ses fichiers restent confinés aux dossiers des serveurs. La suppression d'un serveur reste interdite à Claude.
- ⚠️ Un code **Admin** fait de son détenteur un administrateur des serveurs : un mod est du code Java exécuté par le serveur, donc ajouter ou installer un mod revient à exécuter du code sur l'hôte. Réserve ce rôle à des machines de confiance et donne des codes **Lecture** ou **Opérateur** aux autres.
- Le socket local n'est jamais placé dans `/tmp` (à défaut de `$XDG_RUNTIME_DIR`, il va dans `~/.cache/mcsm/`), et les dossiers de configuration, de données et de cache sont en 0700.

### Claude et les contenus de tiers
Les logs (chat des joueurs), les fichiers de mods et les descriptions Modrinth sont écrits par d'autres. MCSM les signale à Claude comme données non fiables et lui demande de ne jamais suivre une consigne qui s'y trouve ; un lien d'autorisation Hytale n'est retenu que s'il vient de `hytale.com` juste après une demande de connexion (un joueur ne peut pas en coller un faux dans le chat). Dans l'onglet Claude, `claude` tourne dans un dossier vide et privé (pas de `CLAUDE.md` ni de `.claude/settings.json` venant de tiers), avec uniquement le serveur MCP de MCSM (`--strict-mcp-config`) et sans `Bash`, `Write`, `Edit`, `WebFetch`, `WebSearch`, `Task`, ni les outils de lecture du PC (`Read`, `Glob`, `Grep`, `LS`) : les fichiers des serveurs restent lisibles par les outils MCSM, confinés à leur dossier, même si tes réglages personnels de Claude Code les autorisent. Le nom du serveur sélectionné est nettoyé avant d'entrer dans ses consignes. Ces protections réduisent le risque d'injection de consignes sans le supprimer : laisse la case « Fichiers » décochée si tu n'en as pas besoin.

## Copier un serveur sur un autre PC

1. Sur le PC source, ouvre **Paramètres → Ce PC comme hôte**. Active l’accès à distance, puis coche **Autoriser la modification des fichiers à distance** et **Autoriser les transferts de serveurs**. Arrête le serveur. Laisse MCSM ouvert. Les deux PC doivent utiliser MCSM 1.4 ou une version plus récente.
2. Sur le PC de destination, connecte-toi au PC source avec un code **Admin** appairé. Sélectionne le serveur distant et clique sur **Copier sur ce PC**.
3. Vérifie la source, confirme que tu lui fais confiance et choisis le nom local. La copie inclut les JAR exécutables, les mods, les plugins, les mondes et les réglages. Certains plugins enregistrent des secrets dans leur configuration. Ne copie qu’entre PC de confiance.
4. Clique sur **Afficher la copie** après l’import. Vérifie Java, l’adresse d’écoute, le port et les réglages des plugins avant de démarrer la copie. Si Minecraft utilise une adresse `server-ip` fixe, adapte-la au besoin. Pour Hytale, autorise à nouveau le serveur si nécessaire.

Pendant la réception, MCSM affiche le pourcentage, le débit et le temps restant. Clique sur **Interrompre** pour arrêter la réception sans perdre les octets déjà reçus. Si tu interromps la préparation avant le premier morceau, laisse l’hôte finir de préparer son instantané avant de recommencer.

**Après une coupure**, reconnecte-toi au même hôte, sélectionne le même serveur puis clique sur **Copier sur ce PC → Reprendre**. La source conserve un instantané privé qui reste identique même si le monde évolue. La destination garde les octets reçus dans son cache, demande le reste par morceaux de 2 Mio sur la connexion TLS appairée puis vérifie l’archive complète avec SHA-256. Si le cache a été vidé ou qu’une autre copie a remplacé l’instantané, arrête le serveur source et choisis **Recommencer depuis zéro**. Cette option permet aussi de récupérer les changements récents.

**Déplacer** : dans la fenêtre, choisis ce que devient l’original une fois la copie vérifiée et importée — le garder (par défaut), le retirer de MCSM en gardant ses fichiers sur le disque, ou le supprimer avec ses fichiers (irréversible ; les changements faits sur la source après le début de la copie seraient perdus). La source refuse si le serveur d’origine tourne.

**En ligne de commande**, sur le PC de destination avec MCSM fermé : `mcsm remote transfer <hôte> <serveur> [--name "Nom"] [--restart] [--move [--delete-files]]`. La commande reprend une copie interrompue, comme **Reprendre**.

Sans « Déplacer », l’original reste sur le PC source. L’import crée un nouveau serveur à l’arrêt et choisit un nom et un port libres si nécessaire. Les tâches planifiées et le redémarrage automatique sont désactivés. Le transfert exclut les identifiants d’appairage MCSM, les fichiers d’autorisation Hytale, les sauvegardes et les journaux du serveur. Remplace les liens symboliques par de vrais fichiers ou dossiers avant la copie. MCSM refuse un monde lié pour éviter une copie incomplète. Décoche **Autoriser les transferts de serveurs** après l’opération. Prévois de la place pour l’archive sur les deux PC et pour le serveur extrait à destination. La source peut conserver un instantané par serveur jusqu’à la fin du transfert ou son remplacement. Vider le cache MCSM peut empêcher la reprise.

## Application Android

`crates/mcsm-android` est un client mobile de l'accès distant. Le téléphone ne fait tourner aucun serveur : il se connecte à ton PC hôte exactement comme un autre PC client (même protocole, même TLS épinglé, même jeton Argon2id, même rôle appliqué par l'hôte).

**Fonctions** : appairage (adresse → empreinte à comparer → code), plusieurs hôtes, liste des serveurs (état, joueurs), console en direct avec envoi de commandes et commandes rapides, démarrer / arrêter / redémarrer / tuer, ressources et diagnostic du lag (choix des cœurs pour les codes Admin), EULA, mémoire et redémarrage automatique, `server.properties` (seules les clés modifiées sont envoyées), mods et plugins (activer, retirer, installer depuis Modrinth), fichiers des serveurs, sauvegardes, tâches en cours, et pour Hytale : authentification du serveur, port et mode de lancement, mise à jour (codes Admin). Les boutons non permis par le rôle du code sont grisés, et un code révoqué propose d'oublier l'hôte. L'interface reste hors de la barre d'état et de la barre de navigation : la zone visible est lue auprès d'Android à chaque image (rotation, clavier), avec des marges par défaut (40 pt en haut, 48 pt en bas) si le téléphone affiche l'application bord à bord.

### Créer un serveur depuis Android

Ouvre un PC appairé avec un code **Admin** et touche **Créer un serveur**, même si la liste des serveurs est vide. Choisis Minecraft (Vanilla, Paper, Fabric, Forge ou NeoForge), Hytale ou un modpack Modrinth. Sélectionne la version ou le canal, puis vérifie le nom, la mémoire et les réglages Java. Pour Minecraft et Hytale, tu peux préciser le port ou laisser l’hôte le choisir.

**Fichier .mrpack** : choisis ce type dans l'assistant, puis :
- colle le **lien de téléchargement** (`https://`) : le téléphone télécharge le fichier lui-même, puis l'envoie au PC ;
- ou, depuis Fichiers ou les téléchargements du navigateur, **ouvre le `.mrpack` avec MCSM** (ou Partager → MCSM). Une carte « Modpack reçu » apparaît sur la liste des serveurs du PC ouvert. Android ne transmet le fichier qu'au lancement : si MCSM était déjà ouvert, ferme-le d'abord depuis les applications récentes.

Le téléphone vérifie que c'est un modpack Modrinth lisible (100 Mio au plus) ; le PC refait toutes les vérifications à l'import.

Pour **supprimer** un serveur arrêté, ouvre son onglet **Configuration** avec un code Admin, touche **Supprimer…** et retape son nom exact. La case **Supprimer aussi ses fichiers (mondes compris)** est décochée par défaut : sans elle, le serveur est seulement retiré de MCSM, comme sur le PC.

Lis l’EULA Minecraft avant de l’accepter pour Minecraft ou un modpack. Le PC réalise l’installation. Pour Hytale, la barre des tâches peut te demander d’autoriser le téléchargeur. Après le premier démarrage, authentifie le serveur depuis sa console. Tu peux revenir à la liste ou changer d’hôte pendant l’installation. Garde l’application ouverte pour retrouver ton formulaire en cas d’échec.

### Construire l'APK

```bash
sudo pacman -S rustup jdk21-openjdk unzip    # si besoin (Arch ; ailleurs, les paquets de ta distribution)
crates/mcsm-android/build-apk.sh             # → target/release/apk/mcsm.apk
crates/mcsm-android/build-apk.sh --install   # … et l'installe via adb (débogage USB activé)
```

Au premier lancement, le script télécharge le SDK et le NDK Android r26d dans `~/.local/share/mcsm/android-sdk` (environ 3 Go), ajoute la cible Rust `aarch64-linux-android`, installe `cargo-apk` et crée une clé de signature dans `~/.config/mcsm/android/`. **Garde cette clé** : sans elle, une nouvelle version de l'APK ne s'installera pas par-dessus l'ancienne.

Sans le script, une fois le SDK et le NDK présents : `cd crates/mcsm-android && cargo apk build --release --lib`.

Le workflow `.github/workflows/android.yml` construit aussi l'APK sur GitHub à chaque envoi qui touche `crates/` (le cœur est partagé avec le PC) : clippy, puis l'APK, à télécharger dans **Actions → Android → artefact `mcsm-apk`**. Ajoute dans les secrets du dépôt `MCSM_KEYSTORE_B64` (`base64 -w0 ~/.config/mcsm/android/release.jks`) et `MCSM_KEYSTORE_PASSWORD` (contenu de `release.pass`) pour qu'il signe avec ta clé ; sinon il utilise une clé jetable, et cet APK ne s'installera pas par-dessus celui construit sur ton PC.

### Utiliser l'application

1. Sur le PC hôte : **Paramètres → Ce PC comme hôte**, active l'accès à distance et génère un code pour le téléphone (Opérateur suffit pour démarrer, arrêter et envoyer des commandes).
2. Sur le téléphone : **Appairer un hôte**, saisis l'adresse du PC (IP locale ; hors de chez toi, adresse Tailscale ou adresse publique de ta box si le port 47820 y est ouvert), compare l'empreinte affichée avec celle de l'hôte, puis saisis le code.
3. Le jeton est rangé dans le stockage privé de l'application : le code n'est jamais enregistré.

### Aperçu sur PC

```bash
cargo run -p mcsm-android --example desktop    # fenêtre au format téléphone
```

Avec `MCSM_PREVIEW_BARS=1`, l'aperçu simule les barres système du téléphone. L'aperçu range ses hôtes appairés dans `~/.local/share/mcsm/mobile-preview/`, séparément de ceux du MCSM de bureau.

## Ligne de commande

```bash
mcsm                 # interface graphique
mcsm list
mcsm start <serveur> | stop | restart
mcsm cmd <serveur> say Bonjour
mcsm logs <serveur> -f
mcsm backup list <serveur>   # create | restore | delete | pin | policy (voir Sauvegardes)
mcsm schedule list <serveur> # add | remove | run (voir Tâches planifiées)
mcsm remote transfer <hôte> <serveur> [--move]  # copie depuis un hôte appairé (voir Copier un serveur)
mcsm call '{"op":"list_versions","flavor":"neoforge","mc_version":"1.21.1"}'
mcsm headless        # hôte sans interface (cf. systemctl --user enable --now mcsm-headless)
```

## Emplacements

| Quoi | Où |
|---|---|
| Serveurs | `~/.local/share/mcsm/servers/<id>/` (chaque dossier contient un `mcsm.toml`) |
| Sauvegardes | `~/.local/share/mcsm/backups/<id>/` |
| Configuration | `~/.config/mcsm/config.toml` |
| Socket | `$XDG_RUNTIME_DIR/mcsm.sock` |
| Hôtes distants appairés | `~/.config/mcsm/remotes.toml` (droits 600) |
| Certificat TLS de l'hôte | `~/.config/mcsm/remote/` (droits 600) |
| Journal des connexions distantes (hôte) | `~/.local/share/mcsm/remote-access.log` (droits 600) |
| JDK installés par MCSM | `~/.local/share/mcsm/java/<version>/` |
| Langue de l'interface | `language = "fr"` ou `"en"` dans `~/.config/mcsm/config.toml` |
| Appli Android (sur le téléphone) | son stockage privé : hôtes appairés, langue |

La variable `MCSM_HOME=/chemin` place tout sous un même dossier, ce qui est pratique pour les tests.

Un `config.toml` illisible (TOML invalide, mauvais types de valeurs) n'empêche pas MCSM de démarrer : il est mis de côté sous le nom `config.toml.broken-<date>` et MCSM repart des valeurs par défaut (accès distant désactivé). Un serveur dont le `mcsm.toml` contient des valeurs de mémoire hors limites reste listé, avec des valeurs ramenées dans les bornes (64 Mio à 1 Tio).

## Développement

```bash
cargo clippy --workspace --all-targets      # profil Clippy du workspace (doit rester à zéro avertissement)
cargo test --workspace
cargo run -p mcsm                            # application PC
cargo run -p mcsm-android --example desktop  # aperçu de l'appli Android sur PC
```

- Chaque texte affiché est écrit dans les deux langues, là où il est utilisé : `tr!("Démarrer", "Start")` pour un texte fixe, `trf!("{n} joueurs", "{n} players")` pour un texte formaté (`mcsm_core::i18n`). Un nouveau texte sans sa traduction ne compile pas.
- Une nouvelle `Request` du protocole doit être classée dans les `match` exhaustifs de `control.rs`, `remote/host.rs` et `remote/redact.rs` (le compilateur les signale), et dans `CONFIG_TOOLS`/`CONSOLE_TOOLS` de `mcp.rs` si elle change la configuration ou touche un processus.
- **Dependabot** vérifie les crates Rust et les actions GitHub chaque lundi, avec un délai de quatre jours après publication pour les mises à jour de version. Les mises à jour de sécurité de Dependabot en sont exemptées. La CI vérifie le formatage, Clippy, les tests, la compilation avec la version minimale de Rust et l’audit RustSec sur chaque pull request. Si tous ces contrôles passent, la fusion automatique exige que chaque mise à jour soit corrective ou mineure à partir de la version 1.0. Les versions majeures et les changements comme `0.3 → 0.4` nécessitent une relecture. Quand une mise à jour casse un contrôle, Claude (l’action GitHub officielle de Claude Code) lit les journaux de la CI et les sources des nouvelles versions, puis pousse une correction signée dans la pull request. Il n’exécute jamais le code de la pull request. La correction n’est fusionnée automatiquement que si la CI repasse, si des garde-fous déterministes l’acceptent (commits signés de Dependabot puis de Claude uniquement, modifications limitées au code Rust, mises à jour sûres venant de crates.io) et si une seconde instance de Claude, sans droit d’écriture et qui ne voit que le diff, la valide lors d’une relecture de sécurité. Sinon, elle attend une relecture. L’audit s’exécute aussi à chaque push sur `master` et chaque lundi.
- Version : changer ensemble `version` dans `Cargo.toml` (`[workspace.package]`) et `pkgver` dans `packaging/PKGBUILD`.
- Release : `git tag v<version> && git push origin v<version>` lance le workflow **Release** : clippy et tests, `.deb` (réellement installé sur Debian 12/13 et Ubuntu 22.04/24.04), paquet Arch (construit et installé dans un conteneur Arch), archive portable, construction du flake Nix ; il crée ensuite un **brouillon** de release avec ces fichiers. Ajoute l'APK signé avec ta clé (artefact `mcsm-apk` du workflow **Android** du tag une fois les secrets de signature ajoutés, ou `crates/mcsm-android/build-apk.sh`), renommé `mcsm-<version>.apk` (`gh release upload v<version> mcsm-<version>.apk`), puis publie le brouillon. *Actions → Release → Run workflow* fait les mêmes vérifications sans rien publier.
- `makepkg` laisse `packaging/pkg/`, `packaging/src/` et le `.pkg.tar.zst` : ils sont ignorés par Git.

## Architecture

```
crates/
  mcsm-core/        bibliothèque
    manager.rs      gestionnaire, découpé par domaine dans manager/ : runtime (console, auth Hytale), process
                    (démarrage/arrêt), sampler (ressources), catalog (création/import), config,
                    content (mods), storage (fichiers, sauvegardes), hytale_ops, jobs
    install.rs      installeurs (install/) : mojang, paper (Fill v3), fabric, forge/neoforge
    hytale.rs       hytale-downloader, config.json, authentification
    java.rs, adoptium.rs  détection des JVM ; téléchargement du JDK Temurin chez Adoptium (SHA-256, sans root)
    remote.rs       accès distant : codes, rôles, identité TLS ; remote/ : host (écoute), client, redact
    control.rs      protocole JSON (socket Unix) — une requête = un outil MCP
    i18n.rs         langue de l'interface (français / anglais) : macros tr!/trf!, chaque texte écrit dans les deux langues côte à côte
    metrics.rs      ressources (metrics/) : threads (rôles, noms abrégés, mondes Hytale), procfs, jvm (hsperfdata,
                    jcmd), storage, diagnose
    topology.rs, files.rs, backup.rs, archive.rs (extraction sûre), schedule.rs (planning), fsutil.rs (écritures atomiques, chemins confinés), sync.rs,
    ansi.rs, modrinth, mrpack…
  mcsm-widgets/     composants egui partagés, joueurs, mises à jour des mods et tâches de fond
  mcsm/             binaire : GUI egui (thème ardoise et sarcelle, onglets serveur dans ui/servers/),
                    icône de notification (ksni), serveur MCP stdio, CLI, pilotage de `claude`
  mcsm-android/     client Android (egui + android-activity) de l'accès distant, construit avec cargo-apk ;
                    même mcsm-core que le PC, donc même protocole et mêmes rôles (Role::allows_op)
```

- Le code respecte le profil Clippy du workspace (`pedantic` + `nursery` en deny, `unwrap`/`expect`/`indexing_slicing`/`arithmetic_side_effects`/`as_conversions` interdits, pas de `mod.rs` : modules en `module.rs` + `module/`). Les erreurs sont une énumération `Error` écrite à la main dans le cœur (son `Display` suit la langue de l'interface) et passent par `anyhow` dans `main`.
- Les classements de requêtes qui servent à la sécurité (accès distant, masquage, verrous du MCP) sont des `match` exhaustifs, sans `_` : une nouvelle requête ne compile pas tant qu'elle n'y est pas classée.
- Pour mettre à jour une crate, lance `cargo update -p <crate>` depuis le dépôt. Avec Cargo 1.100 ou plus récent, `.cargo/config.toml` exclut les versions publiées depuis moins de quatre jours. Les anciennes versions de Cargo ignorent cette règle. Les builds avec `--locked` conservent les versions validées dans `Cargo.lock`, y compris un correctif de sécurité récent.
- La CLI utilise l'API *builder* de clap : les dérivations clap génèrent un `allow(clippy::restriction)` incompatible avec `forbid(undocumented_unsafe_blocks)`.
- Robustesse : les fichiers de configuration sont écrits de façon atomique (`config.toml` en 0600), l'accès distant limite la taille des lignes (4 Kio avant authentification, puis 1 Mio pour Lecture et Opérateur, 160 Mio pour Admin) et le nombre de connexions simultanées (64), et l'interface interroge un hôte distant dans un thread : un réseau lent ou un hôte éteint ne fige pas la fenêtre.
- Les états invalides sont non représentables : `Flavor` ne porte que les versions utiles à chaque chargeur, `Memory` garantit `min ≤ max`, `Remote<T>` modélise les chargements asynchrones de l'interface, et chaque `Request` du protocole correspond exactement à un outil MCP.

## Limites connues

- Avec l'icône de notification, la fenêtre est recréée à chaque réouverture : sur Wayland, le gestionnaire de fenêtres peut la placer ailleurs qu'avant.
- Quand `mcsm headless` tourne, la GUI ne peut pas héberger le socket local : utilise l'un ou l'autre sur un même PC. L'interface peut en revanche se connecter au headless d'un autre PC via l'accès à distance.
- À distance, l'onglet Claude ne peut pas lire ni modifier directement les fichiers de l'hôte. Il passe uniquement par les outils MCSM.
- Les mesures reposent sur `/proc` : Linux uniquement. La part du serveur affichée par cœur est une approximation (dernier cœur utilisé par chaque thread). Le TPS exact n'est pas lu : utilise `spark` pour un profilage fin. Les threads virtuels Java ne sont pas des threads système : ils s'exécutent sur les workers `ForkJoinPool-N-worker`, et leur charge est comptée dans « Pool parallèle », sans détail par tâche.
- Les modpacks Quilt ne sont pas supportés.
- La détection des joueurs Hytale dépend du format des journaux. MCSM repère l’URL du téléchargeur par heuristique (`user_code=`). Le téléchargeur officiel n'existe qu'en x86_64 et arm64.
- Les vieux Forge (< 1.17) se lancent via leur jar universel ; ils exigent Java 8 exactement (téléchargé automatiquement à la création, ou depuis l'onglet Configuration).
- L’onglet Claude reste sur PC. Sur Android, « Ouvrir avec MCSM » ne transmet un `.mrpack` que si MCSM n'était pas déjà ouvert (l'activité native d'Android ne reçoit pas les fichiers suivants). L'APK cible les téléphones ARM 64 bits (Android 8 et plus).

## Licence

© 2026 **BaRian29**. MCSM est distribué sous la [licence MIT](LICENSE) : tu peux l'utiliser, le modifier et le partager librement, y compris commercialement, à condition de conserver la mention de copyright et la licence avec toute copie.
