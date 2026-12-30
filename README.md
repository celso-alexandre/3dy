# 3dy

A 3D printing slicer for Linux, in Rust, for one-nozzle printers of Anycubic and Bambu Lab, alone or with their multicolor box (ACE, AMS).

**State: new, on trial.** It was tested on many files on a computer, but little was printed for real from its files yet. Compare its result with the official slicer before you print, and watch the first print.

- Printers: Kobra X, 4, 3, 3 V2, 3 Max, 3 Max V2, S1 and S1 Max; A1, A1 mini, P1P, P1S, X1, X1 Carbon and X1E; with nozzles from 0.2 to 0.8 mm, where the maker has settings for them. The Kobra X and the A1 mini, with 0.4 mm, are the best tested. 3dy prints by network on those two only.
- Normal `.3mf` files that still open in Bambu Studio and Anycubic Slicer Next.
- Many plates per file, each with its own name, printer, colors and settings.
- Linked copies and units, with the real cost per unit.
- Each printer's official engine does the slicing: 3dy starts the installed Bambu Studio or Anycubic Slicer Next. It can open the finished file there, where you press print, or send it to a Kobra X or an A1 mini in LAN mode.
- Claude can work in the same open window, over a private local socket.
- MakerWorld, Printables, Thangs and Creality Cloud open in tabs of the same window, and a model from there opens as a tab beside them. New in 0.4.0 and on trial: lists that pop up inside a page are not drawn yet, and Printables may stop at its robot check.
- A history of what was printed, with grams and cost, that Claude can read. It stays on the computer, in `~/.local/share/3dy/prints.jsonl`.

The screen speaks 24 languages: it follows the system, and the globe at the top changes it. Most were not checked by a native speaker yet; corrections are welcome. Not affiliated with Anycubic or Bambu Lab.

## Install

You need `com.anycubic.AnycubicSlicer` or `com.bambulab.BambuStudio` as Flatpaks, a systemd user session and a recent kernel (Landlock 9, as in Fedora 45).

The store tabs also need WebKitGTK 4.1 and Python 3 with PyGObject. The Fedora package brings them; the Flatpak and the AppImage use the ones of your system. The page runs in a process of its own, with the network and one folder for its logins (`~/.local/share/3dy/web`), and without your files.

Fedora 45 (recommended):

```sh
sudo curl -fsSLo /etc/yum.repos.d/3dy.repo https://celso-alexandre.github.io/3dy/3dy.repo
sudo dnf install threedy
```

Flatpak:

```sh
flatpak remote-add --if-not-exists 3dy https://celso-alexandre.github.io/3dy/3dy.flatpakrepo
flatpak install 3dy io.github.celso_alexandre.threedy
```

AppImage: download it from the [releases](https://github.com/celso-alexandre/3dy/releases) and make it executable. It does not update by itself, and opening MakerWorld links does not work in it.

With the dnf repository and the Flatpak, updates arrive with the system's own updates. Packages and package lists are signed; the key is also in this repository, `packaging/KEY.asc`, fingerprint `AB1217B97EC4E47FCA521DA158E2EE9D2A9101EC`.

**The Flatpak does not confine 3dy.** 3dy must start the two slicers, which Flatpak only allows together with starting anything. So in every form 3dy runs directly on your system and confines itself: the window has no network and cannot start programs or read your files on its own. See "Sandbox and helper" in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Claude

```sh
claude mcp add --scope user 3dy -- 3dy mcp
```

With the Flatpak, `flatpak run io.github.celso_alexandre.threedy` takes the place of `3dy`.

## Build

```sh
cargo build --release -p slicer-app -p slicer-printers
cargo test --workspace
```

The name in code is `threedy` where a name cannot start with a digit.

## License

AGPL-3.0-only, see [LICENSE](LICENSE). The purge calculation in `crates/threemf/src/purge.rs` follows `FlushVolCalc.cpp` of [Bambu Studio](https://github.com/bambulab/BambuStudio) (AGPL-3.0), and other parts were written with its source and that of [OrcaSlicer](https://github.com/OrcaSlicer/OrcaSlicer) (AGPL-3.0) at hand. The font is Inter (OFL-1.1). The licenses of the libraries are in `THIRD-PARTY-NOTICES.txt` of each release.
