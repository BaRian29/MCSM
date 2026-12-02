# Security policy · Politique de sécurité

🇬🇧 English · 🇫🇷 [Français](#français)

## Reporting a vulnerability

Please **do not open a public issue** for a security problem.

Report it privately through GitHub: **Security → Report a vulnerability** on this repository (private vulnerability reporting). Describe the issue, the affected version, and how to reproduce it if you can. You will get an answer as soon as possible; the fix is published before the details are made public.

Examples of what matters most:

- bypassing the remote access authentication, roles (Viewer / Operator / Admin) or code revocation;
- reading or writing files outside a server folder through remote access, Claude or the MCP server;
- running code on the host from a Viewer or Operator code, from player chat or from a downloaded file (modpack, mod, Java);
- secrets (passwords, tokens, Hytale credentials) leaking through masking.

## Supported versions

Only the latest release receives security fixes.

## Recommendations for users

- Do not open the remote access port (47820) on your router: use a VPN (Tailscale, WireGuard).
- Give **Admin** codes only to machines you trust: a mod is code run by the server.
- Keep the “protected version” of the Claude Code integration unless you approve each action.

---

## Français

### Signaler une faille

Merci de **ne pas ouvrir de ticket public** pour un problème de sécurité.

Signale-le en privé via GitHub : **Security → Report a vulnerability** sur ce dépôt (signalement privé de failles). Décris le problème, la version concernée et, si possible, comment le reproduire. Tu recevras une réponse dès que possible ; le correctif est publié avant que les détails ne soient rendus publics.

Ce qui compte le plus, par exemple :

- contourner l'authentification de l'accès distant, les rôles (Lecture / Opérateur / Admin) ou la révocation d'un code ;
- lire ou écrire des fichiers hors du dossier d'un serveur via l'accès distant, Claude ou le serveur MCP ;
- exécuter du code sur l'hôte depuis un code Lecture ou Opérateur, depuis le chat des joueurs ou un fichier téléchargé (modpack, mod, Java) ;
- des secrets (mots de passe, jetons, identifiants Hytale) qui échappent au masquage.

### Versions prises en charge

Seule la dernière release reçoit les correctifs de sécurité.

### Recommandations aux utilisateurs

- N'ouvre pas le port de l'accès distant (47820) sur ta box : passe par un VPN (Tailscale, WireGuard).
- Ne donne de code **Admin** qu'à des machines de confiance : un mod est du code exécuté par le serveur.
- Garde la « version protégée » de l'intégration Claude Code, sauf si tu valides chaque action.
