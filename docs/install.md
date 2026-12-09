# Setting the apps up

What to put in a Hyprland config so each app starts, gets its keys and draws where it should.
Hyprland reads only `hyprland.lua` since 0.57, so everything here is Lua. Pick the apps you
installed; nothing here depends on the rest of the stack.

Programs that should start once with the session go in the `hyprland.start` handler, not at the
top of the file: the top runs again on every reload, and a second bar or wallpaper daemon is not
what anyone wants. The examples use `mainMod`, which most configs set near the top:

## Vanta Explorer

A normal window. It is meant to float, and it asks for a hair of transparency so Hyprland blurs
what is behind it:

```lua
hl.window_rule({
    name = "vantaexplorer",
    match = { class = "(vantaexplorer)" },
    float = true, size = { 1840, 1040 }, center = true, opacity = 0.999,
})

hl.bind(mainMod .. " + E", hl.dsp.exec_cmd("vantaexplorer"))
```

`--here` opens the folder the terminal in front is in: Explorer asks Hyprland for the active
window and takes the folder of the shell running in it (the deepest one, the newest of several, as
in a terminal with tabs). In front of anything that is not a terminal it opens the home folder.
A second key for it, beside the one above:

```lua
hl.bind(mainMod .. " + SHIFT + E", hl.dsp.exec_cmd("vantaexplorer --here"))
```

A shell inside tmux, or on another machine over ssh, is not under the terminal's own process, so
there it finds the folder of the shell that tmux or ssh was started from.

The package makes it a handler for folders. To make it the one that opens them:

    xdg-mime default vantaexplorer.desktop inode/directory

### Acting as administrator

Open as Administrator needs polkit and a polkit agent running to ask for the password (on
Hyprland, `hyprpolkitagent` or `polkit-gnome`, started at login). The package installs
`org.vanta.explorer.policy`, which names Vanta Explorer in the dialog. Built from source and
installed somewhere other than `/usr/bin`, it still works, with pkexec's own wording; to have the
name there too, install the policy with your path in it:

    sed "s|/usr/bin/vantaexplorer|$HOME/.local/bin/vantaexplorer|" packaging/org.vanta.explorer.policy \
      | sudo tee /usr/share/polkit-1/actions/org.vanta.explorer.policy >/dev/null

### "Show in folder" from other programs

A browser's "Show in folder" for a download, and the same in chat programs and Steam, asks for
whatever answers `org.freedesktop.FileManager1` on D-Bus. Dolphin and Nautilus both do, so Vanta
Explorer only does once you say so, by putting its entry where D-Bus looks first:

    mkdir -p ~/.local/share/dbus-1/services
    cp /usr/share/vantaexplorer/org.freedesktop.FileManager1.service ~/.local/share/dbus-1/services/

It takes effect for the next program that asks, as long as no other file manager is running and
holding the name already (`dolphin --daemon`, for one; log out and in if it is). To undo it,
delete that file.

### As the file chooser other programs get

When a program asks the desktop for a file, a folder or a place to save, it can be Vanta Explorer
that comes up: the same places in the sidebar, the same theme, thumbnails and preview, cut down
to one pane with a bar along the bottom that says exactly what will be chosen. The package
installs what is needed (`vantaportal`, and its entries for xdg-desktop-portal and D-Bus); what
is left is to choose it, in `~/.config/xdg-desktop-portal/portals.conf`:

    [preferred]
    default=hyprland;gtk
    org.freedesktop.impl.portal.FileChooser=vanta;gtk

and then `systemctl --user restart xdg-desktop-portal`. `gtk` after `vanta` is the fallback, so
nothing is lost if Vanta Explorer is removed. The chooser is its own kind of window, which a
rule can float:

```lua
hl.window_rule({
    name = "vantaexplorer-chooser",
    match = { class = "(vantaexplorer-chooser)" },
    float = true, center = true, opacity = 0.999,
})
```

It remembers its own size, and the folder each program last chose from. Which programs ask the
portal is up to them: Flatpak apps always do, as do most Chromium and Electron programs; Firefox
does with `widget.use-xdg-desktop-portal.file-picker` set to 1, GTK programs with
`GTK_USE_PORTAL=1`, and Qt programs keep their own dialog unless their platform theme sends them
to the portal.

## Where everything lives

| What | Where |
|---|---|
| Settings | `~/.config/vanta/<app>.jsonc`, with `colors.jsonc` shared and `<app>.local.jsonc` on top |
| State | `~/.local/state/<app>/` |
| Caches | `~/.cache/<app>/` |
| Settings reference | `/usr/share/doc/<app>/config.md` |
| The theme in use | `~/.local/state/vanta/theme` |

A theme is a folder in `~/.config/vanta/themes/` with any of those same files in it, laid under
your own. Every app re-reads its files while it runs, so a theme switch is not a restart.
