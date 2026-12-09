# FIR DSP — Architecture (v0.2)

Objectif : une app Windows **simple** qui applique une correction FIR + EQ (exports rePhase, REW, Equalizer APO)
**directement sur la carte son**, sans câble virtuel, pour le son de Windows **et** pour les applis ASIO.
Zéro euro versé à Microsoft.

Parcours utilisateur visé :

1. L'app **scanne** les sorties de la carte (Windows : `Playback 1/2`, `3/4`… ; ASIO : pilote `Orion Studio Synergy Core`).
2. Tu coches celles à corriger.
3. Tu glisses tes fichiers de correction sur chaque canal (WAV rePhase/REW, texte PEQ REW/APO).
4. **ON.** Icône dans la zone de notification. Basta.

---

## 1. Principe : s'insérer dans les deux chemins qui mènent déjà à la carte

Sur ton PC, le son atteint l'Orion par **deux chemins**, et le pilote Antelope les mixe lui-même :

```
 Applis Windows (YouTube, Spotify, jeux…)            Applis ASIO (foobar, JRiver, DAW…)
            │                                                   │
   Mixeur Windows (audiodg)                          choisissent « FIR DSP ASIO »
            │                                                   │
   ┌────────▼─────────┐                              ┌──────────▼──────────┐
   │  APO FIR DSP     │  ← module 1                  │  Proxy ASIO FIR DSP │  ← module 2
   │ (EQ + FIR)       │                              │  (EQ + FIR)         │
   └────────┬─────────┘                              └──────────┬──────────┘
            │ pilote WDM Antelope                               │ charge le vrai pilote ASIO Antelope
            ▼  « Playback 1/2 »                                 ▼
                         ═══════  Orion Studio Synergy Core  ═══════
```

- **Aucun câble virtuel, aucun moteur « hub » qui monopolise la carte.** Chaque chemin reste natif.
- Les deux modules utilisent **le même cœur DSP Rust** et **la même configuration** (un seul jeu de filtres).
- Les deux sont de simples **DLL en mode utilisateur** : **aucune signature Microsoft n'est nécessaire**.

### Module 1 — APO sur la sortie Windows de la carte (son système)
- Un APO (Audio Processing Object) est un module que Windows exécute **dans son propre moteur audio**,
  juste avant d'envoyer le son au pilote de la carte. C'est la technique d'Equalizer APO, éprouvée depuis 10 ans
  sans signature.
- On l'enregistre **uniquement** sur `Orion … Playback 1/2` (ou les sorties que tu choisis) ; l'APO d'origine du
  pilote, s'il y en a un, est conservé et chaîné.
- Fréquence de traitement = format réglé dans Windows pour cette sortie (Panneau Son → Avancé).
  L'app lit ce format et charge le FIR correspondant.
- Limite : une appli en **WASAPI exclusif** contourne le mixeur Windows, donc l'APO. En pratique ces applis
  (foobar, JRiver…) proposent l'ASIO → elles passent par le module 2.

### Module 2 — Proxy ASIO (applis ASIO, bit-perfect)
- Un pilote ASIO « FIR DSP ASIO » apparaît dans la liste ASIO de tes applis.
- Il **charge le vrai pilote Antelope** (CLSID `{A221AC06-F052-45FF-A21C-A9F2802F083C}`) et s'intercale dans
  chaque tampon : l'appli écrit → FIR DSP corrige → le pilote Antelope reçoit.
- Même horloge que la carte, aucune conversion de fréquence, **latence ajoutée = celle du filtre uniquement**.
- Fonctionne avec n'importe quelle interface ASIO (Audient, Antelope Thunderbolt…) : on choisit le pilote cible.

#### Utilisation dans un DAW
- Le proxy expose **les mêmes entrées et sorties, avec les mêmes noms** que le pilote réel.
- La correction s'applique **uniquement aux sorties cochées** (ex. 1/2 vers les enceintes). Les autres sorties
  (casque, envois externes) et **toutes les entrées** passent intactes, en bit-perfect.
- **Latence annoncée au DAW** : `getLatencies()` renvoie la latence du pilote + le retard du filtre
  (groupe de retard du FIR), pour que le DAW recale automatiquement les prises.
- La correction **n'apparaît jamais dans les exports** : le rendu du DAW se fait avant le pilote.
- Profil **Studio / faible latence** (FIR court ou phase minimale, quelques ms), activable d'un clic pour
  enregistrer en s'écoutant via le DAW. Le monitoring direct de la carte reste une alternative.
- Bypass instantané depuis la zone de notification, sans changer de pilote dans le DAW.
- Le filtre tourne dans le thread audio du DAW : budget CPU vérifié à 64 échantillons de tampon.

## 2. Moteur DSP (Rust, partagé)

- **Convolution partitionnée non uniforme** : petite 1re partition dans le callback, grandes partitions sur un
  thread de travail → FIR de 65 536 taps ou plus avec une latence de calcul ≈ taille du tampon.
- FFT : `realfft` (SIMD AVX). EQ paramétrique : biquads RBJ en cascade.
- **Règles temps réel** : aucune allocation, aucun verrou, aucune entrée/sortie dans le callback.
  Changement de filtre par échange atomique + fondu enchaîné.
- **Préampli automatique** d'après le gain max du filtre, pour éviter l'écrêtage.

## 3. Import des corrections

| Format | Source | Traitement |
|---|---|---|
| WAV mono ou stéréo (16/24/32 int, 32/64 float) | rePhase, REW, Acourate, DRC-FIR | FIR par canal |
| Texte « Filter 1: ON PK Fc … Gain … Q … » | Export filtres REW | Biquads |
| `config.txt` Equalizer APO (Preamp, Filter, Convolution) | Equalizer APO / Peace | Biquads + FIR |

- Un fichier par fréquence possible (`*_44100.wav`, `*_48000.wav`…) ; sinon rééchantillonnage du FIR hors ligne,
  avec avertissement.

## 4. Stabilité et sécurité des enceintes

- Rampe de volume au démarrage / changement de filtre, **jamais de pop**.
- Limiteur de sécurité, détection de NaN → coupure immédiate.
- Bypass avec fondu enchaîné ; profils **Musique** (FIR long, phase linéaire) / **Vidéo-Jeu** (FIR court ou
  phase minimale). Affichage de la latence.
- Si le module plante, il passe en bypass au lieu de couper le son de Windows.
- Désinstallation propre : l'APO d'origine et la config Windows sont restaurés.

## 5. Pile technique (tout gratuit)

| Élément | Choix |
|---|---|
| Langage | Rust (stable, MSVC x64) |
| APO + proxy ASIO | DLL COM via crate `windows` (macro `implement`) ; interface `IASIO` en vtable x64 |
| Accès au pilote ASIO réel | appel direct par COM (CLSID du registre) ; en-têtes du **SDK ASIO Steinberg** (gratuit) comme référence |
| DSP | `realfft`, `rubato` (rééchantillonnage hors ligne des FIR) |
| WAV | `hound` |
| Interface | `egui` / `eframe` + `tray-icon` |
| Outils de build | Rust (rustup), Visual Studio Build Tools (charge C++), LLVM/clang |

## 6. Étapes

1. **Cœur DSP + tests** : convolution partitionnée, biquads, import rePhase/REW/APO, vérifiés contre une
   convolution de référence.
2. **Proxy ASIO** (le plus simple à brancher, pas besoin des droits admin hors enregistrement) : foobar →
   FIR DSP ASIO → Orion. Test d'écoute et mesure REW en boucle.
3. **APO** sur `Orion Playback 1/2` : tout le son Windows corrigé. Installateur avec sauvegarde/restauration.
4. **Interface** : scan, choix des sorties, glisser-déposer, zone de notification.
5. **Finition** : profils, courbes de réponse, mises à jour.

## 7. Risques connus

- Certains pilotes « pro » désactivent les améliorations audio Windows : à vérifier sur l'Orion (test rapide à l'étape 3).
- Les grosses mises à jour de Windows peuvent réinitialiser l'enregistrement de l'APO → l'app le détecte et le
  réinstalle.
- Proxy ASIO : un pilote ASIO n'accepte souvent qu'un client à la fois ; c'est déjà le cas aujourd'hui.

## 8. Environnement constaté (2026-12-08)

- Sorties Windows actives : `Orion Studio Synergy Core Playback 1/2, 3/4, 5/6, 7/8`.
- Pilote ASIO cible : `Orion Studio Synergy Core` (+ Audient, Antelope Thunderbolt…).
- Equalizer APO : non installé. VB-Cable : installé mais **non utilisé** par ce projet.
- Rust 1.100, Visual Studio 2022 Build Tools, LLVM 23 : installés.
- Orion via ASIO : 48 kHz, Int32, tampon préféré 128, 24 entrées / 24 sorties, `outputReady` non pris en charge.

## 9. État d'avancement (2026-12-08)

| Brique | Dossier | État |
|---|---|---|
| Cœur DSP (WAV/TXT, REW/APO, biquads, convolution, préampli auto) | `crates/firdsp-core` | ✅ testé |
| Définitions ASIO sans SDK (vtable IASIO, registre, formats) | `crates/firdsp-asio-sys` | ✅ testé |
| Pilote proxy « FIR DSP ASIO » (DLL COM) | `crates/firdsp-asio` | ✅ testé en silence sur l'Orion, pas encore enregistré dans Windows |
| Outil `firdsp` (info, apply, asio list/probe/config) | `crates/firdsp-cli` | ✅ |
| APO (son Windows) | — | à faire |
| Interface graphique | — | à faire |

Mesure sur l'Orion (tampon 128, FIR 65 536 taps + 3 biquads × 2 sorties) : 100 % des cycles reçus,
pire traitement 274 µs = 10 % du temps disponible. Latence annoncée : 112 + 32 767 échantillons.

Configuration du pilote : `%APPDATA%\FIR DSP\config.toml` (`firdsp asio config` l'ouvre).
Journal : `%APPDATA%\FIR DSP\driver.log`.
Limites actuelles : hôtes 64 bits uniquement ; filtre à la fréquence de la carte (`{rate}` dans le chemin
pour fournir un fichier par fréquence) ; config relue à chaque démarrage audio du logiciel.
