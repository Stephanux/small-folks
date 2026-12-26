# Mesure de charge de small-folks — phases 1 (diagnostic) et 2 (mesures complémentaires)

Date : 24/12/2026 · Machine : Intel i7-13850HX (8 cœurs P + 12 cœurs E, 28 threads), 62 Gio RAM,
MariaDB 10.6.23 · Générateur : Goose 0.18 (`loadtest/`), sur la même machine.

## Conditions

- **Serveur** : `./target/release/small-folks` compilé avec `cargo build --release --workspace`,
  `127.0.0.1:8080`, sortie vers `/dev/null` sauf variantes « terminal ».
  État du code mesuré : copie de travail, où le `println!` « DEBUG temporaire » de
  `src/dispatcher.rs` (l. 605-608) est **commenté** (voir hypothèse 1).
- **Base** : `R504TP_loadtest`, copie fraîche du dump `sql/R504TD_11_11_2026.sql`
  (3 utilisateurs, 192 pays). Le serveur y est pointé par la variable d'environnement
  `DATABASE_URL`, que dotenvy n'écrase pas. La base `R504TP` n'a pas été utilisée ; elle
  contient 8 utilisateurs, donc `/users` y renverrait une page plus grosse.
- **Routage réel des routes du scénario** (lu dans `config_actions.json`) :

  | Route | Plugin | Mode |
  |---|---|---|
  | `POST /login` | `auth` | process (socket Unix) |
  | `GET /users` | `sql` | **native** (surcharge `"mode": "native"` de la route) |
  | `GET /countries`, `GET /api/countries` | `sql` | process (socket Unix) |
  | `GET /health` | `health` | native |

- **Goose** : `-u 100 -r 10 -t 60s --no-telnet --no-websocket`, métriques remises à zéro une
  fois les 100 utilisateurs lancés. Les chiffres portent donc sur les 60 s de palier.
  Rapports `--report-file` HTML et JSON.
- **Protocole** : pour chaque configuration, le serveur est démarré, un essai de chauffe de
  20 s est écarté, puis 3 essais de 60 s sont mesurés. Le serveur et ses plugins sont arrêtés
  entre deux séries. Tableaux : **médiane (min–max) des 3 essais**.
- **Relevés** : chaque seconde, CPU de `small-folks`, `plugin_auth`, `plugin_sql`, `mariadbd`
  et `loadtest`, en % d'un cœur (100 % = 1 cœur logique plein). Moyenne sur la phase de palier
  uniquement. RSS relevée au début et à la fin de chaque essai.
- **Aucun échec** (0 %) dans aucun des essais, chauffes comprises.

## Synthèse small-folks : scénario « Utilisateur connecté »

| Configuration | req/s au palier | Médiane (ms) | p95 (ms) | p99 (ms) | Max (ms) | Échecs | CPU small-folks | CPU plugin_sql | CPU mariadbd | CPU loadtest | RSS small-folks début → fin (Mo) |
|---|---|---|---|---|---|---|---|---|---|---|---|
| **Référence** (`/dev/null`, pool 5) | **4 455** (4 447–4 463) | 34 (34–34) | 39 (39–40) | 41 (41–41) | 231 (225–242) | 0 % | 837 % (835–839) | 325 % | 220 % | 184 % | 45,9 → 46,2 |
| a. Sortie dans un pseudo-terminal | 4 347 (4 307–4 360) | 35 (35–35) | 40 (40–41) | 42 (42–42) | 247 (242–259) | 0 % | 834 % | 326 % | 218 % | 180 % | 47,4 → 48,1 |
| a'. Terminal lent simulé (256 Ko/s), essais de 30 s | 1 096 (1 096–1 097) | 79 (79–79) | 190 (190–190) | 240 (240–240) | 410 (410–523) | 0 % | 206 % | 83 % | 64 % | 53 % | 64,4 → 66,1 |
| b. `PLUGIN_DB_MAX_CONNECTIONS=20` dans `.env` | 4 387 (4 375–4 390) | 35 (35–35) | 40 (40–40) | 42 (42–42) | 251 (235–253) | 0 % | 819 % | 326 % | 216 % | 179 % | 49,6 → 49,9 |
| b'. Idem, variable transmise aux plugins process ¹ | 4 792 (4 783–4 823) | 31 (31–31) | 37 (37–37) | 38 (38–39) | 250 (243–260) | 0 % | 921 % | 373 % | 248 % | 199 % | 47,4 → 48,7 |
| b''. `max_conns` IPC 8 → 32, pool 5 ¹ | 4 486 (4 478–4 491) | 34 (34–34) | 39 (39–39) | 41 (41–41) | 251 (236–253) | 0 % | 844 % | 331 % | 222 % | 187 % | 48,7 → 50,0 |

¹ Variante ajoutée : une copie de `config_actions.json` dans `loadtest/` (`config_pool20p.json`,
`config_ipc32.json`) est chargée via `CONFIG_ACTIONS`. Le fichier d'origine n'est pas modifié.

RSS des plugins : `plugin_auth` ≈ 8 Mo et `plugin_sql` ≈ 13–15 Mo, stables pendant chaque essai.

Détail par route (référence) :

| Route | req/s | Médiane (ms) | p99 (ms) |
|---|---|---|---|
| `GET /api/countries` (process) | 1 782 | 35 | 38 |
| `GET /countries` (process) | 891 | 39 | 42 |
| `GET /users` (native) | 1 336 | 1 | 2 |
| `GET /health` (native) | 445 | 0 | 1 |

Les deux routes en mode process concentrent presque toute la latence. Les routes natives
répondent en 1 ms ou moins.

## Synthèse login

| Configuration | Connexions/s | Médiane (ms) | p95 (ms) | p99 (ms) | Max (ms) | Échecs | CPU small-folks | CPU plugin_auth | RSS small-folks début → fin (Mo) |
|---|---|---|---|---|---|---|---|---|---|
| Scénario principal, montée en charge (1 login par utilisateur) | 9,9 (fixé par `-r 10`) | 2 | — | 3 (max) | 3 | 0 % | — | — | — |
| c. **Login seul**, 100 utilisateurs (TTL session par défaut 3 600 s) | **532** (441–868) | 180 (100–220) | 340 (220–410) | 420 (290–500) | 695 (479–805) | 0 % | 145 % | 25 % | 68 → 128 sur la série |
| c'. Login seul, `SESSION_TTL_SECONDS=5` ¹ | **3 844** (3 843–3 849) | 24 (24–24) | 43 (43–43) | 53 (53–53) | 254 (253–265) | 0 % | 397 % | 151 % | 45 → 47 |

¹ Variante ajoutée pour tester une cause (voir hypothèse 3) : variable d'environnement seulement.

Une « connexion » = `POST /login`, réponse 303, puis `GET /index`. reqwest suit la redirection
automatiquement et Goose compte le tout comme une seule requête.

Série c dans l'ordre des essais, sur le même serveur (les sessions s'accumulent) :

| Essai | Sessions en mémoire (estimation) | Connexions/s | Médiane (ms) | CPU machine |
|---|---|---|---|---|
| chauffe (20 s) | 0 → ~37 000 | 1 818 | 51 | — |
| 1 | ~37 000 → ~89 000 | 868 | 100 | — |
| 2 | ~89 000 → ~121 000 | 532 | 180 | — |
| 3 | ~121 000 → ~148 000 | 441 | 220 | ≈ 10 % |

## Mesure précédente : confirmée ou infirmée ?

- **674 req/s, médiane 120 ms, p99 390 ms : infirmé dans les conditions actuelles.**
  La référence donne 4 455 req/s (×6,6), une médiane de 34 ms et un p99 de 41 ms, sur une
  durée plus longue (60 s au lieu de 30 s). Le 0 échec est confirmé.
  Avec le code de `HEAD` (`println!` DEBUG actif), on mesure 4 348 req/s vers `/dev/null` et
  2 227 req/s dans un pseudo-terminal vite consommé : les 674 req/s **ne sont pas retrouvés**
  (voir phase 2, question 1). *Hypothèse* restante : un terminal réel qui affiche moins de
  ~3,6 Mo/s, combiné au `println!` de `HEAD`.
- **Login plafonné à 5,3/s : infirmé.** Le serveur tient 532 à 1 818 connexions/s avec la
  table de sessions par défaut, et 3 844/s quand elle reste courte. Dans le scénario
  principal, chaque utilisateur ne se connecte qu'une fois, pendant la montée en charge.
  Le débit de login y vaut donc le taux de lancement des utilisateurs (`-r`) et ne mesure
  pas le serveur. *Hypothèse* : le 5,3/s précédent venait de là ; 100 connexions réparties
  sur ~19 s donnent ce chiffre.
- **Latence du login de 5 ms à 258 ms** : non reproduite dans le scénario principal (2 ms,
  max 3 ms). Une latence de cet ordre apparaît en revanche dès que la table de sessions grossit
  (série c : 100 → 220 ms). *Hypothèse* : le serveur de la mesure précédente avait déjà
  enregistré beaucoup de connexions.
- 1 600 req/s à 50 utilisateurs sur 2 cœurs : non comparable (autre machine, autre charge),
  non retesté.

## Hypothèses de la phase 1

### 1. L'écriture des logs sur le terminal ralentit le serveur : **confirmée sous condition**

- `tide::log::LogMiddleware` est bien actif ([src/main.rs:354-355](../src/main.rs#L354-L355)).
  Il écrit 2 lignes JSON par requête, soit ~9 000 lignes/s (~1,3 Mo/s) à 4 450 req/s.
- Le `println!` « DEBUG temporaire » ([src/dispatcher.rs:605-608](../src/dispatcher.rs#L605-L608)) :
  **actif dans le commit `HEAD`, commenté dans la copie de travail** (modification non commitée,
  antérieure à ces mesures). Les mesures de la phase 1 portent sur la version commentée.
  La version active a été mesurée en phase 2 (question 1).
- **Pseudo-terminal consommé vite** (a) : −2,4 % (4 347 contre 4 455 req/s, min-max sans
  chevauchement). Effet faible.
- **Sortie consommée à 256 Ko/s** (a', terminal lent simulé) : **−75 %** (1 096 req/s).
  Le chiffre colle à la prévision 256 Ko/s ÷ ~240 octets par requête ≈ 1 070 req/s. Quand la
  sortie n'avance pas assez vite, l'écriture sur stdout bloque et freine tout le serveur.
- Non tranché : la vitesse réelle d'affichage du terminal de Steph (terminal VS Code,
  GNOME Terminal…). L'effet est négligeable s'il dépasse ~1,3 Mo/s, majeur s'il est plus lent.

### 2. Le pool de connexions des plugins (5 par défaut) limite le débit : **infirmée comme facteur principal**

- **Variante demandée** (`.env` à 20) : aucun gain (4 387 contre 4 455 req/s, −1,5 %, de
  l'ordre de la dérive entre séries). Explication tirée du code : les plugins process sont
  lancés avec `env_clear()` et ne reçoivent que la liste blanche `env` de
  `config_actions.json` (`DATABASE_URL`, etc.). `plugin_sql` process garde donc 5 connexions,
  comme l'indique son journal de démarrage (« pool MySQL prêt (5 connexions max) »).
  Seul `/users` (native) voit la valeur, et il répond déjà en 1 ms.
- **Variante b'** (variable vraiment transmise, 22 connexions MySQL ouvertes observées) :
  **+7,6 %** (4 792 req/s), médiane 34 → 31 ms. Le pool limite un peu, sans expliquer les
  ~35 ms des routes process.
- **Variante b''** (sémaphore IPC `max_conns` 8 → 32, pool 5) : +0,7 %, négligeable.
- Non tranché (*hypothèse*) : ce qui fixe les ~35 ms des routes process. Pistes non testées :
  une connexion socket Unix ouverte par requête, la (dé)sérialisation JSON du contexte et du
  résultat, et une machine proche de la saturation (≈ 16 threads logiques occupés sur 28,
  générateur compris, et seulement 8 cœurs P).

### 3. Le login est lent pour une raison propre à `plugin_auth` : **infirmée**

- Le plafond de 5,3 connexions/s ne persiste pas (voir plus haut).
- Le login ralentit en revanche au fil des connexions : 1 818 → 868 → 532 → 441 connexions/s
  sur le même serveur. Pendant ce temps, la machine reste à ~10 % de CPU, `small-folks` à
  ~1,4 cœur, `plugin_auth` à 25 % (il attend) et la RSS du serveur passe de 68 à 128 Mo.
  Le produit « connexions/s × sessions en mémoire » reste à peu près constant (~6·10⁷/s).
  C'est la signature d'un travail proportionnel au nombre de sessions, fait en série.
- **Test de la cause** (c') : avec `SESSION_TTL_SECONDS=5`, les sessions expirent et la table
  reste courte. Résultat : 3 844 connexions/s, stable sur les 3 essais, RSS stable, et
  `plugin_auth` à 151 % de CPU (il travaille enfin).
  **Cause testée : la taille de la table de sessions de l'hôte**, pas `plugin_auth`.
- Mécanisme, identifié par lecture du code et non testé isolément : à chaque login réussi,
  le dispatcher fait `sessions.lock()` puis `sess.retain(...)`
  ([src/dispatcher.rs:454-455](../src/dispatcher.rs#L454-L455)). Il parcourt donc toutes les
  sessions, sous un `Mutex` global, et ce même verrou sert à lire la session de chaque requête
  authentifiée. Les sessions ne sont jamais purgées avant leur expiration (1 h par défaut).
  En usage réel (TP), le nombre de connexions par heure est bien plus faible : l'effet ne se
  voit que sous un flot de connexions. C'est aussi le seul cas où la RSS augmente.

## Phase 2 : mesures complémentaires

Même protocole qu'en phase 1 : `-u 100 -r 10 -t 60s` (sauf la courbe de charge), chauffe de
20 s écartée, 3 essais de 60 s, sortie vers `/dev/null`, base `R504TP_loadtest`, serveur
redémarré entre deux séries, médiane (min–max). **Aucun échec dans aucun essai.**

### Question 1 — Code de `HEAD` (`println!` DEBUG actif) : retrouve-t-on ~674 req/s ? **Non**

Le code de `HEAD` est compilé dans un `git worktree` au commit `4be2e01`, hors de la copie de
travail, qui reste intacte. Ce commit **ne compile pas tel quel** : son `Cargo.toml` déclare
`tools/plugin_echo` et `tools/bench_host`, qui ne sont pas versionnés. J'ai copié dans le
worktree ce dossier `tools/` non versionné et le `Cargo.lock` de la copie de travail (mêmes
versions de dépendances que la référence). Le code du serveur et des plugins est celui de
`HEAD`. `config_actions.json` est identique dans `HEAD` et dans la copie de travail.

| Configuration | req/s au palier | Médiane (ms) | p95 (ms) | p99 (ms) | Max (ms) | Échecs | CPU small-folks | CPU plugin_sql | CPU mariadbd | CPU loadtest | RSS small-folks début → fin (Mo) |
|---|---|---|---|---|---|---|---|---|---|---|---|
| Référence (copie de travail, `println!` commenté), `/dev/null` | 4 455 (4 447–4 463) | 34 (34–34) | 39 (39–40) | 41 (41–41) | 231 (225–242) | 0 % | 837 % | 325 % | 220 % | 184 % | 45,9 → 46,2 |
| **`HEAD`**, `/dev/null` | **4 348** (4 305–4 392) | 35 (35–35) | 41 (40–41) | 42 (42–43) | 238 (237–242) | 0 % | 835 % | 328 % | 213 % | 177 % | 45,4 → 45,9 |
| **`HEAD`**, pseudo-terminal ¹ | **2 227** (2 226–2 237) | 40 (40–40) | 91 (90–91) | 120 (120–120) | 284 (250–305) | 0 % | 467 % | 154 % | 106 % | 88 % | 66,3 → 66,7 |

¹ `script(1)` fournit un vrai tty à small-folks et en recopie le flux vers `/dev/null` :
c'est un terminal qui lit aussi vite que possible, sans affichage. Le flux est trop gros pour
être gardé sur disque (plusieurs Go par essai).

Mesuré :
- Vers `/dev/null`, le `println!` coûte −2,4 % (4 348 contre 4 455 req/s).
- Dans le pseudo-terminal, le débit est divisé par 2 (−50 %). Toutes les routes ralentissent,
  y compris `/health` (0 → 17 ms de médiane) qui n'écrit rien : la sortie standard est un
  point de passage commun, et ce qui la bloque bloque tout le serveur.
- Volume écrit sur stdout par requête avec `HEAD` (10 requêtes de chaque type, serveur au
  repos) : `/countries` 23 027 octets, `/users` 1 850, `/api/countries` 244, `/health` 230.
  Pondéré par le scénario (3/2/4/1), cela fait **~5,3 Ko par requête**, contre ~0,24 Ko
  sans le `println!`.
- 674 req/s n'est retrouvé dans aucune configuration mesurée.

*Hypothèse* (non mesurée) : 674 req/s × 5,3 Ko ≈ **3,6 Mo/s**. Un terminal graphique qui
affiche moins vite que cela imposerait ce plafond, puisque l'essai a' de la phase 1 a montré
que le débit suit alors la vitesse de lecture de la sortie. C'est compatible avec la mesure
précédente, mais il faudrait la refaire dans ton terminal pour le confirmer.

### Question 2 — Courbe de charge de la référence

Copie de travail, `/dev/null`, `-u` = 10, 25, 50, 100, 200 (`-r 10` dans tous les cas).
Par route : req/s et médiane (médiane des 3 essais).

| Utilisateurs | req/s total | Médiane (ms) | p99 (ms) | CPU small-folks | CPU plugin_sql | `/users` req/s · méd. | `/countries` req/s · méd. | `/api/countries` req/s · méd. | `/health` req/s · méd. |
|---|---|---|---|---|---|---|---|---|---|
| 10 | 3 334 (3 334–3 359) | 2 (2–2) | 7 (7–7) | 577 % | 228 % | 1 000 · 1 ms | 667 · 6 ms | 1 334 · 3 ms | 333 · 0 ms |
| 25 | 4 462 (4 459–4 469) | 6 (6–6) | 12 (12–12) | 840 % | 326 % | 1 338 · 1 ms | 892 · 10 ms | 1 785 · 7 ms | 446 · 0 ms |
| 50 | 4 440 (4 436–4 452) | 16 (16–16) | 22 (22–22) | 835 % | 326 % | 1 332 · 1 ms | 888 · 20 ms | 1 776 · 16 ms | 444 · 0 ms |
| 100 | 4 431 (4 409–4 442) | 34 (34–35) | 41 (41–41) | 834 % | 327 % | 1 329 · 1 ms | 886 · 39 ms | 1 773 · 35 ms | 443 · 0 ms |
| 200 | 4 385 (4 377–4 393) | 72 (72–73) | 81 (80–81) | 827 % | 326 % | 1 314 · 1 ms | 877 · 77 ms | 1 755 · 74 ms | 438 · 0 ms |

La série à 100 utilisateurs (4 431 req/s) reproduit la référence de la phase 1 (4 455 req/s)
à 0,5 % près.

Mesuré :
- Le débit plafonne à **~4 450 req/s dès 25 utilisateurs**. Au-delà, ajouter des
  utilisateurs n'ajoute que de l'attente : la médiane double quand le nombre d'utilisateurs
  double (6 → 16 → 34 → 72 ms), comme le prévoit la loi de Little pour un système saturé
  (latence ≈ utilisateurs ÷ débit).
- Le CPU de `small-folks` (~835 %) et de `plugin_sql` (~326 %) reste constant à partir de
  25 utilisateurs.
- **Toute l'attente se forme sur les deux routes du plugin `sql` en mode process.** `/users`
  (native) et `/health` restent à ≤ 1 ms même à 200 utilisateurs. Les routes process
  plafonnent ensemble à ~2 670 req/s. Comme chaque utilisateur virtuel suit le mélange fixe
  du scénario (60 % de requêtes process), ce plafond fixe le débit total.

*Hypothèse* : la capacité de ce chemin process (client IPC de l'hôte, socket Unix,
`plugin_sql`, pool de 5) est le goulot. La phase 1 a montré que ni le pool (+7,6 % à 20) ni
le sémaphore IPC (+0,7 %) ne l'expliquent seuls ; la question 3 confirme que retirer ce
chemin augmente le débit.

**Temps de réponse moyen à 200 utilisateurs sans temps de réflexion** (déduit des mesures) :
~45 ms par requête. Deux calculs concordent : la loi de Little donne 200 ÷ 4 385 req/s =
45,6 ms ; la moyenne des routes pondérée par leur débit donne (1 755 × 74,0 + 877 × 77,6 +
1 314 × 1,0 + 438 × 0) ÷ 4 385 = 45,4 ms. La médiane (72 ms) est plus haute que la moyenne
parce que la distribution a deux groupes : ~75 ms pour les 60 % de requêtes process, ≤ 1 ms
pour les autres.

### Cas réaliste — 200 utilisateurs avec un temps de réflexion de 3 à 8 s

Scénario `loadtest/src/bin/realiste.rs` : identique au scénario « Utilisateur connecté », avec
`set_wait_time(3 s, 8 s)`, soit une pause aléatoire après chaque transaction, comme un
étudiant qui lit la page avant de cliquer. Le scénario d'origine n'est pas modifié. Même
protocole : `-u 200 -r 10 -t 60s`, chauffe de 20 s écartée, 3 essais de 60 s, `/dev/null`,
copie de travail.

| Configuration | req/s au palier | Moyenne (ms) | Médiane (ms) | p95 (ms) | p99 (ms) | Max (ms) | Échecs | CPU small-folks | CPU plugin_sql | CPU mariadbd | CPU machine | RSS small-folks début → fin (Mo) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 200 utilisateurs, sans pause (`courbe_u200`) | 4 385 (4 377–4 393) | ~45 | 72 (72–73) | 79 (79–79) | 81 (80–81) | 537 (535–563) | 0 % | 827 % | 326 % | 214 % | — | 50,1 → 50,2 |
| **200 utilisateurs, pause 3–8 s** | **36** (36–37) | **2,9** (2,91–2,94) | **3** (3–3) | 6 (6–6) | 7 (7–7) | 11 (8–21) | 0 % | 7 % | 3 % | 2 % | ≈ 3 % | 25,5 → 26,0 |

| Route (pause 3–8 s) | req/s | Moyenne | Médiane | p99 |
|---|---|---|---|---|
| `/users` (native) | 11 | 1,9 ms | 2 ms | 3 ms |
| `/countries` (process) | 7 | 5,8 ms | 6 ms | 7 ms |
| `/api/countries` (process) | 14 | 3,1 ms | 3 ms | 4 ms |
| `/health` | 4 | 0,1 ms | 0 ms | 1 ms |

Mesuré :
- ~2 200 requêtes par essai de 60 s, soit **36 req/s** : la loi de Little le prévoit,
  200 ÷ (5,5 s de pause moyenne + 0,003 s) ≈ 36,4 req/s. Le débit est fixé par la pause des
  utilisateurs, pas par le serveur.
- **Temps de réponse moyen d'un utilisateur : 2,9 ms par requête**, médiane 3 ms, p99 7 ms,
  pire cas 21 ms. C'est ~15 fois moins que sans pause (45 ms).
- Le serveur est presque au repos : 7 % d'un cœur pour small-folks, ~3 % du CPU de la machine.
  36 req/s représentent moins de 1 % du plafond mesuré (~4 450 req/s).
- À cette charge, le mode process coûte encore quelques ms (`/countries` 6 ms, contre ~1-2 ms
  pour `/users` en native). Sans file d'attente, cet écart correspond au coût propre d'un
  aller-retour process ; à pleine charge, il venait surtout de l'attente.

*Hypothèses* (non testées) :
- `/users` répond en 1,9 ms ici, contre 1,0 ms à pleine charge. À faible charge, les threads
  s'endorment entre deux requêtes et le processeur baisse sa fréquence ; chaque requête paie
  le réveil.
- Une pause de 3 à 8 s est une hypothèse de comportement : un TP où tous les étudiants
  cliquent en même temps (début de séance, consigne collective) produirait des pics bien
  au-dessus de 36 req/s, sans approcher le plafond pour autant. À ce débit par utilisateur
  (~0,18 req/s), le plafond de ~4 450 req/s correspondrait à ~24 000 utilisateurs simultanés.
  C'est une extrapolation linéaire ; la limite de connexions TCP ou de mémoire pourrait
  arriver avant.

### Question 3 — `/countries` et `/api/countries` en mode native

Copie de `config_actions.json` (`loadtest/config_native.json`, chargée via `CONFIG_ACTIONS`),
où seules ces deux routes reçoivent `"mode": "native"`. Le fichier d'origine n'est pas modifié.

| Configuration | req/s au palier | Médiane (ms) | p95 (ms) | p99 (ms) | Max (ms) | Échecs | CPU small-folks | CPU plugin_sql (process) | CPU mariadbd | CPU loadtest | RSS small-folks début → fin (Mo) |
|---|---|---|---|---|---|---|---|---|---|---|---|
| Référence (routes en process) | 4 455 (4 447–4 463) | 34 (34–34) | 39 (39–40) | 41 (41–41) | 231 (225–242) | 0 % | 837 % | 325 % | 220 % | 184 % | 45,9 → 46,2 |
| **Routes en native** | **5 722** (5 705–5 733) | **19** (19–19) | 23 (23–23) | 24 (24–24) | 239 (236–244) | 0 % | 1 071 % | 0 % (inactif) | 279 % | 227 % | 83,4 → 87,6 |

| Route | Référence : req/s · méd. · p99 | Native : req/s · méd. · p99 |
|---|---|---|
| `/users` (native dans les deux cas) | 1 336 · 1 ms · 2 ms | 1 716 · 17 ms · 21 ms |
| `/countries` | 891 · 39 ms · 42 ms | 1 144 · 22 ms · 25 ms |
| `/api/countries` | 1 782 · 35 ms · 38 ms | 2 289 · 19 ms · 22 ms |
| `/health` | 445 · 0 ms · 1 ms | 572 · 0 ms · 0 ms |

Mesuré :
- **+28 % de débit** (5 722 contre 4 455 req/s) et une médiane presque divisée par 2
  (34 → 19 ms). Le p99 passe de 41 à 24 ms.
- Le processus `plugin_sql` ne reçoit plus rien (0 % de CPU), et l'hôte monte à 1 071 %.
  Au total, small-folks et ses plugins consomment ~10,7 cœurs contre ~11,6 en référence,
  pour 28 % de requêtes en plus : chaque requête coûte donc moins cher en CPU.
- L'attente ne disparaît pas, elle se déplace : `/users` passe de 1 à 17 ms. Les trois routes
  SQL attendent désormais au même endroit. `/health`, native mais sans SQL, reste à 0 ms.
- La RSS de l'hôte double presque (46 → 84-88 Mo) : les résultats SQL de toutes les routes
  sont maintenant construits dans l'hôte.

*Hypothèses* (non testées) :
- Le nouveau point d'attente est propre au plugin natif `sql` : il possède son propre runtime
  tokio, dont le profil montre seulement 2 threads `plugin-sql-rt`, et son pool de 5
  connexions (`plugin-core/src/db.rs`). `/health` n'y passe pas, ce qui expliquerait qu'il
  reste à 0 ms.
- Le gain par rapport au mode process vient de ce qui n'est plus fait : sérialiser le
  contexte, passer par la socket, puis désérialiser la réponse JSON dans l'hôte. Le profil
  ci-dessous chiffre ce dernier poste à ~15 % du CPU de l'hôte.

### Profil CPU de l'hôte : où passent les ~1,9 ms de CPU par requête

`perf` 6.8 est installé. Le noyau l'interdisait d'abord sans root
(`kernel.perf_event_paranoid=4`) ; tu l'as abaissé à 1 pour ces mesures. Deux enregistrements
sur la copie de travail (référence, `/dev/null`), chacun pendant le palier d'un essai à
100 utilisateurs, avec la chauffe faite avant :

- `perf record -F 499 -g -p <pid>` pendant 30 s : 138 000 échantillons, 4 404 req/s pendant
  l'essai. Il donne un profil plat fiable, mais sans piles d'appel : les binaires release
  n'ont pas de frame pointers.
- `perf record -F 199 --call-graph dwarf,16384 -p <pid>` pendant 10 s : 19 500 échantillons
  avec piles complètes, 4 439 req/s pendant l'essai.

L'observation perturbe peu le débit (4 404 et 4 439 contre 4 455 req/s). Les symboles du
noyau sont masqués : son temps est compté (« noyau ») sans détail. Les fonctions internes de
la glibc, non exportées, sont identifiées par leur décalage : `0xa09xx`–`0xa64xx`, juste avant
`malloc`, correspond à l'allocateur ; `0x18xxxx`–`0x1axxxx` aux variantes AVX de `memcpy`.
Sur ce processeur hybride, `perf` enregistre deux événements (`cpu_core` et `cpu_atom`),
cumulés ici au prorata de leurs échantillons.

Coût par requête : 837 % de CPU ÷ 4 455 req/s = **1,88 ms de CPU par requête** pour l'hôte
(plugins process non compris). Répartition **mesurée** par étape du traitement, d'après la
fonction de small-folks présente dans la pile de chaque échantillon :

| Étape (mesurée) | Part du CPU de l'hôte | ≈ µs CPU / requête | dont allocateur | dont noyau |
|---|---|---|---|---|
| Rendu HTML Handlebars (`/users`, `/countries`) | 30,5 % | ~590 | 49 % | 3 % |
| Hors traitement de requête : ordonnanceurs async (tokio, async-std), epoll, noyau seul ² | 27,7 % | ~535 | 17 % | 41 % |
| Désérialisation JSON de la réponse du plugin process (`PluginResult::deserialize`) | 14,8 % | ~285 | 46 % | 10 % |
| `render_data` hors Handlebars (JSON de `/api/countries`, préparation des données) | 8,0 % | ~155 | 57 % | 18 % |
| Client IPC hors désérialisation (socket, sérialisation du contexte, sémaphore) | 5,3 % | ~105 | 37 % | 51 % |
| Plugin sql natif (`/users` : requête, décodage MySQL) | 4,6 % | ~90 | 21 % | 35 % |
| HTTP (async-h1, tide : parsing, encodage, routage) | 4,6 % | ~90 | 28 % | 20 % |
| Dispatcher, autre (contexte, sessions, clones, libérations) | 3,7 % | ~70 | 27 % | 32 % |
| Journal HTTP (`LogMiddleware` / femme) | 0,7 % | ~15 | 10 % | 31 % |

² Échantillons dont la pile ne contient aucune fonction de traitement de requête :
ordonnanceurs, attente d'événements, appels système. Une partie peut venir de piles
tronquées par la limite de 16 Ko du mode dwarf (le rendu Handlebars, récursif, est profond).

Selon le type de code exécuté (fonction « feuille » de chaque échantillon, sur l'ensemble du
CPU de l'hôte), mesuré dans les deux enregistrements :

| Type de code | Profil plat (30 s) | Profil dwarf (10 s) |
|---|---|---|
| **Allocateur mémoire glibc** (`malloc`, `free`, `realloc` et fonctions internes) | **37 %** | **36 %** |
| Noyau (appels système, réseau loopback, ordonnanceur) | 13 % ³ | 22 % |
| Code applicatif et bibliothèques Rust (Handlebars, serde_json, tables de hachage, runtimes…) | 37 % | 37,5 % |
| `memcpy` / `memmove` | 3,6 % | 3,5 % |

³ Le profil plat sous-compte le noyau : il ne voit que les échantillons d'origine noyau non
résolus, et ~9 % de petits symboles sont sous le seuil d'affichage.

Dans le profil plat, les premières fonctions de code (hors allocateur) sont : Handlebars
(7,8 %, dont `EachHelper`, `render_helper`, `Context::navigate`), serde/serde_json (7,1 %),
tables de hachage indexmap/hashbrown/SipHash (6,8 %), clones de `String`/`Vec` (3,2 %),
validation UTF-8 (1,4 %).

Résumé de ce qui est mesuré : environ **un tiers du CPU de l'hôte part dans `malloc`/`free`**.
Un tiers sert à produire du HTML et du JSON (Handlebars 30 %, `render_data` 8 %). Environ
**15 % servent à relire en JSON la réponse des plugins process**. Le journal HTTP
(`LogMiddleware`) ne pèse que 0,7 % quand la sortie va vers `/dev/null`.

*Hypothèses* (non testées) :
- Le poids de l'allocateur s'explique par de nombreuses petites allocations (clones de
  `serde_json::Value`, de `String` et de blocs Handlebars, construction d'`IndexMap`) faites
  sur ~70 threads (28 async-std, 42 tokio), avec des blocs alloués sur un thread et libérés
  sur un autre : un cas coûteux pour l'allocateur glibc. Un allocateur comme mimalloc ou
  jemalloc pourrait réduire ce poste ; à mesurer.
- Le mode native gagne en évitant l'étape « désérialisation JSON de la réponse du plugin »
  (~15 %) et l'aller-retour socket (~5 %).

Relevé sans privilège fait avant d'avoir `perf` (CPU par thread de small-folks, 40 s du palier
de l'essai 2 de `courbe_u100`), cohérent avec le profil : threads async-std (Tide) 538 %,
threads tokio (client IPC et tâches bloquantes des plugins natifs) 248 %, `plugin-sql-rt`
18 %, `async-io` 16 % (`resultats/courbe_u100/essai2.threads.json`).

## Ce que cette mesure ne prouve pas

- **Même machine pour le générateur et le serveur** : `loadtest` consomme ~1,8 cœur et
  rivalise avec `small-folks`, `plugin_sql` et `mariadbd` pour les cœurs P. Les débits sont
  ceux de cet ensemble, pas ceux d'un serveur seul derrière un réseau.
- **Aucun temps de réflexion** (sauf la série `realiste_u200`) : 100 utilisateurs = 100
  requêtes en vol en permanence. Cela ne représente pas 100 étudiants réels, qui laissent
  plusieurs secondes entre deux clics. La série réaliste suppose une pause uniforme de 3 à
  8 s ; elle ne reproduit ni les clics simultanés d'un début de TP, ni le chargement des
  ressources statiques (CSS, images, JS) par un navigateur.
- **GET uniquement** (plus le login) : aucune écriture (INSERT/UPDATE, upload) n'a été mesurée.
- **Durée courte** (60 s par essai) : ni fuite lente, ni effet de cache à long terme, ni
  dégradation sur des heures. L'accumulation de sessions (hypothèse 3) montre justement
  qu'un état qui grossit change les résultats.
- **Base minuscule** (3 utilisateurs, 192 pays) : les requêtes SQL sont triviales. Une
  table plus grosse déplacerait le goulot vers MariaDB.
- **Profil `perf`** : deux fenêtres courtes (30 s et 10 s) sur un seul essai, symboles du
  noyau masqués, piles dwarf limitées à 16 Ko. La répartition par étape est fiable à quelques
  points près, pas au pourcent.
- **Pseudo-terminal ≠ terminal réel** : `script(1)` lit le flux aussi vite que possible. La
  vitesse d'affichage d'un vrai terminal (VS Code, GNOME Terminal) n'a pas été mesurée.
- Les causes attribuées ci-dessus sont celles qui ont été **testées** : sortie bloquante,
  taille de la table de sessions, pool non transmis, coût du chemin process (question 3).
  Le reste est étiqueté **hypothèse** : composante exacte du chemin process qui plafonne,
  mécanisme exact du `retain`, plafond du plugin natif `sql`, effet d'un autre allocateur,
  et le fait que la mesure précédente ait été faite dans un terminal lent.

## Corrections proposées (diffs non appliqués)

**1. Ne purger la table de sessions qu'une fois par minute** (hypothèse 3) :

```diff
--- a/src/dispatcher.rs
+++ b/src/dispatcher.rs
@@ -451,9 +451,16 @@
                     expires_at: now + session_ttl.max(0) as u64,
                 };
                 {
+                    // Purge des sessions expirées au plus une fois par minute :
+                    // un retain() à chaque login parcourt toute la table sous le verrou.
+                    static DERNIERE_PURGE: std::sync::atomic::AtomicU64 =
+                        std::sync::atomic::AtomicU64::new(0);
+                    let derniere = DERNIERE_PURGE.load(std::sync::atomic::Ordering::Relaxed);
                     let mut sess = sessions.lock().unwrap();
-                    sess.retain(|_, v| v.expires_at > now);
+                    if now >= derniere + 60 {
+                        DERNIERE_PURGE.store(now, std::sync::atomic::Ordering::Relaxed);
+                        sess.retain(|_, v| v.expires_at > now);
+                    }
                     sess.insert(session_id.clone(), session_user);
                 }
```

**2. Rendre le journal HTTP optionnel** (hypothèse 1) :

```diff
--- a/src/main.rs
+++ b/src/main.rs
@@ -352,6 +352,9 @@
     let mut app = tide::with_state(state);
-    tide::log::start();
-    app.with(tide::log::LogMiddleware::new());
+    // Journal HTTP (2 lignes/requête) : désactivable avec SF_HTTP_LOG=0
+    if env::var("SF_HTTP_LOG").map(|v| v != "0").unwrap_or(true) {
+        tide::log::start();
+        app.with(tide::log::LogMiddleware::new());
+    }
```

Et commiter la mise en commentaire du `println!` DEBUG, déjà faite dans la copie de travail.

**3. Transmettre `PLUGIN_DB_MAX_CONNECTIONS` aux plugins process** (hypothèse 2, +7,6 % mesurés avec 20) :

```diff
--- a/config_actions.json
+++ b/config_actions.json
@@ -6,7 +6,8 @@
         "env": [
             "DATABASE_URL",
             "JWT_SECRET",
-            "SESSION_TTL_SECONDS"
+            "SESSION_TTL_SECONDS",
+            "PLUGIN_DB_MAX_CONNECTIONS"
         ],
@@ -17,5 +18,6 @@
         "env": [
-            "DATABASE_URL"
+            "DATABASE_URL",
+            "PLUGIN_DB_MAX_CONNECTIONS"
         ],
```

**Remarque annexe** : quand `small-folks` reçoit SIGTERM, les processus `plugin_auth` et
`plugin_sql` lui survivent (orphelins) et gardent leur socket. Il faut les arrêter à la main
avant de relancer. Le script de mesure le fait.

## Fichiers

- `loadtest/resultats/<série>/essaiN.html` : rapports Goose HTML. Aussi `.json` (données
  brutes) et `.goose.txt` (sortie console). Les fichiers `chauffe.*` correspondent aux essais
  de chauffe écartés.
- `loadtest/resultats/<série>/essaiN.cpu.csv` : relevés CPU et RSS seconde par seconde
  (colonne `cpu_machine_pct` à partir de la série `login`). `essaiN.rss.json` : RSS au début
  et à la fin.
- `loadtest/resultats/<série>/synthese.json` : chiffres agrégés.
- Séries de la phase 1 : `ref`, `terminal`, `terminal_lent`, `pool20`, `pool20p`, `ipc32`,
  `login`, `login_ttl5`.
- Séries de la phase 2 : `head`, `head_terminal`, `courbe_u10`, `courbe_u25`, `courbe_u50`,
  `courbe_u100`, `courbe_u200`, `native`, `realiste_u200` (scénario
  `src/bin/realiste.rs`, pause 3–8 s). Profils : `resultats/perf/` (essai avec
  `perf record -g`, profil plat dans `perf_report_flat.txt`, catégories dans
  `categories.json`) et `resultats/perf_dwarf/` (essai avec piles dwarf, répartition par
  étape dans `etapes.txt`). Les fichiers `perf.data` (14 Mo et 309 Mo) sont restés dans le
  dossier temporaire de la session, pas dans `loadtest/`.
- Scripts : `loadtest/mesure.py` (orchestration et relevés), `loadtest/analyse.py` (synthèse),
  `loadtest/lecteur_lent.py` (terminal lent simulé), `loadtest/cpu_threads.py` (CPU par
  thread, sans privilège), `loadtest/src/bin/login_seul.rs` (scénario login seul),
  `loadtest/config_pool20p.json`, `loadtest/config_ipc32.json` et
  `loadtest/config_native.json` (copies de configuration).
- Worktree du commit `HEAD` (avec `tools/` et `Cargo.lock` copiés) :
  `/tmp/claude-1001/-home-stephane-developpements-rust-sand-box-small-folks/c8e82039-addb-464b-82d2-2b7d06bb6440/scratchpad/sf-head`.
  Pour le supprimer : `git worktree remove --force` suivi de ce chemin.
- Pour rejouer une série : `cd loadtest && cargo build --release && python3 mesure.py ref && python3 analyse.py ref`.
- La base de test `R504TP_loadtest` est toujours présente dans MariaDB
  (`DROP DATABASE R504TP_loadtest;` pour la supprimer).
