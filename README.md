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
    sudo kept drop obs-studio
    sudo kept sweep
    sudo kept up
    kept diff

The diary lives in `/etc/kept/system.toml`.

## Limits in v0

- `add` and `try` take repo packages only. Install AUR stuff with your helper, then `keep` it.
- No `back` yet. `up` updates repo packages only, not AUR.
- `kept` rewrites the diary, so comments you add by hand get lost. Use `--why`.
