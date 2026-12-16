# Radio FX

Petite app Windows en Rust qui donne un **son de radio FM** à tout ce que joue Spotify (ou n'importe quelle autre app).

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

## Télécharger l'exe

Chaque push sur `main` compile l'app sur GitHub Actions et met à jour la release **latest** (onglet **Releases** du repo).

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

Trois presets : **Doux**, **Pop FM**, **Urbain**. Les potards se règlent en glissant verticalement ; **Maj** donne un réglage fin, le **double-clic** revient à la valeur du preset.

## Au quotidien

- Le **morceau en cours** (titre, artiste, pochette) s'affiche avec des boutons précédent / lecture / suivant. Ces infos viennent de l'API média de Windows : pas besoin de l'API Spotify. Le halo du spectre prend la couleur de la pochette.
- Le **mode compact** (bouton à côté de réduire) transforme la fenêtre en petite barre toujours au premier plan. Double-clic dessus pour revenir au mode complet.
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
├── ui.rs          Interface egui dessinée à la main, animations
├── audio.rs       Capture et lecture (cpal / WASAPI), ring buffer, dérive d'horloge
├── platform.rs    Zone de notification, raccourci global, démarrage auto (Windows)
├── config.rs      Sauvegarde des réglages
├── params.rs      Réglages, presets, vumètres partagés sans verrou (atomics)
├── media.rs       Morceau en cours et contrôles (API média de Windows)
├── updater.rs     Mise à jour depuis la release GitHub
├── icon.rs        Icône générée par le code
└── dsp/
    ├── mod.rs         Chaîne radio + analyseur de spectre
    ├── biquad.rs      Filtres (RBJ cookbook)
    ├── dynamics.rs    AGC, compresseur, clipper, limiteur
    └── resampler.rs   Rééchantillonneur à ratio variable (Hermite)
build.rs           Icône et infos de l'exe, commit du build
assets/icon.ico    Icône (régénérée par `cargo test export_icon -- --ignored`)
```

Les seuls blocs `unsafe` sont des appels Win32 dans `platform.rs` (instance unique, boucle de messages de la zone de notification) et `media.rs` (initialisation WinRT), commentés un par un.

`RADIO_FX_DEMO=1` anime les vumètres sans audio, pratique pour travailler l'interface.

## Licence

MIT, voir [LICENSE](LICENSE).
