# MCSM en ligne de commande

🇫🇷 **Français** · 🇬🇧 [English](cli.md) · [Retour au README](../README.fr.md)

La commande `mcsm` pilote les serveurs depuis un terminal, un script ou une connexion SSH, sur ce PC ou sur un hôte distant. L'aide intégrée donne le détail de chaque commande : `mcsm --help`, `mcsm backup --help`, `mcsm backup restore --help`…

## Sommaire

- [L'essentiel](#lessentiel)
- [Ce qui demande MCSM ouvert](#ce-qui-demande-mcsm-ouvert)
- [Serveur sans écran](#serveur-sans-écran)
- [Démarrer, arrêter, console](#démarrer-arrêter-console)
- [Sauvegardes](#sauvegardes)
- [Tâches planifiées](#tâches-planifiées)
- [Mondes](#mondes)
- [Dupliquer un serveur](#dupliquer-un-serveur)
- [Plantages](#plantages)
- [Journal des actions](#journal-des-actions)
- [Ouvrir ce PC à distance](#ouvrir-ce-pc-à-distance)
- [Piloter un hôte distant](#piloter-un-hôte-distant)
- [Claude Code](#claude-code)
- [Tout le reste : `mcsm call`](#tout-le-reste--mcsm-call)
- [Scripts](#scripts)
- [En cas de problème](#en-cas-de-problème)

## L'essentiel

```bash
mcsm                          # ouvre l'interface graphique (comme `mcsm gui`)
mcsm list                     # les serveurs : identifiant, état, type, version, joueurs, dossier
mcsm start survie
mcsm logs survie -f           # suivre la console, Ctrl+C pour quitter
mcsm cmd survie say Bonjour
mcsm backup create survie
mcsm stop survie
```

- `<serveur>` est l'identifiant (première colonne de `mcsm list`) ou le nom, entre guillemets s'il contient une espace : `mcsm start "Survie test"`.
- La langue est celle choisie dans MCSM, sinon celle du système.
- `mcsm --version` donne la version installée.

## Ce qui demande MCSM ouvert

C'est l'application ouverte (ou `mcsm headless`) qui fait tourner les serveurs. La ligne de commande lui transmet les demandes.

| Commandes | MCSM fermé |
|---|---|
| `start`, `stop`, `restart`, `cmd`, `logs`, `schedule run` | refusées |
| `remote transfer` | **demande** que MCSM soit fermé sur ce PC |
| toutes les autres | fonctionnent |

Les tâches planifiées ne s'exécutent que si l'application ou `mcsm headless` tourne.

## Serveur sans écran

`mcsm headless` héberge les serveurs, le planning et l'accès à distance sans fenêtre. Les paquets installent un service systemd pour l'utilisateur :

```bash
systemctl --user enable --now mcsm-headless   # démarrer maintenant et à chaque session
sudo loginctl enable-linger "$USER"           # démarrer avec le PC, sans ouvrir de session
systemctl --user status mcsm-headless
journalctl --user -u mcsm-headless -f         # messages de MCSM
systemctl --user restart mcsm-headless        # après un changement d'accès à distance
```

- À l'arrêt (Ctrl+C, `systemctl --user stop`), MCSM arrête d'abord les serveurs proprement.
- Lance l'application ou `mcsm headless` sur un PC, pas les deux.
- Démarrer `mcsm headless` ne démarre pas les serveurs : utilise `mcsm start` ou une tâche planifiée `--start`.

## Démarrer, arrêter, console

| Commande | Effet |
|---|---|
| `mcsm list` | liste les serveurs |
| `mcsm start <serveur>` | démarre, sans attendre la fin du chargement |
| `mcsm stop <serveur>` | demande un arrêt propre, sans attendre qu'il soit terminé |
| `mcsm restart <serveur>` | arrête, attend, puis redémarre |
| `mcsm cmd <serveur> <commande…>` | envoie une commande à la console et affiche sa réponse |
| `mcsm logs <serveur>` | affiche les 500 dernières lignes au plus de la console |
| `mcsm logs <serveur> -f` | la même chose, puis suit en continu |

- `mcsm cmd` n'a pas besoin de guillemets : `mcsm cmd survie whitelist add Steve`. Mets-en si la commande contient des caractères du shell (`!`, `*`, `$`, `;`…) : `mcsm cmd survie 'say Bravo !'`.
- Pour attendre que le serveur soit prêt, voir [Scripts](#scripts).

## Sauvegardes

```bash
mcsm backup create survie
mcsm backup list survie
mcsm backup restore survie survie-20261222-011740.zip           # tout le serveur
mcsm backup restore survie survie-20261222-011740.zip --world   # le monde seulement
mcsm backup pin survie survie-20261222-011740.zip               # jamais supprimée par la rotation
mcsm backup pin survie survie-20261222-011740.zip --off         # la désépingler
mcsm backup delete survie survie-20261222-011740.zip
mcsm backup policy survie --keep 10 --on-stop true
```

- `create` fonctionne serveur allumé ou éteint. `restore` demande un serveur arrêté.
- `restore` enregistre d'abord l'état actuel dans un fichier `…-pre-restore.zip`. Restaurer ce fichier annule l'opération.
- `policy` : `--keep` est le nombre de sauvegardes gardées (0 = toutes), `--on-stop` sauvegarde à chaque arrêt demandé (`true` ou `false`). Une option absente garde son réglage.
- **`delete` est immédiat, sans confirmation.** Une sauvegarde épinglée est refusée : retire d'abord l'épingle avec `pin … --off`.

## Tâches planifiées

```bash
mcsm schedule add survie --at 04:00 --restart
mcsm schedule add survie --at 20:30 --days sat,sun --backup
mcsm schedule add survie --every 6 --command "say Pensez à voter"
mcsm schedule list survie        # tâches, prochaines exécutions, 10 dernières exécutions
mcsm schedule run survie t2      # lancer maintenant, sans avertir les joueurs
mcsm schedule remove survie t2
```

| Option de `add` | Valeur |
|---|---|
| Quand (une seule) | `--at HH:MM`, ou `--every N` : toutes les N heures depuis minuit, de 1 à 24 |
| Jours, avec `--at` | `--days mon,tue,wed,thu,fri,sat,sun` ; absent = tous les jours |
| Quoi (une seule) | `--restart`, `--stop`, `--start`, `--backup` ou `--command "…"` |

Les heures sont celles du PC qui héberge le serveur. Il y a au plus 20 tâches par serveur.

## Mondes

Serveurs Minecraft Java seulement.

```bash
mcsm world list survie                                      # ● = monde actif
mcsm world new survie ile --seed 42 --type flat --no-structures
mcsm world use survie world
mcsm world import survie ~/.minecraft/saves/MonMonde --name solo
mcsm world import survie ~/Téléchargements/carte.zip
mcsm world export survie world ~/monde.zip
mcsm world delete survie ile
```

- `new`, `use` et `delete` demandent un serveur arrêté.
- `new` rend le nouveau monde actif. Il est généré au prochain démarrage et n'apparaît dans `list` qu'après. L'ancien monde est gardé.
- `--type` : `normal` (par défaut), `flat`, `amplified` ou `large-biomes`.
- `import` ajoute le monde sans l'activer : choisis-le ensuite avec `mcsm world use`.
- `export` écrit un zip au format solo.
- `delete` fait d'abord une sauvegarde complète et refuse le monde actif.

## Dupliquer un serveur

```bash
mcsm duplicate survie "Survie test"
mcsm duplicate survie "Survie test" --fresh-world   # sans le monde : un nouveau est généré
```

La copie arrive arrêtée, sur un port libre, planning coupé. L'original peut rester allumé.

## Plantages

```bash
mcsm crash survie            # cause probable et correctifs proposés
mcsm crash survie --report   # rapport de plantage brut
```

## Journal des actions

```bash
mcsm log                                  # 50 dernières actions, la plus récente en bas
mcsm log --server survie --since 7d       # minutes (30m), heures (12h) ou jours (7d)
mcsm log --origin remote --limit 200
```

`--origin` : `local` (l'application), `cli` (ligne de commande), `claude`, `schedule` (planning) ou `remote` (accès à distance).

## Ouvrir ce PC à distance

À faire sur le PC qui héberge les serveurs. Ces commandes règlent toujours ce PC : `--remote` n'a pas d'effet sur elles.

```bash
mcsm host code --label "Téléphone" --role operator   # crée un code et active l'accès
systemctl --user restart mcsm-headless               # ou relance l'application
mcsm host status                                     # adresse, empreinte TLS, dernières connexions
```

| Commande | Effet |
|---|---|
| `mcsm host code --label <nom> --role <rôle>` | crée un code, affiché une seule fois, et active l'accès |
| `mcsm host codes` | liste les codes, avec leur identifiant |
| `mcsm host role <id> <rôle>` | change le rôle d'un code |
| `mcsm host revoke <id>` ou `--all` | révoque un code, ou tous |
| `mcsm host enable [--bind 0.0.0.0:47820]` | active l'accès, avec l'adresse d'écoute en option |
| `mcsm host disable` | coupe l'accès |
| `mcsm host status` | affiche les réglages et les 10 dernières connexions |

- Rôles : `viewer` (consulter), `operator` (en plus : démarrer, arrêter, console, sauvegarder) et `admin` (tout). `--role` est obligatoire (jusqu'à la 1.6.0, un code créé sans `--role` était Admin). Le détail est dans le [README](../README.fr.md#rôles).
- Un code créé, changé ou révoqué compte tout de suite. En revanche, le port ne s'ouvre qu'au lancement de MCSM : après une première activation ou un changement de `--bind`, relance l'application ou `mcsm-headless`.
- `disable` refuse les connexions tout de suite ; le port se ferme au prochain lancement.
- Trois autorisations n'ont pas de commande : elles se règlent dans **Paramètres → Ce PC comme hôte**. Sans interface, arrête `mcsm-headless`, modifie `~/.config/mcsm/config.toml`, puis relance-le :

```toml
[remote]
allow_files = true            # modifier les fichiers, importer et exporter des mondes à distance
allow_migration = false       # laisser copier un serveur vers un autre PC
admin_from_internet = false   # accepter les codes Admin hors du réseau local et du VPN
```

## Piloter un hôte distant

```bash
mcsm remote pair 192.168.1.20 ABCD-EFGH-JKMN-PQRS --name salon
mcsm remote list
mcsm --remote salon list
mcsm --remote salon logs survie -f
mcsm --remote salon backup create survie
mcsm remote forget salon
```

- `pair` affiche l'empreinte TLS de l'hôte. Compare-la avec celle de `mcsm host status` sur l'hôte avant de répondre « oui ». Dans un script, donne-la avec `--fingerprint "XXXX XXXX …"`.
- Le port est 47820 si l'adresse n'en précise pas (`192.168.1.20:5000` pour un autre).
- `--remote <hôte>` se place avant ou après la commande. L'hôte vérifie le rôle du code à chaque demande.

| Rôle minimal | Commandes à distance |
|---|---|
| Lecture | `list`, `logs`, `backup list`, `schedule list`, `world list`, `crash` |
| Opérateur | `start`, `stop`, `restart`, `cmd`, `backup create`, `schedule run` |
| Admin | tout le reste, dont `log` et `crash --report` |

### Copier un serveur vers ce PC

```bash
mcsm remote transfer salon survie --name "Survie"
```

- Le serveur doit être arrêté sur l'hôte, et MCSM fermé sur ce PC. L'hôte doit autoriser les fichiers et les transferts, et le code être Admin.
- Après une coupure, la même commande reprend la copie. `--restart` recommence depuis zéro.
- `--move` retire ensuite l'original de MCSM sur l'hôte, en gardant ses fichiers. **`--move --delete-files` supprime aussi ses fichiers, sans retour possible.**

## Claude Code

```bash
mcsm register-claude --safe            # recommandé
mcsm register-claude                   # accès complet
mcsm --remote salon register-claude    # pour un hôte distant (ajoute « mcsm-salon »)
```

Cette commande ajoute MCSM aux serveurs MCP de Claude Code (`claude` doit être installé). Claude Code lance ensuite `mcsm mcp` lui-même. Options de `mcsm mcp`, si tu l'ajoutes à la main :

| Option | Effet | Dans `--safe` |
|---|---|---|
| `--redact` | masque les mots de passe et jetons | oui |
| `--lock-config` | refuse les changements de configuration, de mods et de code | oui |
| `--lock-console` | refuse les commandes console et les arrêts | oui |
| `--lock-files` | refuse d'écrire et de supprimer des fichiers | non |

## Tout le reste : `mcsm call`

`mcsm call` envoie une demande JSON et affiche la réponse en JSON. Elle donne accès à ce qui n'a pas de commande à part.

```bash
# Créer un serveur (accept_eula : tu acceptes https://aka.ms/MinecraftEULA)
mcsm call '{"op":"list_versions","flavor":"paper"}'
mcsm call '{"op":"create_server","name":"Survie","mc_version":"1.21.1","flavor":{"type":"paper"},"memory_mb":4096,"accept_eula":true,"install_java":true}'

# Importer un dossier de serveur existant
mcsm call '{"op":"import_existing","path":"/home/moi/serveur","name":"Survie"}'

# Régler
mcsm call '{"op":"get_properties","server":"survie"}'
mcsm call '{"op":"set_properties","server":"survie","properties":{"motd":"Bienvenue","max-players":"10"}}'
mcsm call '{"op":"update_settings","server":"survie","max_memory_mb":4096,"auto_restart":true}'

# Mods et plugins (Modrinth)
mcsm call '{"op":"search_content","server":"survie","query":"lithium"}'
mcsm call '{"op":"install_content","server":"survie","project":"lithium"}'

# Joueurs, ressources, arrêt forcé
mcsm call '{"op":"player_action","server":"survie","action":"whitelist_add","name":"Steve"}'
mcsm call '{"op":"get_metrics","server":"survie"}'
mcsm call '{"op":"kill_server","server":"survie"}'
```

- `flavor.type` : `vanilla`, `paper`, `fabric`, `forge`, `neoforge`, `hytale` ou `horizon`. Pour ces deux derniers, `mc_version` est obligatoire mais ignoré : mets `""`.
- `action` : `kick`, `ban`, `unban`, `op`, `deop`, `whitelist_add`, `whitelist_remove`, `whitelist_on` ou `whitelist_off`.
- Une opération inconnue affiche la liste de toutes les opérations : `mcsm call '{"op":"?"}'`. Leurs champs sont décrits dans [`control.rs`](../crates/mcsm-core/src/control.rs) (`enum Request`). Ils peuvent changer d'une version à l'autre.
- **Aucune confirmation n'est demandée.** `{"op":"delete_server","server":"…","delete_files":true}` efface le serveur et ses fichiers.

## Scripts

| Code de sortie | Sens |
|---|---|
| 0 | demande acceptée |
| 1 | échec, avec le message sur la sortie d'erreur |
| 2 | commande mal écrite |

Démarrer et attendre que le serveur soit prêt (`jq` doit être installé) :

```bash
mcsm start survie
etat=$(mcsm call '{"op":"wait_until_ready","server":"survie","timeout_secs":300}' | jq -r .state)
[ "$etat" = running ] || echo "Pas prêt : $etat"
```

`wait_until_ready` attend 180 secondes par défaut et 900 au plus. Il sort avec le code 0 même si le serveur a planté : c'est l'état qui compte (`stopped`, `starting`, `running`, `stopping` ou `crashed`).

Arrêter, attendre, puis restaurer :

```bash
mcsm stop survie
while mcsm call '{"op":"server_info","server":"survie"}' | jq -e '.state.state == "stopping"' >/dev/null; do sleep 1; done
mcsm backup restore survie survie-20261222-011740.zip
```

Pour lire des données dans un script, préfère `mcsm call` : la mise en forme de `mcsm list` est faite pour l'écran.

`MCSM_HOME=/chemin/absolu mcsm …` utilise une installation à part, avec ses propres serveurs et réglages. C'est pratique pour essayer sans risque.

## En cas de problème

| Message ou symptôme | Que faire |
|---|---|
| « cette action nécessite l'application MCSM ouverte » | ouvre MCSM ou lance `mcsm headless` |
| « une autre instance de MCSM écoute déjà » | MCSM tourne déjà : utilise-le, ou quitte-le d'abord |
| « arrête « … » avant de restaurer… » alors qu'il est arrêté | un programme est ouvert dans le dossier du serveur, souvent un terminal : fais `cd` ailleurs |
| « serveur introuvable » | vérifie l'identifiant avec `mcsm list` |
| l'hôte distant ne répond pas | sur l'hôte : MCSM est-il ouvert, relancé depuis l'activation (`mcsm host status`), et le port 47820 (TCP) ouvert dans le pare-feu ? |
| « terminal non interactif » à l'appairage | ajoute `--fingerprint "…"` |
