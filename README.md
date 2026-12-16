# Radio FX

Petite app Windows en Rust qui donne un **son de radio FM** à tout ce que joue Spotify (ou n'importe quelle autre app).

Spotify n'autorise pas l'accès à son flux audio. Radio FX traite donc le son **après** Spotify : Spotify joue dans un câble audio virtuel, Radio FX lit ce câble, applique le traitement, puis envoie le résultat à tes enceintes.

```
Spotify ──► CABLE Input ══► CABLE Output ──► Radio FX ──► Enceintes / casque
```

## Installation

1. Installe **VB-CABLE** (gratuit) depuis [vb-audio.com/Cable](https://vb-audio.com/Cable/), puis redémarre.
2. Dans **Paramètres Windows > Système > Son > Mélangeur de volume**, règle la sortie de **Spotify** sur **CABLE Input**. Laisse la sortie par défaut sur tes enceintes : seul Spotify passe par le traitement.
3. Mets **CABLE Output** (onglet Enregistrement) et ta sortie sur la **même fréquence**, 48 kHz conseillé (Panneau de configuration Son > Propriétés > Avancé).
4. Lance `radio-fx.exe`. L'app trouve le câble toute seule et démarre.

## Télécharger l'exe

Chaque push sur `main` compile l'app sur GitHub Actions. L'exe se trouve dans l'onglet **Actions**, dans l'artefact `radio-fx-windows` du dernier build.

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
| Drive | Pousse le signal dans la compression |
| Compression 3 bandes | Graves < 200 Hz < médiums < 3 kHz < aigus, chaque bande compressée à part |
| Largeur stéréo | Traitement mid/side |
| Limiteur | Plafond à −0,3 dBFS, pour un son fort et constant |

Les potards se règlent en glissant verticalement. **Maj** donne un réglage fin, le **double-clic** remet la valeur par défaut.

## Limites connues

- **Pas d'accélération** du morceau : le son arrive en temps réel, on ne peut pas le lire plus vite qu'il n'arrive.
- Environ **30 ms de latence**, invisible pour de la musique.
- Si l'entrée et la sortie n'ont pas la même fréquence, l'app refuse de démarrer et l'indique sur l'écran.

## Structure

```
src/
├── main.rs       Fenêtre
├── ui.rs         Interface (egui, dessinée à la main)
├── audio.rs      Capture et lecture (cpal / WASAPI), ring buffer
├── params.rs     Réglages et vumètres partagés sans verrou (atomics)
└── dsp/
    ├── mod.rs        Chaîne radio + analyseur de spectre
    ├── biquad.rs     Filtres (RBJ cookbook)
    └── dynamics.rs   Compresseur et limiteur
```

`RADIO_FX_DEMO=1` anime les vumètres sans audio, pratique pour travailler l'interface.
