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

1. Télécharge `Installer-Gaudio-FIR-DSP-<version>.exe` dans les *Releases* du dépôt.
2. Double-clic. L'exe n'est pas signé : Windows SmartScreen peut afficher
   « Windows a protégé votre ordinateur » ; clique sur **Informations complémentaires**
   puis **Exécuter quand même**. Accepte ensuite la demande d'administrateur : le pilote
   audio se déclare pour tout l'ordinateur.
3. L'appli s'installe dans `C:\Program Files\Gaudio FIR DSP\`, avec un raccourci dans le menu Démarrer.
   L'installation ne touche pas à ta carte son.
4. Dans l'appli : choisis ta carte, charge tes filtres, puis active « Logiciels ASIO » et « Son Windows ».
   Dans tes logiciels audio, choisis le pilote **Gaudio FIR DSP**.

Pour vérifier le fichier téléchargé : `Get-FileHash Installer-Gaudio-FIR-DSP-<version>.exe`
doit donner la même empreinte SHA-256 que le fichier `.sha256` publié à côté.

Une installation de la version 0.1 (`C:\Program Files\FIR DSP`) est reprise et remplacée.

### Désinstallation

Paramètres Windows › Applications › Applications installées › **Gaudio FIR DSP** › Désinstaller.
L'entrée ASIO de ta carte retrouve son pilote d'origine, l'effet du son Windows est retiré et les
fichiers sont effacés. Tes réglages (`%APPDATA%\FIR DSP`) sont gardés.
## Pour les développeurs

| Dossier | Rôle |
|---|---|
| `crates/firdsp-core` | convolution partitionnée, biquads, lecture des filtres |
| `crates/firdsp-asio-sys` | définitions ASIO, registre, formats d'échantillons |
| `crates/firdsp-asio` | la DLL : pilote ASIO intermédiaire et effet Windows (APO) |
| `crates/firdsp-app` | la fenêtre (egui) |
| `crates/firdsp-cli` | outil en ligne de commande `firdsp` |
| `crates/firdsp-setup` | l'installateur (embarque les trois fichiers ci-dessus) |

Compiler : `cargo build --release`. Construire l'installateur : `powershell -File packaging\construire.ps1`,
qui produit `dist\Installer-Gaudio-FIR-DSP-<version>.exe` et son empreinte.

Tests : `cargo test`. Conception : [ARCHITECTURE.md](ARCHITECTURE.md).

## Soutenir

L'outil est gratuit et le restera. S'il te sert, tu peux soutenir son développement :
[paypal.me/GAmoureux](https://paypal.me/GAmoureux). Les retours (bugs, cartes son testées) aident tout autant :
ouvre une *issue* sur ce dépôt.

## Licence

[GPL-3.0](LICENSE) ou ultérieure. Tu peux l'utiliser librement, y compris dans ton travail. Si tu le redistribues,
modifié ou non, tu dois fournir le code source sous la même licence.

Polices Inter Tight et JetBrains Mono : licence SIL OFL 1.1 (`crates/firdsp-app/assets/fonts`).
ASIO est une marque de Steinberg Media Technologies GmbH. rePhase, REW et Equalizer APO appartiennent à leurs auteurs.

Un outil [Gaudio](https://gaudio.pro).
