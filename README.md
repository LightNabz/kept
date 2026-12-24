# kept

If you ain't keep it, you ain't need it.

A diary for the packages on your Arch box. v0, experimental. Build with `cargo build --release`.

## Install

    sudo install -Dm755 target/release/kept /usr/bin/kept
    sudo install -Dm644 kept.hook /usr/share/libalpm/hooks/90-kept.hook
    kept init

## Use

    kept add neovim --why "daily driver"
    kept try obs-studio
    kept keep obs-studio
    kept why neovim "still the daily driver"
    kept drop obs-studio
    kept sweep
    kept up
    kept back
    kept diff

The diary lives in `/etc/kept/system.toml`.

## Limits in v0

- AUR packages need `paru` or `yay`. Run `kept` as your normal user; it calls `sudo` when needed.
- `back` can only restore AUR packages whose old build is still cached.
- `back` is one level of undo and needs the old files in pacman's cache. Configs and app data stay as they are.
- After `back`, run `up` again before installing new packages, to avoid a partial upgrade.
- `kept` rewrites the diary, so comments you add by hand get lost. Use `--why`.
