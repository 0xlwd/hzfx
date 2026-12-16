# Radio FX

Petite app Windows et Mac en Rust qui donne un **son de radio FM** à tout ce que joue Spotify (ou n'importe quelle autre app).

Spotify n'autorise pas l'accès à son flux audio. Radio FX traite donc le son **après** Spotify : Spotify joue dans un câble audio virtuel, Radio FX lit ce câble, applique le traitement, puis envoie le résultat à ton casque ou tes enceintes.

```
Spotify ──► CABLE Input ══► CABLE Output ──► Radio FX ──► Casque / enceintes
```

## Installation

1. Installe **VB-CABLE** (gratuit) depuis [vb-audio.com/Cable](https://vb-audio.com/Cable/) : lance `VBCABLE_Setup_x64.exe` en administrateur, puis redémarre.
2. Garde ton casque comme sortie par défaut de Windows.
3. Dans **Paramètres Windows > Système > Son > Mélangeur de volume**, règle la sortie de **Spotify** sur **CABLE Input**. Seul Spotify passe alors par le traitement.
4. Lance `radio-fx.exe`. L'app trouve le câble toute seule et démarre.

Le câble et la sortie peuvent avoir des fréquences différentes (44,1 / 48 kHz…) : Radio FX convertit.

## Installation sur Mac

1. Installe **BlackHole 2ch** (gratuit) : `brew install blackhole-2ch`, ou depuis [existential.audio/blackhole](https://existential.audio/blackhole/).
2. Dans **Réglages Système > Son > Sortie**, choisis **BlackHole 2ch**. Sur Mac, on ne peut pas choisir la sortie d'une seule app : tout le son du Mac passe donc par Radio FX.
3. Télécharge `radio-fx-macos.zip` dans la release, dézippe, et glisse **Radio FX** dans Applications.
4. L'app n'est pas signée par un compte développeur Apple : au premier lancement, fais **clic droit > Ouvrir**, ou lance `xattr -dr com.apple.quarantine "/Applications/Radio FX.app"`.
5. Autorise l'accès au **micro** (c'est ainsi que macOS appelle la lecture de BlackHole) et le contrôle de **Spotify** (pour le morceau en cours).
6. Dans le panneau **Réglages** de l'app, vérifie que la sortie est ton casque ou tes enceintes.

Limites sur Mac : les touches de volume ne pilotent pas BlackHole (règle le volume dans Spotify ou sur ton casque), et il n'y a ni zone de notification, ni démarrage automatique, ni mise à jour automatique.

## Télécharger l'app

Chaque push sur `main` compile l'app sur GitHub Actions et met à jour la release **latest** (onglet **Releases** du repo) : `radio-fx.exe` pour Windows, `radio-fx-macos.zip` pour Mac.

Pour compiler toi-même :

```sh
cargo build --release
# → target/release/radio-fx.exe
```

## Le traitement

| Étape | Rôle |
|---|---|
| Passe-haut 30 Hz | Retire les infra-basses qui feraient pomper la compression |
| EQ | Plateau grave (110 Hz), creux bas-médiums (350 Hz), plateau aigu (6 kHz) |
| Volume auto (AGC) | Ramène lentement chaque morceau au même niveau, mesuré comme l'oreille (pondération K) |
| Drive | Pousse le signal dans la compression |
| Basses+ | Ajoute les harmoniques des graves : on les entend même sur un petit casque |
| Brillance | « Exciter » : harmoniques dans les aigus, pour plus d'air |
| Compression 5 bandes | Coupures à 120 Hz, 400 Hz, 2 kHz et 6 kHz ; chaque bande compressée à part |
| Largeur stéréo | Traitement mid/side ; tout ce qui est sous 120 Hz passe en mono |
| Clipper doux | Arrondit les pics restants, calculé à double fréquence pour éviter les sons parasites |
| Limiteur avec anticipation | Voit les pics 2 ms à l'avance ; plafond à −0,3 dBFS |
| Volume | Baisse le son traité, pour comparer à volume égal avec l'original |

En plus, dans le panneau latéral :

| Étape | Rôle |
|---|---|
| Égaliseur perso | 6 bandes réglables à la souris, juste après l'EQ fixe |
| Correction casque | Import d'une config Equalizer APO (Preamp, Filter, GraphicEQ, Include), appliquée en toute fin, sur l'original comme sur la radio |

**Volume égal** ramène le son traité au même volume perçu que l'original, pour comparer honnêtement. Le volume perçu s'affiche en **LUFS** (l'unité des plateformes de streaming).

Quatre presets : **Doux**, **Pop FM**, **Urbain** et **Nuit** (compression maximale : on entend tout à faible volume, sans pics).

**Loudness automatique** (Windows, dans Réglages) : à bas volume, l'oreille perd les graves et les aigus. Radio FX lit le volume de Windows et les remonte d'autant plus qu'il est bas (jusqu'à +9 dB de graves et +4 dB d'aigus). Les potards se règlent en glissant verticalement ; **Maj** donne un réglage fin, le **double-clic** revient à la valeur du preset.

## Au quotidien

- Le bouton à **curseurs** dans l'en-tête élargit la fenêtre et ouvre un panneau à onglets : **Égaliseur**, **Casque**, **Presets** (tes presets perso), **Paroles** (synchronisées, via [LRCLIB](https://lrclib.net)) et **Réglages**.
- Glisser un fichier de config Equalizer APO sur la fenêtre l'importe comme correction casque. Pense alors à désactiver Equalizer APO sur ce casque, sinon la correction s'applique deux fois.
- Le bouton en coin du spectre ouvre le **visualiseur plein écran** (Échap pour quitter).
- Sous le titre, la **barre de progression** permet d'avancer dans le morceau (clic ou glisser).
- Le fond de la fenêtre reprend lentement les **couleurs de la pochette**.
- Les **paroles** défilent en karaoké : la ligne en cours se colore au fil du chant (mot par mot quand LRCLIB a ce niveau de détail).
- L'onglet **Test** lance un **test à l'aveugle** : 5 manches où A et B sont l'original et la radio dans un ordre au hasard, à volume égal.
- Radio FX **suit la sortie par défaut** du système (casque → enceintes) et garde des **réglages séparés par sortie** : preset, égaliseur et correction casque. Les deux se désactivent dans **Réglages**.
- Si un périphérique est débranché, Radio FX **se reconnecte tout seul** dès qu'il revient.

- Le **morceau en cours** (titre, artiste, pochette) s'affiche avec des boutons précédent / lecture / suivant. Ces infos viennent de l'API média de Windows : pas besoin de l'API Spotify. Le halo du spectre prend la couleur de la pochette.
- Le **mode compact** (bouton à côté de réduire) transforme la fenêtre en petite barre toujours au premier plan, avec pochette, boutons de lecture, progression et spectre. Double-clic dessus pour revenir au mode complet.
- La **couleur d'accent** se choisit dans **Réglages**.

- **Fermer la fenêtre** laisse Radio FX tourner dans la **zone de notification** : la fenêtre et son rendu graphique sont libérés, seul le moteur audio reste en mémoire. Clic sur l'icône pour la rouvrir, clic droit pour le menu.
- **Ctrl + Alt + R** bascule entre Original et Radio, même fenêtre fermée.
- **Lancer avec Windows** se règle dans **Réglages**. L'app démarre alors directement dans la zone de notification.
- Les réglages et les périphériques choisis sont sauvegardés dans `%APPDATA%\RadioFX\config.ini`.
- Relancer l'exe alors qu'il tourne déjà rouvre simplement la fenêtre.
- **Mises à jour** : au démarrage, l'app compare son commit à celui de la release `latest` et propose un bouton **Mettre à jour**. Ça ne marche que si le dépôt (ou au moins la release) est **public** : un dépôt privé renvoie « introuvable ».

## Limites connues

- **Pas d'accélération** du morceau : le son arrive en temps réel, on ne peut pas le lire plus vite qu'il n'arrive.
- Environ **35 ms de latence**, sans importance pour de la musique.
- Avec la fenêtre ouverte, le rendu OpenGL occupe ~100 Mo de RAM.

## Structure

```
src/
├── main.rs        Boucle principale : fenêtre ↔ zone de notification
├── state.rs       État qui survit à la fenêtre (moteur, réglages, périphériques)
├── ui/            Interface egui dessinée à la main, animations
│   ├── mod.rs         Fenêtre, colonne principale, mode compact
│   ├── panel.rs       Panneau latéral à onglets
│   ├── eq_graph.rs    Graphe de fréquences et points d'égaliseur
│   └── visualizer.rs  Visualiseur plein écran
├── audio.rs       Capture et lecture (cpal / WASAPI), ring buffer, dérive d'horloge
├── platform.rs    Zone de notification, raccourci global, démarrage auto (Windows)
├── config.rs      Sauvegarde des réglages
├── params.rs      Réglages, presets, vumètres partagés sans verrou (atomics)
├── media.rs       Morceau en cours et contrôles (API média de Windows, AppleScript sur Mac)
├── lyrics.rs      Paroles synchronisées (LRCLIB)
├── apo.rs         Import des configs Equalizer APO
├── updater.rs     Mise à jour depuis la release GitHub
├── icon.rs        Icône générée par le code
└── dsp/
    ├── mod.rs         Chaîne radio + analyseur de spectre
    ├── biquad.rs      Filtres (RBJ cookbook)
    ├── dynamics.rs    AGC, compresseur, clipper, limiteur
    ├── filters.rs     Bancs de filtres (EQ, casque), mesure LUFS
    └── resampler.rs   Rééchantillonneur à ratio variable (Hermite)
build.rs           Icône et infos de l'exe, commit du build
assets/            Icônes (régénérées par `cargo test export_icon -- --ignored`)
packaging/macos/   Info.plist et script de construction du .app
```

Les seuls blocs `unsafe` sont des appels Win32 dans `platform.rs` (instance unique, boucle de messages de la zone de notification) et `media.rs` (initialisation WinRT), commentés un par un.

`RADIO_FX_DEMO=1` anime les vumètres sans audio, pratique pour travailler l'interface.

## Licence

MIT, voir [LICENSE](LICENSE).
