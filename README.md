# kept

If you ain't keep it, you ain't need it.

A diary for the packages on your Arch box. v0, experimental. Needs `python`.

## Install

    sudo install -Dm755 kept /usr/bin/kept
    sudo install -Dm644 kept.hook /usr/share/libalpm/hooks/90-kept.hook
    sudo kept init

## Use

    sudo kept add neovim --why "daily driver"
    sudo kept try obs-studio
    sudo kept keep obs-studio
    sudo kept why neovim "still the daily driver"
    sudo kept drop obs-studio
    sudo kept sweep
    sudo kept up
    sudo kept back
    kept diff

The diary lives in `/etc/kept/system.toml`.

## Limits in v0

- `add` and `try` take repo packages only. Install AUR stuff with your helper, then `keep` it.
- `up` and `back` cover repo updates only, not AUR.
- `back` is one level of undo and needs the old files in pacman's cache. Configs and app data stay as they are.
- After `back`, run `up` again before installing new packages, to avoid a partial upgrade.
- `kept` rewrites the diary, so comments you add by hand get lost. Use `--why`.
