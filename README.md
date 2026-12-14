# apc-rs

Play audio from a paired phone or tablet on a Windows PC over Bluetooth (A2DP sink). A Rust CLI inspired by [AudioPlaybackConnector](https://github.com/ysc3839/AudioPlaybackConnector).

## Build

Use Windows 10 version 2004 or later, a Bluetooth adapter, and a current stable Rust toolchain. Pair the source device in Windows Settings, then run in PowerShell:

```powershell
cargo build --release --locked
$apc = '.\target\release\apc-rs.exe'
& $apc list
```

## Usage

Replace the example ID with one from `list`:

```powershell
$id = 'AABBCCDDEEFF'
& $apc set $id on       # Start receiving audio, then play something on the device
& $apc gain $id         # Show current gain, range, and step size
& $apc gain $id 3       # Set receive gain to +3 dB
& $apc gain $id 0       # Restore unity gain
& $apc set $id off      # Release this device's audio connection
```

`on` returns once the connection opens. A background process holds each connection until `off` or disconnection. Run `on` again to reconnect.

- `Connected` shows whether Bluetooth Classic or LE is connected.
- `A2DP Source` shows `on` for a session held by apc-rs, `off` for an available source, or `n/a` when no source interface is available.
- `Gain` shows the active A2DP input level, or `-` when unavailable. Values are absolute dB, rounded to the nearest device step. Negative values reduce the level.
