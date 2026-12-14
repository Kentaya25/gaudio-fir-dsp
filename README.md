# Gaudio FIR DSP

Convolution FIR et égalisation insérées directement dans le pilote de ta carte son, sous Windows.

Tu glisses tes corrections rePhase ou REW sur les sorties à corriger, tu appuies sur **ON** : tous tes logiciels
sont corrigés, sans câble virtuel et sans changer de carte dans leurs réglages.

![Sorties corrigées et courbe de correction](docs/capture.png)

## Ce que ça fait

- **Logiciels ASIO** : l'entrée ASIO de la carte passe par Gaudio FIR DSP, qui ouvre ensuite le vrai pilote.
- **Son Windows** (navigateur, Spotify, jeux…) : un effet audio (APO) est installé sur la sortie Windows choisie.
- **Filtres** : réponses impulsionnelles `.wav`, `.dbl`, `.bin`, `.txt` ; filtres texte REW et Equalizer APO.
- **Par sortie** : seules les sorties choisies sont corrigées, les autres passent intactes.
- **Courbes** de niveau et de phase, préampli automatique contre l'écrêtage, retard du filtre annoncé aux logiciels.
- **ON/OFF en direct**, et tout se règle dans la fenêtre : aucun fichier de configuration à modifier.

## État du projet

Version 0.1, utilisée au quotidien sur **une seule carte** (Antelope Orion Studio Synergy Core, 48 kHz).
Elle n'a pas encore été essayée sur d'autres cartes. Commence à bas volume, avec des enceintes que tu peux
couper rapidement.

Limites connues :

- Windows 64 bits, logiciels ASIO 64 bits uniquement ;
- le filtre doit être à la fréquence d'échantillonnage de la carte ;
- un filtre long à phase linéaire ajoute son retard (environ 340 ms pour 32 768 taps à 48 kHz) ;
- un logiciel en WASAPI exclusif contourne l'effet Windows : utilise l'ASIO dans ce cas ;
- une mise à jour de Windows ou du pilote peut désactiver l'insertion : la fenêtre le signale et propose de la remettre.

## Installation

Il n'y a pas encore d'installateur. En attendant, il faut compiler :

1. Installe [Rust](https://rustup.rs) et les « Build Tools for Visual Studio » (option C++).
2. Dans le dossier du projet : `cargo build --release`.
3. Copie dans `C:\Program Files\FIR DSP\` les trois fichiers de `target\release` :
   `firdsp-app.exe`, `firdsp.exe` et `firdsp_asio.dll`.
4. Dans une invite de commandes **administrateur** : `regsvr32 "C:\Program Files\FIR DSP\firdsp_asio.dll"`.
5. Lance `firdsp-app.exe`, choisis ta carte, puis active « Logiciels ASIO » et « Son Windows ».

### Désinstallation

1. Dans la fenêtre : **Désactiver** (Logiciels ASIO) et **Retirer** (Son Windows). La carte retrouve son état d'origine.
2. En administrateur : `regsvr32 /u "C:\Program Files\FIR DSP\firdsp_asio.dll"`.
3. Supprime le dossier `C:\Program Files\FIR DSP`.

Fais bien l'étape 1 en premier : sans elle, l'entrée ASIO de ta carte pointerait vers un fichier supprimé.

## Pour les développeurs

| Dossier | Rôle |
|---|---|
| `crates/firdsp-core` | convolution partitionnée, biquads, lecture des filtres |
| `crates/firdsp-asio-sys` | définitions ASIO, registre, formats d'échantillons |
| `crates/firdsp-asio` | la DLL : pilote ASIO intermédiaire et effet Windows (APO) |
| `crates/firdsp-app` | la fenêtre (egui) |
| `crates/firdsp-cli` | outil en ligne de commande `firdsp` |

Tests : `cargo test --workspace`. Conception : [ARCHITECTURE.md](ARCHITECTURE.md).

## Licence

[GPL-3.0](LICENSE) ou ultérieure. Tu peux l'utiliser librement, y compris dans ton travail. Si tu le redistribues,
modifié ou non, tu dois fournir le code source sous la même licence.

Polices Inter Tight et JetBrains Mono : licence SIL OFL 1.1 (`crates/firdsp-app/assets/fonts`).
ASIO est une marque de Steinberg Media Technologies GmbH. rePhase, REW et Equalizer APO appartiennent à leurs auteurs.

Un outil [Gaudio](https://gaudio.pro).
