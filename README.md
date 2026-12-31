![Controla-X: one controller, half teal Elite Series 2, half red Series X](docs/pictures/banner.webp)

# Controla-X

**Set up and test Xbox controllers on Linux.** Built in Rust, light on your computer. Made by [vigilwire](https://github.com/vigilwire).

Unofficial. Not affiliated with, endorsed by or sponsored by Microsoft.

> **Beta.** Tested with an Elite Series 2 and a Series X controller, on Arch Linux and Omarchy. Other controllers and systems are untested.

| | |
|---|---|
| ![The buttons of an Elite Series 2, with the choices for Y](docs/pictures/elite.webp) | ![The buttons of a Series X controller; Share now sends Y](docs/pictures/series-x.webp) |
| **Elite Series 2:** every button, in all three profiles | **Series X\|S:** every button, Share too |
| ![The stick test: the left stick is centered, the right one drifts a little](docs/pictures/sticks.webp) | ![The color of the light and the strength of the vibration](docs/pictures/light.webp) |
| **Sticks:** find drift and correct it | **Light and vibration:** color, brightness, strength |

## What it does

| | Elite Series 2 | Series X\|S |
|---|---|---|
| Change what each button sends | yes, in all three profiles, paddles too | yes, Share too |
| How far to pull the triggers for full power | yes | yes, left and right apart |
| Vibration strength | yes | yes |
| Color and brightness of the light | yes | - |
| Test the sticks and correct drift | yes | yes |
| Live test of every button, stick and trigger | yes | yes |
| Works with | wireless adapter, cable; over Bluetooth only the stick correction and the tests | wireless adapter, cable, Bluetooth |

- Elite settings are stored in the controller. Series X|S settings and stick corrections are kept on the PC and applied by the driver, so every game gets them.
- Every save asks for the password, checks what was written, and puts the old settings back if something differs.
- Works by keyboard alone and with a screen reader (tested with Orca). It follows the larger text and reduced motion settings of your desktop.
- If something is missing on your system, the app says what, why, and shows the command that fixes it.

## Light on your computer

Written in Rust, one program, no browser engine inside.

| | Processor | Memory |
|---|---|---|
| Window closed | nothing runs, there is no background service | 0 |
| Window hidden | 0 % | about 200 MB |
| Window open, the 3D controller turning | about a quarter of one core | about 200 MB |

The window is drawn without the graphics card, so that stays free for your game. The controller turns only while you touch nothing, and not at all if animations are off in your desktop. Your settings keep working in games with the window closed: the controller or the driver applies them.

Measured on a desktop PC, window 1180x860 at 60 Hz.

## Install

For Arch Linux and systems based on it.

1. **Download** the package and `SHA256SUMS` from the [release page](https://github.com/vigilwire/controla-x/releases) into one folder. In that folder:

   ```
   sha256sum -c SHA256SUMS
   sudo pacman -U ./controla-x-0.2.6-1-x86_64.pkg.tar.zst
   ```

2. **Open it.** If a driver is missing, the first screen shows one command that gets everything, and can open it in your terminal.
3. **Restart the computer.**

Only curious? `controla-x --demo` shows the app without a controller or a driver.

**Build it yourself** instead of step 1, in the folder with the source code:

```
sudo pacman -S --needed base-devel git rust bubblewrap python
./packaging/drivers/build.sh
./packaging/build.sh
sudo pacman -U packaging/controla-x-*.pkg.tar.zst
```

## Is it safe?

| Question | Answer |
|---|---|
| What gets installed? | The app and two open-source drivers, [xone](https://github.com/dlundqvist/xone) and [xpadneo](https://github.com/atar-axis/xpadneo), with [our changes](driver/README.md). For the wireless adapter and the cable also Microsoft's firmware: the AUR package `xone-dongle-firmware` downloads it from Microsoft and checks it |
| Who installs it? | Your package manager, in your own terminal. You see the whole command first. The app never gets your password |
| Why a driver? | Linux's own drivers can't change these settings |
| Why the password when I save? | Only root may write to a controller. One small program does that and nothing else: [`crates/helper`](crates/helper/src/main.rs) |
| Does it use the internet? | No. There is no network code in the app |
| Does something run in the background? | No. When a controller connects, your settings are given to it once |

**Remove everything:**

```
sudo pacman -Rn $(pacman -Qq | grep '^controla-x')
sudo rm -rf /etc/controla-x
```

The second line deletes the settings kept for your controllers. Microsoft's firmware is its own package: `sudo pacman -Rn xone-dongle-firmware`. Then restart. What is stored inside an Elite stays there.

## The drivers

Two drivers with our changes, each in its own package:

| Package | For | What we changed |
|---|---|---|
| `controla-x-xone-dkms` | wireless adapter, cable | the Elite 2 keeps its profile when it connects, charging state, reading and writing Elite profiles, settings for the Series X\|S, stick correction |
| `controla-x-xpadneo-dkms` | Bluetooth | settings for the Series X\|S, stick correction, logs why a controller disconnects |

The changes are in [`driver/`](driver/README.md), what we learned about the controllers in [`docs/findings.md`](docs/findings.md).

## Tests

`cargo test --workspace --release` and `driver/test/run.sh`. Neither touches a real controller.

## Built on

[xone](https://github.com/dlundqvist/xone) and [xpadneo](https://github.com/atar-axis/xpadneo) (the drivers), [Slint](https://slint.dev) (the window) and the [Barlow](https://github.com/jpt/barlow) fonts.

## License

Controla-X: GPL-3.0-or-later, see [LICENSE](LICENSE). If you share a changed version, keep the copyright notices and share your source too. The driver patches keep the licenses of xone (GPL-2.0-or-later) and xpadneo (GPL-2.0-only and GPL-3.0-or-later, as marked in each file).

Copyright (C) 2026 vigilwire
